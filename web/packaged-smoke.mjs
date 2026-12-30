// Node drives Chrome only. The extracted CLI, server, launcher and gates have a private PATH.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, symlinkSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { chromium } from 'playwright-core';

const [binary, root, python] = process.argv.slice(2);
const tracker = root + '/tracker';
const repo = root + '/project';
const tools = root + '/tools';
const env = { HOME: root, TRK_HOME: tracker, TRK_ACTOR: 'agent:release:browser', TMPDIR: root,
  GIT_CEILING_DIRECTORIES: root, GIT_CONFIG_NOSYSTEM: '1', PATH: tools };
const options = { cwd: root, env, timeout: 15000, encoding: 'utf8' };
const cli = (...args) => JSON.parse(execFileSync(binary, ['--json', ...args], options)).data;
const git = (...args) => execFileSync('git', ['-C', repo, ...args], options).trim();
const show = id => cli('show', id, '--with', 'notes,runs');
const worker = () => cli('worker', 'status', 'delivery');
const read = path => readFileSync(path, 'utf8');
const put = (name, text) => writeFileSync(root + '/' + name, text, { mode: 0o700 });
const session = resolve('scripts/packaged_session.py');

async function until(test, message) {
  const deadline = Date.now() + 20000;
  while (!test()) {
    if (Date.now() > deadline) throw Error(`${message}: ${JSON.stringify(worker())}`);
    await delay(100);
  }
}

async function pair(browser) {
  const url = execFileSync(binary, ['dashboard', '--no-open'], options).trim();
  assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/$/);
  const { code } = JSON.parse(execFileSync('/usr/bin/curl', ['-q', '-fsS', '--noproxy', '*',
    '--unix-socket', 'server/api.sock', '-X', 'POST', 'http://localhost/api/v1/bootstrap'], { ...options, cwd: tracker }));
  const page = await browser.newPage();
  page.setDefaultTimeout(10000);
  await page.goto(url);
  await page.getByLabel('Pairing code').fill(code);
  await page.getByRole('button', { name: 'Open dashboard' }).click();
  await page.getByText('Live', { exact: true }).waitFor();
  return page;
}

function openTab(page, tab) {
  return page.getByRole('navigation', { name: 'Dashboard' }).getByRole('link', { name: tab, exact: true }).click();
}

async function confirm(page, action) {
  const click = name => page.getByRole('button', { name, exact: true }).click();
  await click(action);
  const [result] = await Promise.all([page.waitForResponse('**/api/v1/automation/actions'),
    click('Confirm ' + action.toLowerCase())]);
  if (result.status() !== 200) assert.fail(`${action}: HTTP ${result.status()} ${await result.text()}`);
  return result.json();
}

mkdirSync(root);
mkdirSync(repo);
mkdirSync(tools);
for (const tool of ['git', 'sh', 'env']) symlinkSync(execFileSync('which', [tool], { encoding: 'utf8' }).trim(), `${tools}/${tool}`);
symlinkSync(python, tools + '/python3');
symlinkSync(binary, tools + '/trk');
put('.gitconfig', '[user]\nname = Release Trial\nemail = trial@example.invalid\n');
git('init', '-q', '-b', 'main');
git('commit', '--allow-empty', '-qm', 'Base');
const base = git('rev-parse', 'HEAD');
cli('install');
// Only the fixture terminal and OMP driver are discoverable. Execute the real
// generated command, including session supervision and the session-local plugin.
put('tools/omp', `#!/bin/sh\nexec python3 ${JSON.stringify(session)} "$@"\n`);
put('tools/launch', `#!/bin/sh
sh -c "$1" </dev/null >>"$HOME/session.log" 2>&1 &
echo "$!"
`);
put('tracker/config.toml', `schema = 2
use = "std.compositions.local"
[imports]
std = "builtin:standard@1"
[user]
email = "trial@example.invalid"
[launcher]
use = ["trial"]
[launcher.profiles.trial]
start = ["launch", "{shell_command}"]
exists = ["sh", "-c", "kill -0 $1", "probe", "{name}"]
[agents.trial]
extends = "std.agents.implementer"
[agents.trial.integrations.review]
transport = "stdio"
command = "python3"
args = [${JSON.stringify(session)}, "stdio"]
[routes.change]
agent = "agents.trial"
workflow = "std.workflows.repository_change"
[workers.delivery]
query = "type=change"
slots = 1
[run]
verify = 'test -s delivery && git rev-parse HEAD > "$HOME/verified"'
`);
const create = (title, priority) => cli('create', title, '--repo', repo, '-p', priority,
  '--field', 'scope=Deliver change', '--field', 'acceptance_criteria=Verified publication').id;
