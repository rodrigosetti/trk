// npm run smoke -- /absolute/path/to/unpacked/trk
import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createHash, X509Certificate } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, watch, writeFileSync } from 'node:fs';
import { request } from 'node:http';
import { createServer } from 'node:https';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { chromium, webkit } from 'playwright-core';
import { exerciseAttention, exerciseEpicTab, exerciseNavigation } from './navigation-smoke.mjs';

const binary = resolve(process.argv[2]);
const engine = process.argv.includes('--webkit') ? webkit : chromium;
const tailnet = process.argv.includes('--tailscale');
const flags = tailnet ? ['--tailscale'] : [];
const target = resolve('../target');
mkdirSync(target, { recursive: true });
const root = mkdtempSync(target + '/console-');
const tracker = root + '/tracker';
const email = 'operator@example.org';
const env = {
  HOME: root, TRK_HOME: tracker, TRK_ACTOR: 'agent:browser:smoke', TMPDIR: root,
  PATH: root + '/tools', GIT_CEILING_DIRECTORIES: root, GIT_CONFIG_NOSYSTEM: '1',
};
const options = { env, cwd: root, encoding: 'utf8', timeout: 8000 };
const invoke = (options, args) => JSON.parse(execFileSync(binary, ['--json', ...args], options)).data;
const cli = (...args) => invoke(options, args);
const cliAt = (now, ...args) => invoke({ ...options, env: { ...env, TRK_NOW: now } }, args);
const create = (title, ...args) => cli('create', title, '--field', 'question=Which route?', '--field', 'scope=Compare routes.', ...args).id;
const close = id => {
  cli('claim', id);
  cli('close', id);
};
const code = text => {
  const match = text.match(/One-use pairing code \(60s\): ([0-9a-f]{32})/);
  assert(match, 'missing one-time code');
  return match[1];
};
const navigationOnly = process.argv.includes('--navigation');
const attentionOnly = process.argv.includes('--attention');
const rexOnly = process.argv.includes('--rex-launch');
const activityOnly = process.argv.includes('--activity');
const headerOnly = process.argv.includes('--header');
const longType = 'harbor_crossing_readiness_and_navigation_equipment_inspection';

async function chooseRepository(page, ...values) {
  await page.locator('#work-repo').click();
  const panel = page.getByRole('group', { name: 'Repository options' });
  for (const value of values) {
    if (value) await panel.locator(`input[value="${value}"]`).click();
    else await panel.getByRole('button', { name: /^All repositories/ }).click();
  }
  await panel.getByRole('button', { name: 'Done' }).click();
}

