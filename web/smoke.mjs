// npm run smoke -- /absolute/path/to/unpacked/trk
import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createHash, X509Certificate } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { request } from 'node:http';
import { createServer } from 'node:https';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { chromium, webkit } from 'playwright-core';

const binary = resolve(process.argv[2]);
const engine = process.argv.includes('--webkit') ? webkit : chromium;
const tailnet = process.argv.includes('--tailscale');
const flags = tailnet ? ['--tailscale'] : [];
const target = resolve('../target');
mkdirSync(target, { recursive: true });
const root = mkdtempSync(target + '/console-');
const tracker = root + '/tracker';
const env = {
  HOME: root, TRK_HOME: tracker, TRK_ACTOR: 'agent:browser:smoke', TMPDIR: root,
  PATH: root + '/tools', GIT_CEILING_DIRECTORIES: root, GIT_CONFIG_NOSYSTEM: '1',
};
const options = { env, cwd: root, encoding: 'utf8', timeout: 8000 };
const cli = (...args) => JSON.parse(execFileSync(binary, ['--json', ...args], options)).data;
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
let server, browser, proxy;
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
try {
  mkdirSync(env.PATH);
  assert(cli('install').db_created);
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
  symlinkSync(execFileSync('which', ['git'], { encoding: 'utf8' }).trim(), env.PATH + '/git');
  for (const repo of ['harbor', 'inland']) {
    execFileSync('git', ['init', '-q', '-b', 'main', repo], options);
    execFileSync('git', ['-C', repo, '-c', 'user.name=Test', '-c', 'user.email=test@example.org', 'commit', '--allow-empty', '-qm', 'Initial'], options);
  }
  const scoped = (title, repo, ...args) => cli('create', title, '--repo', repo, ...args,
    '--field', 'scope=Publish times', '--field', 'acceptance_criteria=Verified route');
  const blocked = scoped('Publish crossing', 'harbor', '--epic', 'routing', '--blocked-by', first);
  close(scoped('Historic crossing', 'harbor', '--epic', 'retired').id);
  const inland = scoped('Check inland roads', 'inland', '-p', 'P3');
  const before = cli('dashboard');
  const db = readFileSync(tracker + '/trk.db');
  const config = readFileSync(tracker + '/config.toml');
  if (tailnet) {
    assert(engine === chromium, 'The isolated TLS fixture requires Chrome');
    env.SERVE_FIXTURE = root;
    writeFileSync(env.PATH + '/tailscale',
      readFileSync('../crates/trk-cli/tests/repositories/server/tailscale.sh'), { mode: 0o700 });
  }
  server = spawn(binary, ['dashboard', '--no-open', ...flags], { env, cwd: root });
  const line = stream => once(createInterface({ input: stream }), 'line', { signal: AbortSignal.timeout(8000) }).then(([value]) => value);
  const [url, pairing] = await Promise.all([line(server.stdout), line(server.stderr)]);
  if (tailnet) {
    assert.equal(url, 'https://phone.fixture.ts.net:8444/');
    await privateProxy();
  } else assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/$/);
  assert(!pairing.includes('One-use pairing code'));
  // Redirected output must not receive credentials. Bootstrap on the private
  // socket, using a short relative path even for deep macOS worktrees.
  const { code: secret } = JSON.parse(execFileSync('/usr/bin/curl', [
    '-q', '-fsS', '--noproxy', '*', '--unix-socket', tailnet ? 'tailscale/api.sock' : 'server/api.sock',
    '-X', 'POST', 'http://localhost/api/v1/bootstrap',
  ], { ...options, cwd: tracker }));
  // A real PTY exercises interactive reuse without a desktop opener.
  const args = process.platform === 'darwin' ? ['-q', '/dev/null', binary, 'dashboard', ...flags]
    : ['-qec', '"$BINARY" dashboard ' + flags.join(' '), '/dev/null'];
  const tty = spawnSync('/usr/bin/script', args, {
    ...options, env: { ...env, BINARY: binary }, stdio: ['ignore', 'pipe', 'pipe'],
  });
  assert.equal(tty.status, 0, tty.stderr);
  assert(tty.stdout.includes(url) && tty.stdout.includes('Could not open browser'));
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
  page.on('pageerror', error => errors.push(error.message));
  page.on('request', request => requests.push(request.url()));
  page.on('dialog', dialog => { errors.push(dialog.message()); void dialog.dismiss(); });
  const pair = async value => {
    await page.getByLabel('Pairing code').fill(value);
    const [response] = await Promise.all([
      page.waitForResponse(response => response.url() === url + 'api/v1/session'),
      page.getByRole('button', { name: 'Open dashboard' }).click(),
    ]);
    assert.equal(response.status(), 200, `${engine.name()} pairing POST failed`);
    await page.getByText('Live', { exact: true }).waitFor();
  };
  const document = await page.goto(url);
  assert.equal(await document.headerValue('referrer-policy'), 'no-referrer');
  if (tailnet) {
    await page.getByText('Tailnet · read only').waitFor();
    await page.getByText('trk dashboard --tailscale --no-open', { exact: true }).waitFor();
  }
  await pair(secret);
  assert.deepEqual(await page.locator('section h2').allTextContents(),
    ['Needs you 0', 'In flight 1', 'Waiting 0', 'Ready 2', 'Blocked 1']);
  await page.locator('.health').getByText('stopped', { exact: true }).waitFor();
  assert.deepEqual(readFileSync(tracker + '/trk.db'), db);
  assert.deepEqual(readFileSync(tracker + '/config.toml'), config);
  assert.equal(cli('dashboard').etag, before.etag);
  await page.keyboard.press('j');
  await page.keyboard.press('j');
  await page.keyboard.press('Enter');
  const aside = page.locator('aside');
  await aside.getByText(unsafe, { exact: true }).waitFor();
  assert.equal(await aside.locator('img').count(), 0);
  assert.equal(await aside.getByRole('link', { name: /Map/ }).getAttribute('href'), 'https://example.org/map');
  await aside.locator('summary').first().click();
  await aside.locator('pre:visible').first().waitFor();
  const deep = page.url();
  assert((await aside.locator('.eyebrow').innerText()).startsWith('#' + first + ' '));
  assert.equal(deep, url + '#issue=' + first);
  await page.keyboard.press('Escape');
  const repoFilter = page.getByLabel('Repository');
  const epicFilter = page.getByLabel('Epic');
  const allRows = page.locator('.row');
  const issueRow = id => page.locator(`.row[data-id="${id}"]`);
  const assertEpics = (names, value) => page.waitForFunction(({ names, value }) => {
    const select = document.querySelector('select[aria-label="Epic"]');
    return select.value === value &&
      JSON.stringify(Array.from(select.options, option => option.value)) ===
      JSON.stringify(['', 'none', ...names.map(name => ':' + name)]);
  }, { names, value });
  const allEpics = ['independent', 'retired', 'routing'];
  await assertEpics(allEpics, '');
  await epicFilter.selectOption(':routing');
  await repoFilter.selectOption(blocked.repository.id);
  await assertEpics(['retired', 'routing'], ':routing');
  await issueRow(blocked.id).waitFor();
  assert.equal(await allRows.count(), 1);
  const search = page.getByLabel('Find issue');
  await search.fill('no visible rows');
  await issueRow(blocked.id).waitFor({ state: 'hidden' });
  await assertEpics(['retired', 'routing'], ':routing');
  await search.clear();
  await repoFilter.selectOption('none');
  await assertEpics(['independent', 'routing'], ':routing');
  await issueRow(first).waitFor();
  assert.equal(await allRows.count(), 1);
  await repoFilter.selectOption(inland.repository.id);
  await assertEpics([], '');
  await issueRow(inland.id).waitFor();
  assert(!new URLSearchParams(new URL(page.url()).hash.slice(1)).has('epic'));
  await repoFilter.selectOption('');
  await assertEpics(allEpics, '');
  await repoFilter.selectOption(blocked.repository.id);
  await assertEpics(['retired', 'routing'], '');
  await page.locator('.blocked .row').click();
  await aside.getByRole('link', { name: /Select a route/ }).click();
  await aside.getByText(unsafe, { exact: true }).waitFor();
  assert(page.url().includes('repo=' + blocked.repository.id));
  await page.goto('about:blank');
  await page.goto(deep);
  await pair(second);
  await aside.getByText(unsafe, { exact: true }).waitFor();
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
  await page.screenshot({ path: target + '/console-wide.png' });
  await page.setViewportSize({ width: 340, height: 680 });
  const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
  assert(await fits());
  await page.screenshot({ path: target + '/console-small.png' });
  await page.getByRole('link', { name: /Back to work/ }).click();
  await issueRow(first).waitFor();
  assert(await fits());
  assert.deepEqual(errors, []);
  assert(requests.every(r => r === 'about:blank' || (r.startsWith(url) && !r.includes(secret) && !r.includes(second))));
  const after = cli('dashboard');
  assert.deepEqual(after.workers, before.workers);
  assert.deepEqual(after.queue, before.queue);
  assert.deepEqual(after.condition_runs, []);
  console.log(`PASS ${engine.name()} ${browser.version()} ${tailnet ? 'isolated HTTPS' : 'local'}: install, PTY fallback, pairing, CLI sync, reconnect, keyboard, filters, deep link, escaping, narrow layout, unchanged storage and automation`);
} finally {
  await browser?.close();
  proxy?.close();
  if (server && server.exitCode === null && server.signalCode === null) {
    const stopped = once(server, 'exit');
    server.kill('SIGTERM');
    await stopped;
  }
  rmSync(root, { recursive: true, force: true });
}