const first = create('First delivery', 'P0');
const next = create('Next delivery', 'P1');
put('first', first);
let browser;
try {
  browser = await chromium.launch({ ...(process.env.CHROME ? { executablePath: process.env.CHROME } : { channel: 'chrome' }),
    env: { HOME: root, TMPDIR: root, PATH: '/usr/bin:/bin' } });
  let page = await pair(browser);
  await page.locator(`.row[data-id="${first}"]`).getByText('First delivery').waitFor();
  assert(!worker().enabled && !cli('queue', 'status').enabled);
  await openTab(page, 'Workers');
  await confirm(page, 'Start worker');
  await until(() => show(first).state === 'waiting', 'managed wait');
  const [run] = show(first).runs;
  assert.equal(show(first).notes[0].actor, run.actor);
  await until(() => show(next).notes.some(n => n.body === 'MCP reviewed Next delivery'), 'next admission during wait');
  const nextRun = show(next).claim.run_id;
  assert.equal(git('rev-parse', 'HEAD'), base);
  await page.close();
  cli('server', 'stop');
  const stopped = cli('server', 'status');
  assert(!stopped.running && !stopped.automation.queue.enabled && stopped.automation.workers_enabled === 1);
  page = await pair(browser);
  const resumed = worker();
  assert.equal(resumed.occupied, 1);
  assert.equal(resumed.owned, 2);
  assert.equal(resumed.attempts.find(a => a.issue === first).occupies_slot, false);
  assert.equal(resumed.attempts.find(a => a.issue === next).occupies_slot, true);
  assert.deepEqual(show(first).runs.map(r => r.id), [run.id]);
  assert.deepEqual(show(next).runs.map(r => r.id), [nextRun]);
  await page.locator(`.row[data-id="${first}"]`).click();
  await page.locator('aside').getByText('MCP reviewed First delivery', { exact: true }).waitFor();
  await page.keyboard.press('Escape');
  await openTab(page, 'Queue');
  await confirm(page, 'Start queue');
  await until(() => show(first).state === 'closed', 'published gate');
  assert.equal(show(first).close_reason, 'done');
  assert.equal(read(repo + '/delivery'), first);
  assert.equal(git('rev-parse', 'HEAD'), read(root + '/verified').trim());
  await until(() => {
    const [owner] = worker().attempts;
    return owner?.issue === next && owner.run_id === nextRun && owner.phase === 'started';
  }, 'landing leaves the next session running');
  assert.deepEqual(read(root + '/launched').trim().split('\n'), [first, next]);

  // The next session was already started before landing. Wait for the browser
  // to drop the first owner before opening the revision-bound pause dialog.
  await openTab(page, 'Workers');
  await page.getByRole('button', { name: 'Refresh automation' }).click();
  const workers = page.getByRole('article', { name: 'Workers' });
  await workers.getByText('· 1 owned · 0 available for new launches').waitFor();
  await workers.getByRole('link').filter({ hasText: next })
    .locator('..').filter({ hasText: /· started/ }).waitFor();
  assert.equal((await confirm(page, 'Pause worker')).outcome, 'paused');
  const paused = worker();
  assert.equal(paused.intent, 'paused');
  assert.deepEqual(paused.attempts.map(owner => owner.issue), [next]);

  await openTab(page, 'Queue');
  await confirm(page, 'Stop queue');
  put('finish', '');
  await until(() => show(next).state === 'open' && worker().occupied === 0, 'session release');
  await page.close();
  cli('server', 'stop');
  const final = cli('server', 'start');
  assert(!final.automation.queue.enabled && final.automation.workers_enabled === 0);
  assert.equal(worker().intent, 'paused');
  assert.equal(show(first).state, 'closed');
  assert.equal(show(next).runs.length, 1);
  console.log(`PASS Chrome ${browser.version()}: paired CLI + external stdio MCP, next admission during wait, one slot across restart, verified local landing, disabled restart; no Node on tracker PATH`);
} catch (error) {
  if (existsSync(root + '/session.log')) console.error(read(root + '/session.log'));
  throw error;
} finally {
  put('finish', '');
  await browser?.close();
  cli('server', 'stop');
}