let server, browser, proxy;
let loseNextOperation = false;
const browserArgs = [];
async function privateProxy() {
  // Test only: terminate TLS on an ephemeral loopback port. Pin the throwaway
  // certificate and resolve the fixture's name only inside this Chrome process.
  const host = 'phone.fixture.ts.net';
  const backend = readFileSync(root + '/target', 'utf8').trim();
  assert.match(backend, /^http:\/\/127\.0\.0\.1:\d+$/);
  execFileSync('openssl', ['req', '-newkey', 'rsa:2048', '-nodes', '-x509', '-days', '1',
    '-subj', `/CN=${host}`, '-keyout', 'key.pem', '-out', 'cert.pem'],
    { cwd: root, env: { HOME: root, PATH: process.env.PATH }, stdio: 'ignore' });
  const cert = readFileSync(root + '/cert.pem');
  const key = new X509Certificate(cert).publicKey.export({ format: 'der', type: 'spki' });
  proxy = createServer({ cert, key: readFileSync(root + '/key.pem') }, (req, res) => {
    const upstream = request(backend, { path: req.url, method: req.method, headers: {
      ...req.headers, 'x-forwarded-proto': 'https', 'x-forwarded-host': req.headers.host,
    } }, response => {
      // Only this Chrome process resolves the fixture host; Playwright's
      // Node-side route.fetch cannot replay the request through that resolver.
      if (loseNextOperation && req.url === '/api/v1/operations' && response.statusCode === 200) {
        loseNextOperation = false;
        response.resume();
        // Report a gateway failure after commit. A bare socket close can
        // trigger a transparent browser retry instead of surfacing the loss.
        res.writeHead(502).end();
        return;
      }
      res.writeHead(response.statusCode, response.headers);
      response.pipe(res);
    });
    upstream.on('error', () => res.destroy());
    res.on('close', () => upstream.destroy());
    req.pipe(upstream);
  });
  proxy.listen(0, '127.0.0.1');
  await once(proxy, 'listening');
  browserArgs.push('--no-proxy-server', `--host-resolver-rules=MAP ${host} 127.0.0.1:${proxy.address().port}, MAP * ~NOTFOUND`,
    `--ignore-certificate-errors-spki-list=${createHash('sha256').update(key).digest('base64')}`);
}
smoke: try {
  mkdirSync(env.PATH);
  symlinkSync(execFileSync('which', ['git'], { encoding: 'utf8' }).trim(), env.PATH + '/git');
  // The only discoverable launcher is this argv recorder. Never execute the
  // supplied shell command, start a real harness or consult a terminal server.
  writeFileSync(env.PATH + '/tmux', `#!/bin/sh
set -eu
case "$1" in
  -V) echo 'tmux fixture' ;;
  new-session)
    n=41
    if [ -f "$HOME/starts" ]; then
      while read -r _; do n=$((n+1)); done < "$HOME/starts"
    fi
    echo started >> "$HOME/starts"
    session='$'$n
    : > "$HOME/$session"
    echo "$session" ;;
  has-session) [ -f "$HOME/$3" ] ;;
  send-keys) [ -f "$HOME/$3" ]; [ "$4" = -l ]; echo "$3" >> "$HOME/targets"; printf '%s\\n' "$5" >> "$HOME/messages" ;;
  *) exit 92 ;;
esac
`, { mode: 0o700 });
  // Install discovers the operator only from this throwaway HOME. CLI writes
  // still use the separate fixture agent, including edits racing the browser.
  writeFileSync(root + '/.gitconfig', `[user]\nemail = ${email}\n`);
  assert(cli('install').db_created);
  // A native harness during installation would enable Rex autodetection.
  writeFileSync(env.PATH + '/omp', '#!/bin/sh\nexit 93\n', { mode: 0o700 });
  cli('epic', 'create', 'routing');
  cli('epic', 'create', 'independent');
  cli('epic', 'create', 'retired');
  const first = create('Select a route', '--epic', 'routing');
  close(create('Independent survey', '--epic', 'independent'));
  const busy = create('Check tides');
  cli('claim', busy);
  const unsafe = '<img src=x onerror=alert(1)> & "untrusted"';
  cli('note', first, unsafe);
  cli('link', first, 'https://example.org/map', '-l', 'Map');
  for (const repo of ['harbor', 'inland']) {
    execFileSync('git', ['init', '-q', '-b', 'main', repo], options);
    execFileSync('git', ['-C', repo, '-c', 'user.name=Test', '-c', 'user.email=test@example.org', 'commit', '--allow-empty', '-qm', 'Initial'], options);
  }
  mkdirSync(root + '/harbor/.trk');
  writeFileSync(root + '/harbor/.trk/config.toml', `schema = 2
[imports]
std = "builtin:standard@1"
[types.harbor_bug]
extends = "std.types.bug"
fields = ["sailing", "observed_delay"]
[routes.bug]
type = "types.harbor_bug"
agent = "std.agents.implementer"
workflow = "std.workflows.repository_change"
[types.${longType}]
extends = "std.types.change"
[routes.${longType}]
type = "types.${longType}"
agent = "std.agents.implementer"
workflow = "std.workflows.repository_change"
[tags]
timetable = "Verify the published timetable."
boarding = "Check boarding time."
`);
  const scoped = (title, repo, ...args) => cli('create', title, '--repo', repo, ...args,
    '--field', 'scope=Publish times', '--field', 'acceptance_criteria=Verified route');
  const blocked = scoped('Publish crossing', 'harbor', '--epic', 'routing', '--blocked-by', first);
  close(scoped('Historic crossing', 'harbor', '--epic', 'retired').id);
  const inland = scoped('Check inland roads', 'inland', '-p', 'P3');
  if (rexOnly) {
    env.TRK_TEST_REX = root;
    const python = execFileSync('python3', ['-c', 'import sys; print(sys.executable)'], { encoding: 'utf8' }).trim();
    const fixture = readFileSync('../crates/trk-cli/tests/cli/rex_server.py', 'utf8')
      .replace(/^#![^\n]*/, `#!${python}`);
    writeFileSync(env.PATH + '/rex', fixture, { mode: 0o700 });
    writeFileSync(env.PATH + '/omp', '#!/bin/sh\nexec /bin/sleep 60\n', { mode: 0o700 });
    symlinkSync('/usr/bin/env', env.PATH + '/env');
    const manifest = tracker + '/config.toml';
    writeFileSync(manifest, readFileSync(manifest, 'utf8')
      .replace(/(\[launcher\]\nuse = \[)/, '$1"rex", ') + `
[launcher.profiles.rex]
driver = "rex"
server = "unix:///fixture/rex.sock"
`);
  }
  const before = cli('dashboard');
  const db = readFileSync(tracker + '/trk.db');
  if (navigationOnly) writeFileSync(tracker + '/config.toml', readFileSync(tracker + '/config.toml', 'utf8') + `
[views.keyboard-work]
query = "epic=keyboard-work"
sort = "-id"

[views.browser-mine]
query = "created-by=me"
sort = "-created"
limit = 1
`);
  const config = readFileSync(tracker + '/config.toml');
  if (tailnet) {
    assert(engine === chromium, 'The isolated TLS fixture requires Chrome');
    env.SERVE_FIXTURE = root;
    writeFileSync(env.PATH + '/tailscale',
      readFileSync('../crates/trk-cli/tests/repositories/server/tailscale.sh'), { mode: 0o700 });
  }
  server = spawn(binary, ['dashboard', '--no-open', ...flags], { env, cwd: root });
  const line = async stream => {
    const lines = createInterface({ input: stream, signal: AbortSignal.timeout(8000) });
    for await (const value of lines) return value;
    throw new Error('Dashboard exited or timed out before reporting readiness');
  };
  const [url, pairing] = await Promise.all([line(server.stdout), line(server.stderr)]);
  if (tailnet) {
    assert.equal(url, 'https://phone.fixture.ts.net:8444/');
    assert(pairing.includes('code execution') && pairing.includes(email));
    await privateProxy();
  } else assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/$/);
  assert(!pairing.includes('One-use pairing code'));
  // Redirected output must not receive credentials. Bootstrap on the private
  // socket, using a short relative path even for deep macOS worktrees.
  const bootstrap = () => JSON.parse(execFileSync('/usr/bin/curl', [
    '-q', '-fsS', '--noproxy', '*', '--unix-socket', tailnet ? 'tailscale/api.sock' : 'server/api.sock',
    '-X', 'POST', 'http://localhost/api/v1/bootstrap',
  ], { ...options, cwd: tracker }));
  const { code: secret } = bootstrap();
  // A real PTY exercises interactive reuse without a desktop opener.
  const args = process.platform === 'darwin' ? ['-q', '/dev/null', binary, 'dashboard', ...flags]
    : ['-qec', '"$BINARY" dashboard ' + flags.join(' '), '/dev/null'];
  const tty = spawnSync('/usr/bin/script', args, {
    ...options, env: { ...env, BINARY: binary }, stdio: ['ignore', 'pipe', 'pipe'],
  });
  assert.equal(tty.status, 0, tty.stderr);
  assert(tty.stdout.includes(url) && tty.stdout.includes('Could not open browser'));
  if (tailnet) assert(tty.stdout.includes('code execution') && tty.stdout.includes(email));
  const second = code(tty.stdout);
  assert(second !== secret);
  browser = await engine.launch({
    args: browserArgs,
    ...(engine === chromium
      ? (process.env.CHROME ? { executablePath: process.env.CHROME } : { channel: 'chrome' })
      : {}),
    env: { HOME: root, TMPDIR: root, PATH: '/usr/bin:/bin' },
  });
  const context = await browser.newContext({ viewport: { width: 1200, height: 840 } });
  const page = await context.newPage();
  page.setDefaultTimeout(6500);
  const errors = [];
  const requests = [];
  let exchanges = 0;
  let renewals = 0;
  page.on('pageerror', error => errors.push(error.message));
  page.on('request', request => {
    requests.push(request.url());
    if (request.method() === 'POST' && request.url() === url + 'api/v1/session') exchanges++;
    if (request.method() === 'POST' && request.url() === url + 'api/v1/session/activity') renewals++;
  });
  page.on('dialog', dialog => { errors.push(dialog.message()); void dialog.dismiss(); });
  const pair = async (value, origin = url) => {
    await page.getByLabel('Pairing code').fill(value);
    const [response] = await Promise.all([
      page.waitForResponse(response =>
        response.request().method() === 'POST' && response.url() === origin + 'api/v1/session'),
      page.getByRole('button', { name: 'Open dashboard' }).click(),
    ]);
    assert.equal(response.status(), 200, `${engine.name()} pairing POST failed`);
    await page.getByText('Live', { exact: true }).waitFor();
    return (await response.json()).token;
  };
  const document = await page.goto(url);
  await page.getByLabel('Pairing code').waitFor();
  assert.equal(await document.headerValue('referrer-policy'), 'no-referrer');
  if (tailnet) {
    await page.getByText(/authorize code execution on the tracker host/).waitFor();
    await page.getByText('trk dashboard --tailscale --no-open', { exact: true }).waitFor();
  }
  const version = execFileSync(binary, ['--version'], options).trim().replace(/^trk /, '');
  assert.match(version, /^\d+\.\d+\.\d+/);
  const header = page.getByRole('banner');
  const build = header.getByText(version, { exact: true });
  await build.waitFor({ state: 'visible' });
  if (headerOnly) await page.setViewportSize({ width: 320, height: 840 });
  const bearer = await pair(secret);
  if (headerOnly) {
    const tabs = page.getByRole('navigation', { name: 'Dashboard' });
    for (const [width, tab] of [[320, 'Epics'], [1200, 'Issues']]) {
      await page.setViewportSize({ width, height: 840 });
      await build.waitFor({ state: 'visible' });
      await header.getByText('Live', { exact: true }).waitFor();
      assert(await header.evaluate(node => node.scrollWidth <= node.clientWidth));
      const link = tabs.getByRole('link', { name: tab });
      await link.click();
      await tabs.getByRole('link', { name: tab, current: 'page' }).waitFor();
    }
    assert.deepEqual(errors, []);
    console.log(`PASS ${engine.name()} ${browser.version()}: ${version} visible at 320px and 1200px; pairing, status and tabs usable`);
    break smoke;
  }
  if (activityOnly) {
    await exerciseActivity(page, context, () => renewals, () => pair(bootstrap().code));
    assert.deepEqual(errors, []);
    console.log(`PASS ${engine.name()} ${browser.version()}: activity-only renewal, throttling, failed reports and re-pairing`);
    break smoke;
  }
  if (attentionOnly) {
    await exerciseAttention({ page, context, cli, cliAt, create, email, target });
    assert.deepEqual(errors, []);
    console.log(`PASS ${engine.name()} ${browser.version()}: attention membership, browser permission, notification clicks and reconnects`);
    break smoke;
  }
  if (rexOnly) {
    const next = scoped('Another inland run', 'inland');
    await exerciseRexLaunch(page, url, inland.id, next.id);
    assert.deepEqual(errors, []);
    console.log(`PASS ${engine.name()} ${browser.version()}: Rex launch review, literal one-time message, lost-receipt retry, and a second launch with no message`);
    break smoke;
  }
  if (navigationOnly) {
    await exerciseNavigation({ page, context, target, cli, create, scoped, close, email, url, bearer, repository: blocked.repository });
    await page.goto(url);
    await exerciseAttention({ page, context, cli, cliAt, create, email, target });
    await exerciseEpicTab({ page, target, cli, create, scoped, close, url, repository: blocked.repository });
    assert.deepEqual(errors, []);
    assert.deepEqual(readFileSync(tracker + '/config.toml'), config);
    if (!tailnet) {
      // Pair against a real reader session after restarting this disposable home
      // without a configured human. The catalog and issue history stay intact.
      assert.equal(cli('server', 'stop').running, false);
      writeFileSync(tracker + '/config.toml', 'schema = 2\nuse = "std.compositions.local"\n[imports]\nstd = "builtin:standard@1"\n');
      server = spawn(binary, ['dashboard', '--no-open'], { env, cwd: root });
      const readerUrl = await line(server.stdout);
      assert.match(readerUrl, /^http:\/\/127\.0\.0\.1:\d+\/$/);
      await page.goto(readerUrl + '#tab=epics');
      await pair(bootstrap().code, readerUrl);
      await page.getByRole('link', { name: 'empty-navigation', exact: true }).waitFor();
      assert.equal(await page.getByRole('button', { name: 'New epic', exact: true }).count(), 0);
      assert.equal(await page.getByRole('button', { name: /^(Edit|Archive) epic / }).count(), 0);
      await page.getByRole('checkbox', { name: 'Show archived' }).check();
      await page.getByRole('link', { name: 'harbor-crossings', exact: true }).waitFor();
      assert.equal(await page.getByRole('button', { name: /^(Edit|Archive) epic / }).count(), 0);
      const description = page.getByText('Change both', { exact: true });
      assert.equal(await description.isVisible(), false);
      await page.getByLabel('Description for harbor-crossings', { exact: true }).click();
      await description.waitFor();
      await page.getByRole('link', { name: 'old-crossings', exact: true }).click();
      await page.locator('.closed .row').getByText('Retired crossing', { exact: true }).waitFor();
      await page.getByText('Read only · no human identity configured', { exact: true }).waitFor();
      assert.equal(await page.getByRole('button', { name: 'New issue', exact: true }).count(), 0);
    }
    assert.deepEqual(errors, []);
    console.log(`PASS ${engine.name()} ${browser.version()}: keyboard navigation, scoped epics, saved views, exact IDs, bidirectional shared-blocker graph, responsive layouts, permission and reconnect-safe attention links, alphabetical Epics with independent disclosures across live refreshes, epic history/live counts, atomic edits and archive${tailnet ? '' : ', and read-only browsing'}`);
    break smoke;
  }
  for (let i = 0; i < 2; i++) {
    const live = page.getByText('Live', { exact: true });
    const prompt = page.getByLabel('Pairing code');
    await page.reload();
    await live.or(prompt).first().waitFor();
    assert(await live.isVisible(), 'valid session must go live instead of prompting on reload');
  }
  assert.equal(exchanges, 1, 'reload must not exchange another pairing code');
  assert.equal(renewals, 0, 'pairing and same-tab reload must not report activity');
  assert.deepEqual(await page.locator('section h2').allTextContents(),
    ['Needs you 0', 'In flight 1', 'Waiting 0', 'Ready 2', 'Blocked 1']);
  await page.locator('#tab-queue').getByText('stopped', { exact: true }).waitFor();
  assert.deepEqual(readFileSync(tracker + '/trk.db'), db);
  assert.deepEqual(readFileSync(tracker + '/config.toml'), config);
  assert.equal(cli('dashboard').etag, before.etag);
  await page.evaluate(() => window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Shift' })));
  const [activity] = await Promise.all([
    page.waitForResponse('**/api/v1/session/activity'),
    page.keyboard.press('j'),
  ]);
  assert.equal(activity.status(), 204, 'trusted keyboard activity renews the paired session');
  assert.equal(renewals, 1, 'synthetic input must not report activity');
  await page.keyboard.press('j');
  await page.keyboard.press('Enter');
  const aside = page.locator('aside');
  await aside.getByText(unsafe, { exact: true }).waitFor();
  if (tailnet) {
    await page.getByText(`Tailnet · Full dashboard access as human:${email}`).waitFor();
    await aside.getByRole('button', { name: 'Edit issue' }).waitFor();
  }
  assert.equal(await aside.locator('img').count(), 0);
  assert.equal(await aside.getByRole('link', { name: /Map/ }).getAttribute('href'), 'https://example.org/map');
  await aside.locator('summary').first().click();
  await aside.locator('pre:visible').first().waitFor();
  const deep = page.url();
  assert.equal(await aside.locator('.issue-detail-heading .meta-id').textContent(), first);
  assert.equal(deep, url + '#issue=' + first);
  await page.keyboard.press('Escape');
  const allRows = page.locator('.row');
  const issueRow = id => page.locator(`.row[data-id="${id}"]`);
  const panel = page.locator('#facet-panel');
  const epicFilter = page.locator('#work-epic');
  const option = value => panel.locator(`input[value="${value}"]`);
  const count = value => panel.locator('label').filter({ has: page.locator(`input[value="${value}"]`) }).locator('.facet-count').innerText();
  const finish = () => panel.getByRole('button', { name: 'Done' }).click();
  const assertEpics = async (names, ...selected) => {
    await epicFilter.click();
    await option('none').waitFor();
    const values = selector => panel.locator(selector).evaluateAll(items => items.map(item => item.value));
    assert.deepEqual(await values('[type=checkbox]'), ['none', ...names.map(name => ':' + name)]);
    assert.deepEqual(await values(':checked'), selected);
    await finish();
  };
  const allEpics = ['independent', 'retired', 'routing'];
  await assertEpics(allEpics);
  await epicFilter.click();
  assert.equal(await count(':routing'), '2');
  assert.equal(await count(':retired'), '1');
  await option(':routing').check();
  await option(':retired').check();
  await option(':independent').check();
  await finish();
  assert.equal(await allRows.count(), 4);
  await chooseRepository(page, blocked.repository.id, inland.repository.id);
  await assertEpics(['retired', 'routing'], ':retired', ':routing');
  await page.locator('#work-repo').click();
  assert.equal(await count(blocked.repository.id), '2');
  assert.equal(await count(inland.repository.id), '0');
  assert.equal(await count('none'), '1');
  await finish();
  await epicFilter.click();
  await page.screenshot({ path: target + '/console-filters-wide.png' });
  await finish();
  assert.equal(await allRows.count(), 2);
  await issueRow(inland.id).waitFor({ state: 'hidden' });
  await chooseRepository(page, inland.repository.id);
  await page.getByRole('button', { name: 'Remove Epic: retired' }).click();
  await assertEpics(['retired', 'routing'], ':routing');
  await issueRow(blocked.id).waitFor();
  assert.equal(await allRows.count(), 1);
  const search = page.getByLabel('Find issue');
  await search.fill('no visible rows');
  await issueRow(blocked.id).waitFor({ state: 'hidden' });
  await assertEpics(['retired', 'routing'], ':routing');
  await search.clear();
  await chooseRepository(page, 'none', blocked.repository.id);
  await assertEpics(['independent', 'routing'], ':routing');
  await issueRow(first).waitFor();
  assert.equal(await allRows.count(), 1);
  await chooseRepository(page, inland.repository.id, 'none');
  await assertEpics([]);
  await issueRow(inland.id).waitFor();
  assert(!new URLSearchParams(new URL(page.url()).hash.slice(1)).has('epic'));
  await chooseRepository(page, '');
  await assertEpics(allEpics);
  await page.locator('#work-status').click();
  assert.equal(await count('closed'), '2');
  await option('open').check();
  await option('closed').check();
  await finish();
  assert.equal(await allRows.count(), 5);
  await page.locator('#work-type').click();
  assert.equal(await count('change'), '3');
  assert.equal(await count('research'), '2');
  await option('research').check();
  await issueRow(blocked.id).waitFor({ state: 'hidden' });
  await page.locator('.closed .row').getByText('Independent survey').waitFor();
  assert.equal(await allRows.count(), 2);
  await option('change').check();
  await issueRow(blocked.id).waitFor();
  assert.equal(await allRows.count(), 5);
  await panel.getByRole('button', { name: 'All types 5' }).click();
  await page.locator('#work-priority').click();
  assert.equal(await count('P3'), '1');
  await option('P3').check();
  await issueRow(first).waitFor({ state: 'hidden' });
  await issueRow(inland.id).waitFor();
  assert.equal(await allRows.count(), 1);
  await option('P2').check();
  await issueRow(first).waitFor();
  assert.equal(await allRows.count(), 5);
  await panel.getByRole('button', { name: 'All priorities 5' }).click();
  await page.locator('#work-status').click();
  await panel.getByRole('button', { name: 'All statuses 6' }).click();
  await issueRow(busy).waitFor();
  assert.equal(await allRows.count(), 6);
  await epicFilter.click();
  await option(':retired').check();
  await issueRow(first).waitFor({ state: 'hidden' });
  assert.equal(await allRows.count(), 1);
  await panel.getByRole('button', { name: 'All epics 6' }).click();
  await page.locator('#work-status').click();
  await panel.getByRole('button', { name: 'Active only 4' }).click();
  await page.locator('.closed').waitFor({ state: 'hidden' });
  assert.equal(await allRows.count(), 4);
  await page.getByRole('button', { name: 'Reset filters' }).click();
  await chooseRepository(page, blocked.repository.id);
  await assertEpics(['retired', 'routing']);
  await page.locator('.blocked .row').click();
  await aside.getByRole('link', { name: /Select a route/ }).click();
  await aside.getByText(unsafe, { exact: true }).waitFor();
  assert(page.url().includes('repo=' + blocked.repository.id));
  await page.goto(deep);
  await page.reload();
  await aside.getByText(unsafe, { exact: true }).waitFor();
  const beforeBackground = renewals;
  cli('note', first, 'Updated by CLI');
  cli('wait', busy, '--reason', 'Review the tide window');
  await page.locator('section.attention .row').getByText('Review the tide window').waitFor();
  await aside.getByText('Updated by CLI', { exact: true }).waitFor();
  await context.setOffline(true);
  await page.getByText('Disconnected · retrying').waitFor();
  cli('note', first, 'Written while disconnected');
  await context.setOffline(false);
  await aside.getByText('Written while disconnected', { exact: true }).waitFor();
  await page.getByText('Live', { exact: true }).waitFor();
  assert.equal(renewals, beforeBackground, 'background invalidations and reconnect do not report activity');
  await page.screenshot({ path: target + '/console-wide.png' });
  await page.setViewportSize({ width: 340, height: 680 });
  const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
  assert(await fits());
  await page.screenshot({ path: target + '/console-small.png' });
  await page.getByRole('link', { name: /Back to work/ }).click();
  await issueRow(first).waitFor();
  assert(await fits());
  await exerciseWrites(page, blocked.repository);
  await exerciseSession(page, first);
  assert.deepEqual(readFileSync(tracker + '/config.toml'), config);
  const after = cli('dashboard');
  assert.deepEqual(after.workers, before.workers);
  assert.deepEqual(after.queue, before.queue);
  assert.deepEqual(after.condition_runs, []);
  await exerciseAutomation(page, config);
  if (!tailnet) await exerciseQueuedResume(page);

  const unpaired = await context.newPage();
  await unpaired.goto(url);
  await unpaired.getByLabel('Pairing code').waitFor({ timeout: 6500 });
  // Revoke while the paired tab is away so startup, not a live
  // reconnect, is what encounters and discards the stale bearer.
  await page.goto('about:blank');
  assert.equal(await unpaired.evaluate(async bearer => (await fetch('/api/v1/session', {
    method: 'DELETE', credentials: 'omit', referrerPolicy: 'same-origin',
    headers: { Authorization: `Bearer ${bearer}` },
  })).status, bearer), 204);
  await page.goto(deep);
  await page.getByText(/^Session ended\./).waitFor();
  await page.reload();
  await page.getByLabel('Pairing code').waitFor();
  assert.equal(await page.getByRole('alert').count(), 0, 'rejected bearer must not be retried');
  await unpaired.close();
  assert.equal(exchanges, 1);
  // A live tab returns to pairing on stream termination plus rejected reconnect,
  // without a click or reload. The stopped session cannot be renewed.
  const { code: freshCode } = bootstrap();
  const liveBearer = await pair(freshCode);
  const ended = await page.evaluate(async bearer => {
    const headers = { Authorization: `Bearer ${bearer}` };
    const options = { credentials: 'omit', referrerPolicy: 'same-origin', headers };
    const logout = await fetch('/api/v1/session', { ...options, method: 'DELETE' });
    const late = await fetch('/api/v1/session/activity', { ...options, method: 'POST' });
    return [logout.status, late.status];
  }, liveBearer);
  assert.deepEqual(ended, [204, 401]);
  await page.getByText(/^Session ended\./).waitFor();
  assert.equal(await page.evaluate(() => sessionStorage.getItem('trk.dashboard.bearer')), null);
  assert.deepEqual(errors, []);
  assert(requests.every(r => r === 'about:blank' || (r.startsWith(url) &&
    [secret, second, freshCode, bearer, liveBearer].every(credential => !r.includes(credential)))));
  const scope = `${tailnet ? 'isolated HTTPS' : 'local'} creation, lost-response replay, stale edit, checkout catalog, triage, human history, isolated launch, exact session, delivery, CLI attach guidance, replace wait and resume`;
  console.log(`PASS ${engine.name()} ${browser.version()}: ${scope}, install, PTY fallback, pairing, activity-only renewal, reload, CLI sync, reconnect, live revocation, keyboard, scoped epic filters, deep link, escaping, narrow layout, read-only preview and independent automation controls`);
} finally {
  await browser?.close();
  proxy?.close();
  if (server && !tailnet) {
    assert.equal(cli('server', 'stop').running, false);
  } else if (server && server.exitCode === null && server.signalCode === null) {
    const stopped = once(server, 'exit');
    server.kill('SIGTERM');
    await stopped;
    // A confirmed tailnet worker start brings up the independent local owner.
    cli('server', 'stop');
  }
  if (rexOnly) {
    let pids = [];
    try { pids = JSON.parse(readFileSync(root + '/state')).pids ?? []; }
    catch (error) { if (error.code !== 'ENOENT') throw error; }
    for (const pid of pids) {
      try { process.kill(-pid, 'SIGKILL'); }
      catch (error) { if (error.code !== 'ESRCH') throw error; }
    }
  }
  rmSync(root, { recursive: true, force: true });
}

async function exerciseActivity(page, context, count, pairAgain) {
  const activity = '**/api/v1/session/activity';
  const live = page.getByText('Live', { exact: true });
  const report = async (input, status = 204) => {
    const [response] = await Promise.all([page.waitForResponse(activity), input()]);
    assert.equal(response.status(), status);
  };
  await page.clock.install();
  await page.reload();
  await live.waitFor();
  assert.equal(count(), 0, 'pairing, reload and subscription must not report activity');
  await page.getByRole('searchbox', { name: 'Find issue' }).focus();

  await report(() => page.keyboard.press('a'));
  await page.keyboard.type('b'.repeat(19));
  await page.clock.fastForward(100);
  const typing = count();
  await page.clock.fastForward(5_000);
  assert.equal(count(), typing, 'no trailing activity report after an idle interval');
  await page.mouse.move(600, 400);
  await report(() => page.mouse.wheel(0, 20));
  for (let i = 1; i < 20; i++) await page.mouse.wheel(0, 20);
  await page.clock.fastForward(100);
  const scrolling = count() - typing;
  console.log(`Activity POSTs: 20 keydowns → ${typing}, 20 wheels → ${scrolling}`);
  assert.equal(typing, 1, 'typing burst must report only its first interaction');
  assert.equal(scrolling, 1, 'continued activity must renew, but the wheel burst must coalesce');
  await page.keyboard.press('Escape');
  assert.equal(count(), 2, 'keyboard and wheel must share one throttle');

  await page.clock.fastForward(5_000);
  await page.evaluate(() => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Shift' }));
    window.dispatchEvent(new WheelEvent('wheel'));
    window.dispatchEvent(new PointerEvent('pointerdown'));
    window.dispatchEvent(new MouseEvent('click'));
    // Emulate the visibility signal without relying on headless tab focus.
    Object.defineProperty(document, 'hidden', { configurable: true, value: true });
  });
  await page.keyboard.press('Shift');
  await page.evaluate(() => { delete document.hidden; });
  await context.setOffline(true);
  await page.getByText('Disconnected · retrying').waitFor();
  await context.setOffline(false);
  await live.waitFor();
  assert.equal(count(), 2, 'synthetic, hidden and reconnect activity must not report');

  await page.route(activity, route => route.fulfill({ status: 503 }), { times: 1 });
  await report(() => page.mouse.click(600, 400), 503);
  await page.keyboard.press('Shift');
  await page.clock.fastForward(5_000);
  assert.equal(count(), 3, 'failure must neither reset the throttle nor schedule a retry');

  await page.route(activity, route => route.fulfill({ status: 401 }), { times: 1 });
  await report(() => page.keyboard.press('Shift'), 401);
  await page.getByText(/^Session ended\./).waitFor();
  assert.equal(await page.evaluate(() => sessionStorage.getItem('trk.dashboard.bearer')), null);
  assert.equal(count(), 4);
  await pairAgain();
  await report(() => page.keyboard.press('Shift'));
  assert.equal(count(), 5, 'the first interaction after pairing again must renew immediately');
}

async function exerciseAutomation(page, config) {
  // Only this new, empty epic is eligible. Never run a harness or a gate.
  cli('epic', 'create', 'automation-preview');
  const file = tracker + '/config.toml';
  writeFileSync(file, config + "\n[workers.preview]\nquery='epic=automation-preview'\nslots=1\n");
  const nav = page.getByRole('navigation', { name: 'Dashboard' });
  const tab = name => nav.getByRole('link', { name, exact: true });
  const show = name => tab(name).click();
  const badge = (name, text) => tab(name).getByText(text, { exact: true }).waitFor();
  const panel = page.locator('.automation');
  const button = name => page.getByRole('button', { name, exact: true });
  const apply = async (name, expected = 200) => {
    const [response] = await Promise.all([
      page.waitForResponse('**/api/v1/automation/actions'),
      button('Confirm ' + name.toLowerCase()).click(),
    ]);
    assert.equal(response.status(), expected, name);
    assert(!(await response.text()).includes('queue.log'));
  };
  await show('Queue');
  await panel.getByText('disabled · stopped').waitFor();
  await show('Workers');
  await panel.getByText('no_match').waitFor();
  await button('Start worker').click();
  await button('Cancel').click();
  assert.equal(cli('dashboard').workers[0].enabled, false);
  await show('Queue');
  await button('Start queue').click();
  assert.equal(cli('dashboard').queue.enabled, false);
  writeFileSync(file, readFileSync(file, 'utf8') + '\n# changed after review\n');
  await apply('Start queue', 409);
  await panel.getByText(/Automation changed/).waitFor();
  assert.equal(cli('dashboard').queue.enabled, false);
  await Promise.all([page.waitForResponse('**/api/v1/automation'), button('Refresh automation').click()]);
  await button('Start queue').click();
  await apply('Start queue');
  await panel.getByText('enabled · running').first().waitFor();
  await badge('Queue', 'running');
  await badge('Workers', '0');
  assert.equal(cli('dashboard').workers[0].enabled, false);
  await show('Workers');
  await button('Start worker').click();
  await apply('Start worker');
  await button('Pause worker').waitFor();
  assert(cli('dashboard').queue.enabled);
  await show('Queue');
  await badge('Workers', '1');
  await button('Stop queue').click();
  await apply('Stop queue');
  await panel.getByText('disabled · stopped').waitFor();
  const state = cli('dashboard');
  assert(!state.queue.enabled && state.workers[0].enabled);
  assert.equal(state.workers[0].status, 'running');
  assert.equal(state.queue.supervisor, null);
  await show('Workers');
  await badge('Queue', 'stopped');
  await button('Pause worker').click();
  await apply('Pause worker');
  await panel.getByText('paused · disabled').waitFor();
  await show('Issues');
  await badge('Workers', '0');
  await show('Workers');
  assert(!cli('dashboard').workers[0].enabled);
  await button('Supervisor log').click();
  await panel.getByText(/latest 32 KiB/).waitFor();
  await page.screenshot({ path: target + '/console-automation.png' });
}

// With both automatic launches and gate checks disabled, a human resume
// must still drain as soon as the other session gives up the single slot.
async function exerciseQueuedResume(page) {
  function start(title) {
    const id = create(title, '--epic', 'automation-preview');
    const { results } = cli('worker', 'tick', 'preview');
    assert.equal(results[0].issue, id);
    const claim = cli('show', id).claim;
    const asOwner = (...args) => invoke({
      ...options, env: { ...env, TRK_ACTOR: claim.actor, TRK_RUN_ID: claim.run_id },
    }, args);
    return { id, claim, asOwner };
  }
  const waiting = start('Wait for a route decision');
  waiting.asOwner('wait', waiting.id, '--reason', 'Which route?');
  const busy = start('Check alternate routes');
  const workers = page.getByRole('article', { name: 'Workers' });
  await workers.getByText(/2 owned · 0 available for new launches/).waitFor();
  await workers.getByRole('link', { name: `#${waiting.id} · waiting` }).click();
  const sessions = page.locator('aside .sessions');
  const resume = sessions.getByRole('button', { name: 'Resume session' });
  await resume.click();
  const dialog = page.getByRole('dialog');
  const decision = 'Take the western route';
  await dialog.getByLabel('Decision or instructions').fill(decision);
  const [response] = await Promise.all([
    page.waitForResponse('**/api/v1/session-actions'),
    dialog.getByRole('button', { name: 'Resume session' }).click(),
  ]);
  assert.deepEqual(await response.json(), { run_id: waiting.claim.run_id, delivered: false, outcome: 'queued' });
  await sessions.getByText(/Resume request queued for worker capacity/).waitFor();
  await page.locator('aside').getByText(/Resume queued · human/).waitFor();
  assert.equal(await resume.count(), 0);
  assert.equal(cli('show', waiting.id).claim, null);
  const messages = () => readFileSync(root + '/messages', 'utf8').split(decision).length - 1;
  assert.equal(messages(), 0);

  await page.getByRole('navigation', { name: 'Dashboard' }).getByRole('link', { name: 'Workers', exact: true }).click();
  const queued = workers.getByRole('link', { name: `#${waiting.id}`, exact: true });
  await queued.waitFor();
  // A restored claim can be visible before the launcher finishes pasting.
  const delivery = watch(root + '/messages');
  try {
    const sent = once(delivery, 'change', { signal: AbortSignal.timeout(6500) });
    busy.asOwner('release', busy.id, '-m', 'Done checking alternatives');
    await sent;
  } finally { delivery.close(); }
  await workers.getByRole('link', { name: `#${waiting.id} · claimed` }).waitFor();
  await queued.waitFor({ state: 'detached' });
  const restored = cli('show', waiting.id).claim;
  assert.equal(restored.run_id, waiting.claim.run_id);
  assert.equal(restored.authority_generation, waiting.claim.authority_generation + 1);
  assert.equal(messages(), 1);
  assert.equal(readFileSync(root + '/targets', 'utf8').trim().split('\n').at(-1), waiting.claim.terminal);
}

async function exerciseWrites(page, repository) {
  const human = 'human:' + email;
  const operations = '**/api/v1/operations';
  const aside = page.locator('aside');
  const dialog = page.getByRole('dialog');
  const field = name => dialog.getByLabel(name, { exact: true });
  const button = name => page.getByRole('button', { name, exact: true });
  const click = name => button(name).click();
  const confirm = async () => {
    await click('Confirm');
    await dialog.waitFor({ state: 'hidden' });
  };
  const preview = async () => {
    await click('Preview');
    await button('Confirm').waitFor();
  };
  const save = async () => { await preview(); await confirm(); };
  const detail = title => aside.getByRole('heading', { name: title, exact: true }).waitFor();
  const byTitle = title => cli('list').filter(issue => issue.title === title);
  const lookups = [];
  page.on('request', request => {
    if (request.url().endsWith('/api/v1/catalog')) {
      const { checkout } = request.postDataJSON();
      if (checkout) lookups.push(checkout);
    }
  });

  // A board filter must not opt the user into a checkout, even on mobile.
  await chooseRepository(page, repository.id);
  await page.locator('.ready .row').first().waitFor({ state: 'hidden' });
  await click('New issue');
  const independent = 'Compare ferry timetables';
  await field('Title').fill(independent);
  await field('question').fill('Which crossing is faster?');
  await field('scope').fill('Compare weekday schedules.');
  assert.equal(await field('Checkout path').inputValue(), '');
  assert.equal(await field('Type').inputValue(), 'research');
  assert(await dialog.evaluate(d => d.scrollWidth <= d.clientWidth));
  await page.screenshot({ path: target + '/console-create.png' });
  await preview();
  assert.deepEqual(byTitle(independent), []);

  // Let the real server commit, then lose only its response. Retrying must
  // replay the same intent, not create a second issue with the same answers.
  if (tailnet) {
    loseNextOperation = true;
  } else {
    await page.route(operations, async route => {
      const response = await route.fetch({ maxRedirects: 0 });
      assert(response.ok());
      await route.abort();
    }, { times: 1 });
  }
  const [lost] = await Promise.all([page.waitForRequest(operations), click('Confirm')]);
  await button('Retry same request').waitFor();
  assert(!loseNextOperation);
  const [created] = byTitle(independent);
  assert.equal(created.repository, null);
  assert.equal(created.created_by, human);
  const [retry] = await Promise.all([page.waitForResponse(operations), click('Retry same request')]);
  assert(retry.ok());
  const key = lost.headers()['idempotency-key'];
  assert(key);
  assert.equal(retry.request().headers()['idempotency-key'], key);
  assert.equal(retry.request().postData(), lost.postData());
  await detail(independent);
  assert.deepEqual(byTitle(independent).map(issue => issue.id), [created.id]);
  await aside.getByText('Which crossing is faster?', { exact: true }).waitFor();
  await page.getByRole('link', { name: /Back to work/ }).click();
  await page.setViewportSize({ width: 1200, height: 840 });

  const tabs = page.getByRole('navigation', { name: 'Dashboard' });
  await tabs.getByRole('link', { name: 'Epics', exact: true }).click();
  await click('New epic');
  await field('Name').fill('departures');
  await field('Description').fill('Reliable sailing times');
  await confirm();
  assert.equal(cli('epic', 'list').find(epic => epic.name === 'departures').created_by, human);
  await page.getByText('Created epic “departures”.', { exact: true }).waitFor();
  const departures = page.getByRole('listitem').filter({ has: page.getByRole('link', { name: 'departures', exact: true }) });
  await departures.getByLabel('Description for departures', { exact: true }).click();
  await departures.getByText('Reliable sailing times', { exact: true }).waitFor();
  await departures.getByText('0 total · 0 active', { exact: true }).waitFor();
  await tabs.getByRole('link', { name: 'Issues', exact: true }).click();

  await click('New issue');
  const title = 'Publish ferry times';
  await field('Checkout path').fill(repository.primary_root);
  await dialog.getByText(/\.trk\/config\.toml/).first().waitFor();
  assert.deepEqual(lookups, []);
  await click('Trust and load');
  await field('acceptance_criteria').fill('Times match the posted schedule.');
  assert.deepEqual(lookups, [repository.primary_root]);
  await field('Title').fill(title);
  await field('scope').fill('Show the next sailing.');
  await field('Priority').selectOption('P1');
  await field('Epic').selectOption({ label: 'departures' });
  await field('Tags').fill('timetable');
  await save();
  await detail(title);
  const [ticket] = byTitle(title);
  const show = () => cli('show', ticket.id);
  assert.equal(ticket.repository.id, repository.id);
  assert.equal(ticket.epic, 'departures');
  assert.equal(ticket.priority, 'P1');
  assert.deepEqual(ticket.tags, ['timetable']);
  assert.equal(ticket.content.answers.acceptance_criteria, 'Times match the posted schedule.');

  // Interleave the CLI edit after the preview, while the POST is in flight.
  // SSE cannot make this test accidentally send the newer revision instead.
  await click('Edit issue');
  await click('Trust and load');
  await field('Type').selectOption('bug');
  const draft = 'Correct ferry times';
  const sailing = 'Harbor = east\nDepart 09:05';
  await field('Title').fill(draft);
  await field('sailing').fill(sailing);
  await field('observed_delay').fill('15 minutes');
  await preview();
  await page.route(operations, async route => {
    cli('edit', ticket.id, '--title', 'Publish weekday ferry times');
    await route.continue();
  }, { times: 1 });
  await click('Confirm');
  await dialog.getByRole('alert').filter({ hasText: 'stale_issue' }).waitFor();
  assert.equal(show().title, 'Publish weekday ferry times');
  assert.equal(await field('Title').inputValue(), draft);
  assert.equal(await field('sailing').inputValue(), sailing);
  await page.screenshot({ path: target + '/console-stale.png' });
  await click('Use latest revision');
  const merged = 'Correct weekday ferry times';
  await field('Title').fill(merged);
  await save();
  await detail(merged);
  const edited = show();
  assert.equal(edited.type, 'bug');
  assert.deepEqual(edited.content.answers, { sailing, observed_delay: '15 minutes' });
  const edits = cli('log', ticket.id).filter(e => e.op === 'set');
  assert.deepEqual(edits.map(e => [e.actor, e.payload.changes.title?.to, e.payload.changes.epic?.to]), [
    [human, undefined, 'departures'], [env.TRK_ACTOR, 'Publish weekday ferry times', undefined], [human, merged, undefined],
  ]);

  await click('Add note');
  const note = 'Checked the harbor notice.';
  await field('Note').fill(note);
  await confirm();
  await aside.getByText(note, { exact: true }).waitFor();
  assert.deepEqual(show().notes.map(n => [n.actor, n.body]), [[human, note]]);
  await click('Add link');
  const url = 'https://example.org/departures';
  await field('URL').fill(url);
  await field('Label').fill('Schedule');
  await save();
  const link = aside.getByRole('link', { name: /Schedule/ });
  assert.equal(await link.getAttribute('href'), url);
  await click('Remove link');
  await save();
  await link.waitFor({ state: 'hidden' });
  assert.deepEqual(show().links ?? [], []);

  await click('Add blocker');
  await field('Blocker ID').fill(created.id);
  await preview();
  await dialog.getByText(/Not ready/).waitFor();
  assert(show().derived.ready);
  await confirm();
  const blocker = aside.getByRole('link', { name: new RegExp(independent) });
  await blocker.waitFor();
  assert.deepEqual(show().derived.blocked_by, [created.id]);
  await click('Remove blocker');
  await save();
  await blocker.waitFor({ state: 'hidden' });
  assert(show().derived.ready);

  for (const [action, state] of [
    ['Claim', 'claimed'], ['Release', 'open'], ['Claim', 'claimed'],
    ['Close issue', 'closed'], ['Reopen', 'open'],
  ]) {
    await click(action);
    if (action !== 'Claim') await field('Message').fill(`${action}: schedule review`);
    await save();
    await aside.locator(`.issue-detail-heading [data-state="${state === 'closed' ? 'done' : state}"]`).waitFor();
    const current = show();
    assert.equal(current.state, state);
    if (state === 'claimed') assert.equal(current.claim.actor, human);
    if (state === 'closed') assert.equal(current.close_reason, 'done');
  }
  await aside.locator('details.activity summary').getByText(human, { exact: true }).first().waitFor();
  const events = cli('log', ticket.id);
  assert.deepEqual(events.filter(e => e.actor !== human).map(e => [e.op, e.actor]), [['set', env.TRK_ACTOR]]);
}

async function exerciseRexLaunch(page, url, first, second) {
  const state = () => JSON.parse(readFileSync(root + '/state'));
  const dialog = page.getByRole('dialog');
  const panel = page.locator('aside .sessions');
  const open = panel.getByRole('button', { name: 'Preview launch', exact: true });
  const button = name => dialog.getByRole('button', { name, exact: true });
  const message = dialog.getByRole('textbox', { name: 'Launch message (optional)' });
  const trust = dialog.getByLabel('I trust these settings and this destination.');
  const actions = '**/api/v1/session-actions';
  const text = '  Inspect {{ issue.title }}\nLiteral {% include "missing.j2" %}  \n';
  const blocks = [];
  for (const [id, decision, previousTabs] of [[first, 'Create', 0], [second, 'Reuse', 1]]) {
    await page.goto(`${url}#issue=${id}`);
    await open.click();
    await message.waitFor();
    assert.equal(await message.inputValue(), '');
    if (id === first) {
      await message.fill('Discard this draft');
      await button('Cancel').click();
      await dialog.waitFor({ state: 'hidden' });
      await open.click();
      await message.waitFor();
      assert.equal(await message.inputValue(), '');
      await dialog.getByLabel('Launcher profile').selectOption('tmux');
      await message.fill("'".repeat(40_000));
      await button('Check destination').click();
      await dialog.getByRole('alert').filter({ hasText: 'shorten or edit it' }).waitFor();
      assert.equal(cli('show', id).state, 'open');
      await message.fill(text);
    }
    const check = async () => {
      await button('Check destination').click();
      await dialog.getByText(`${decision} Rex session inland`, { exact: false }).waitFor();
      assert(await button('Launch session').isDisabled());
      assert.equal(await message.inputValue(), id === first ? text : '');
      assert(!(await message.isEditable()));
    };
    await dialog.getByLabel('Launcher profile').selectOption('rex');
    assert.equal(await dialog.getByLabel(/Rex session ID/).count(), 0);
    await check();
    assert.equal(state().windows.length, previousTabs);
    assert.equal(state().sessions.length, previousTabs);
    assert.equal(cli('show', id).state, 'open');
    let original;
    if (id === first) {
      await trust.check();
      await button('Change destination').click();
      assert(await message.isEditable());
      assert.equal(await message.inputValue(), text);
      await check();
      await message.scrollIntoViewIfNeeded();
      await page.screenshot({ path: target + '/console-launch-message.png' });
      await page.route(actions, async route => {
        original = route.request();
        const response = await route.fetch({ maxRedirects: 0 });
        assert(response.ok(), `launch HTTP ${response.status()}: ${await response.text()}`);
        await route.fulfill({ status: 502 });
      }, { times: 1 });
    }
    await trust.check();
    if (id === first) {
      await button('Launch session').click();
      await dialog.getByRole('alert').filter({ hasText: 'Outcome unknown' }).waitFor();
      assert(await message.isDisabled());
      assert.equal(await message.inputValue(), text);
    }
    const [response] = await Promise.all([
      page.waitForResponse(actions),
      button(id === first ? 'Retry same request' : 'Launch session').click(),
    ]);
    assert(response.ok(), `launch HTTP ${response.status()}: ${await response.text()}`);
    if (id === first) {
      assert.equal(response.request().headers()['idempotency-key'], original.headers()['idempotency-key']);
      assert.equal(response.request().postData(), original.postData());
      assert.equal(response.request().postDataJSON().launch.note, text);
    } else {
      assert(!Object.hasOwn(response.request().postDataJSON().launch, 'note'));
    }
    const { run_id, terminal } = await response.json();
    await panel.getByRole('link', { name: run_id, exact: true }).waitFor();
    blocks.push(terminal);
  }
  const launched = state();
  assert.equal(launched.sessions.length, 1);
  assert.equal(launched.sessions[0].payload.label, 'inland');
  assert.deepEqual(launched.windows.map(w => w.payload.session_id),
    [launched.sessions[0].id, launched.sessions[0].id]);
  assert.deepEqual(launched.windows.map(w => w.block_id), blocks);
  assert.notEqual(...blocks);
  const [prompt, blank] = launched.windows.map(w => w.payload.layout.block.options.command.at(-1));
  assert(prompt.endsWith(`\n\n## One-time prompt note\n\n${text}`));
  assert.equal(prompt.split(text).length - 1, 1);
  assert(blank.includes('Another inland run'));
  assert(!blank.includes('One-time prompt note'));
  assert.equal(launched.terminal_inputs, undefined);
  assert.deepEqual(cli('show', first).notes, []);
}

async function exerciseSession(page, id) {
  const panel = page.locator('aside .sessions');
  const dialog = page.getByRole('dialog');
  const button = (root, name) => root.getByRole('button', { name, exact: true });
  const row = page.locator(`.row[data-id="${id}"]`);
  const actions = '**/api/v1/session-actions';
  await chooseRepository(page, '');
  await row.click();
  await button(panel, 'Preview launch').click();
  const profile = dialog.getByLabel('Launcher profile');
  await profile.waitFor();
  assert.equal(await profile.inputValue(), '');
  assert(await button(dialog, 'Check destination').isDisabled());
  await profile.selectOption('tmux');
  await button(dialog, 'Check destination').click();
  const launch = button(dialog, 'Launch session');
  await launch.waitFor();
  assert(await launch.isDisabled());
  await dialog.getByText('Workspace', { exact: true }).waitFor();
  await dialog.getByText('Landing', { exact: true }).waitFor();
  await dialog.getByText(tracker + '/config.toml', { exact: true }).waitFor();
  assert.equal(cli('show', id).state, 'open');
  await page.screenshot({ path: target + '/console-preview.png' });
  await dialog.getByLabel('I trust these settings and this destination.').check();
  const [started] = await Promise.all([page.waitForResponse(actions), launch.click()]);
  assert(started.ok(), `launch HTTP ${started.status()}`);
  const { run_id } = await started.json();
  assert.equal(run_id, cli('show', id).claim.run_id);
  assert.equal(readFileSync(root + '/starts', 'utf8'), 'started\n');
  const hash = `#issue=${id}&run=${run_id}`;
  await panel.getByRole('link', { name: run_id }).waitFor();
  assert.equal(new URL(page.url()).hash, hash);
  await panel.getByText('Present', { exact: true }).waitFor();
  await panel.getByText('Unverified', { exact: true }).waitFor();
  await panel.getByText('claimed', { exact: true }).waitFor();
  await page.locator(`.row[href="${hash}"]`).waitFor();
  await panel.getByRole('link', { name: 'All attempts' }).click();
  await panel.getByRole('link', { name: new RegExp(run_id) }).click();
  assert.equal(new URL(page.url()).hash, hash);

  // Losing a delivery receipt must not repeat the external paste.
  await button(panel, 'Send message').click();
  const text = 'Check junction K & report <status>.';
  await dialog.getByLabel('Message', { exact: true }).fill(text);
  if (tailnet) {
    // The fixture hostname and certificate are pinned only inside Chrome.
    await button(dialog, 'Send message').click();
  } else {
    let original;
    await page.route(actions, async route => {
      original = route.request();
      const response = await route.fetch({ maxRedirects: 0 });
      assert(response.ok(), `send HTTP ${response.status()}`);
      await route.abort();
    }, { times: 1 });
    await button(dialog, 'Send message').click();
    const [retry] = await Promise.all([page.waitForResponse(actions), button(dialog, 'Retry same request').click()]);
    assert(retry.ok());
    assert.equal(retry.request().headers()['idempotency-key'], original.headers()['idempotency-key']);
    assert.equal(retry.request().postData(), original.postData());
  }
  await panel.getByText(/Message delivered to launcher. Not an acknowledgement/).waitFor();
  assert.equal(readFileSync(root + '/messages', 'utf8'),
    `[trk-delivery source=trk-send actor="human:${email}"]\n${text}\n[/trk-delivery]\n`);
  await panel.getByText(`trk attach ${id} --run ${run_id}`, { exact: true }).waitFor();
  assert.equal(await button(panel, 'Terminal').count(), 0);
  assert.equal(await button(panel, 'Focus terminal').count(), 0);
  await page.screenshot({ path: target + '/console-session.png' });
  // The isolated launcher recorded but did not execute the managed command.
  const claim = cli('show', id).claim;
  execFileSync(binary, ['--json', 'wait', id, '--reason', 'Choose a route'], {
    ...options, env: { ...env, TRK_ACTOR: claim.actor, TRK_RUN_ID: run_id },
  });
  await button(panel, 'Replace wait').click();
  await dialog.getByText(/with a new wait identity. Earlier evidence remains historical/).waitFor();
  await dialog.getByLabel('Pending work').fill('Review after cooldown');
  await dialog.getByRole('combobox', { name: 'Condition' }).selectOption({ label: 'std.gates.timer' });
  await dialog.locator('input[name="param:after"]').fill('20m');
  const [waiting] = await Promise.all([page.waitForResponse(actions), button(dialog, 'Replace wait').click()]);
  assert(waiting.ok(), `wait HTTP ${waiting.status()}`);
  await panel.getByText(`Wait submitted for ${id}.`).waitFor();
  const [attempts] = await Promise.all([
    page.waitForResponse(`**/issues/${id}/runs`),
    panel.getByRole('link', { name: new RegExp(run_id) }).click(),
  ]);
  const issue = page.locator('aside');
  const work = issue.getByText('Review after cooldown', { exact: true });
  await work.waitFor();
  await button(panel, 'Resume session').waitFor();
  assert.equal(await work.count(), 1, 'matching wait is summarized only once');
  await panel.getByText('Accepted wait', { exact: true }).waitFor();
  const wide = page.viewportSize();
  await page.setViewportSize({ width: 320, height: 740 });
  const toolbar = panel.locator('.issue-actions');
  assert.equal(await toolbar.getByRole('button').count(), 3);
  const top = await toolbar.getByRole('button').evaluateAll(buttons => buttons.map(button => button.getBoundingClientRect().top));
  assert(Math.max(...top) - Math.min(...top) > 30, 'session toolbar wraps on a narrow phone');
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.screenshot({ path: target + '/console-session-actions-small.png' });
  await page.setViewportSize(wide);
  if (!tailnet) await exerciseWaitRecords(page, id, run_id, await attempts.json());
  const accepted = cli('show', id).waiting;
  await button(panel, 'Resume session').click();
  await dialog.getByLabel('Decision or instructions').fill('Discard this decision');
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });
  assert.equal(cli('show', id).waiting.wait_id, accepted.wait_id);
  await button(panel, 'Resume session').click();
  await dialog.getByLabel('Decision or instructions').fill('Continue with route A');
  const [resumed] = await Promise.all([page.waitForResponse(actions), button(dialog, 'Resume session').click()]);
  assert.equal(resumed.request().postDataJSON().resume.wait_id, accepted.wait_id);
  assert(resumed.ok(), `resume HTTP ${resumed.status()}`);
  await panel.getByText(/Generation 2/).first().waitFor();
  assert.equal(cli('show', id).claim.authority_generation, 2);
  assert.match(readFileSync(root + '/messages', 'utf8'), /source=human-resume/);
  rmSync(root + '/' + claim.terminal);
  cli('note', id, 'Check the tracked attempt again.');
  await panel.getByText('Absent', { exact: true }).waitFor();
  assert.equal(await button(panel, 'Send message').count(), 0);
  assert.equal(new URL(page.url()).hash, hash);
  execFileSync(binary, ['--json', 'wait', id, '--reason', 'Recover this attempt'], {
    ...options, env: { ...env, TRK_ACTOR: claim.actor, TRK_RUN_ID: run_id },
  });
  await panel.getByText(`trk resume ${id} --start-if-gone`, { exact: false }).waitFor();
  assert.equal(await button(panel, 'Resume session').count(), 0);
  assert.equal(cli('show', id).state, 'waiting');
}

async function exerciseWaitRecords(page, id, runId, history) {
  // Keep the real issue and attempt shapes. Give their independent API reads
  // matching, then differing record identities even when the display text agrees.
  const run = history.runs.find(item => item.id === runId);
  const wait = run.waiting;
  const evidence = {
    kind: 'observation', observation: { outcome: 'pending', summary: 'Evidence from a check', facts: {} },
  };
  const result = {
    accepted: { gate: wait.gate, display: { fields: [] } }, result_id: 'check-on-issue',
    finished_at: '2026-01-02T03:04:05Z', evidence,
  };
  const issuePath = `**/api/v1/issues/${id}`;
  const runsPath = `${issuePath}/runs`;
  const issueResponse = async route => {
    const response = await route.fetch();
    const detail = await response.json();
    await route.fulfill({ response, json: { ...detail, waiting: { ...detail.waiting, result } } });
  };
  const aside = page.locator('aside');
  const panel = aside.locator('.sessions');
  const summary = aside.getByText('Evidence from a check', { exact: false }).filter({ visible: true });
  let runWait = { ...wait, result };
  const runsResponse = route => route.fulfill({ json: {
    ...history, runs: history.runs.map(item => item.id === runId ? { ...item, waiting: runWait } : item),
  } });
  await page.route(issuePath, issueResponse);
  await page.route(runsPath, runsResponse);
  try {
    await page.reload();
    await summary.first().waitFor();
    await panel.getByText('Accepted wait', { exact: true }).waitFor();
    assert.equal(await summary.count(), 1, 'same result ID appears once');
    assert.equal(await panel.getByText('Stored gate evidence', { exact: true }).count(), 0);
    runWait = { ...runWait, result: { ...result, result_id: 'older-check' } };
    const refresh = panel.getByRole('button', { name: 'Refresh session' });
    await refresh.click();
    await panel.getByText('Stored gate evidence', { exact: true }).waitFor();
    assert.equal(await summary.count(), 2, 'different checks with equal text remain visible');
    runWait = { ...runWait, wait_id: 'older-wait', phase: 'interrupted' };
    await refresh.click();
    await panel.getByText(/interrupted/).waitFor();
    assert.equal(await aside.getByText('Review after cooldown', { exact: true }).count(), 2,
      'different waits with equal pending work remain visible');
    assert.equal(await panel.getByRole('button', { name: 'Resume session' }).count(), 0);
  } finally {
    await page.unroute(runsPath, runsResponse);
    await page.unroute(issuePath, issueResponse);
  }
  await page.reload();
}
