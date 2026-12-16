import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { get } from 'node:http';
import { createInterface } from 'node:readline';
import { setTimeout as sleep } from 'node:timers/promises';
import { chromium } from 'playwright-core';

const [rex, shots] = process.argv.slice(2);
const dir = process.cwd();
const endpoint = `unix://${dir}/s`;
const secret = randomBytes(32).toString('hex');
const errors = [];
let browser, bridge, origin;

async function waitFile(file) {
  for (let i = 0; i < 100; i++) {
    if (existsSync(file)) return;
    await sleep(50);
  }
  throw Error(`no fixture ${file}`);
}
function cli(...args) {
  return JSON.parse(execFileSync(rex, ['--autostart=false', '-S', endpoint, ...args], {encoding:'utf8'}));
}
async function stop(child) {
  if (child?.kill('SIGTERM')) await once(child, 'exit');
}
async function client() {
  const page = await browser.newPage({viewport: {width: 1050, height: 800}});
  page.setDefaultTimeout(5000);
  page.on('pageerror', error => { errors.push(error); console.error(error.message, error.stack); });
  const frames = [];
  page.on('websocket', socket => {
    frames.length = 0;
    socket.on('framereceived', ({payload}) => {
      if (Buffer.isBuffer(payload)) frames.push(payload);
    });
  });
  await page.goto(origin);
  const grid = page.locator('pre');
  const click = id => page.locator(`#${id}`).click();
  const wait = (selector, text) => page.locator(selector).filter({hasText: text}).waitFor();
  const visible = text => wait('pre', text);
  const screen = async () => (await grid.textContent()).split('\n').map(s => s.trimEnd()).filter(Boolean);
  const shot = async label => {
    await page.screenshot({path:`${shots}/${label}.png`});
    console.log(label, await page.locator('p').innerText(), (await screen()).join(' | '));
  };
  const attach = async (key = secret) => {
    await page.getByLabel('Trial secret').fill(key);
    await click('attach');
    if (key !== secret) {
      await wait('#state', 'Disconnected');
      assert.equal(frames.length, 0);
      return;
    }
    await wait('#state', 'Snapshot');
    assert.equal(frames[0].toString('ascii', 0, 8), 'GHOSTSNP');
    console.log('snapshot v', frames[0].readUInt16LE(8), frames[0].length);
  };
  const detach = async () => { await click('detach'); await wait('#state', 'Disconnected'); };
  return {page, frames, click, wait, visible, screen, shot, attach, detach};
}

async function trial() {
  // A well-formed upgrade from a different origin must not reach authentication.
  const req = get(`${origin}/terminal`, {headers: {
    Connection: 'Upgrade', Upgrade: 'websocket', Origin: 'https://example.invalid',
    'Sec-WebSocket-Version': '13', 'Sec-WebSocket-Key': randomBytes(16).toString('base64'),
  }});
  const [response] = await once(req, 'response');
  assert.equal(response.statusCode, 403);
  response.resume();
  const a = await client();
  await a.attach('wrong');
  console.log('rejected foreign origin and wrong secret');
  const start = readFileSync('sent').length;
  await a.attach();
  await a.visible('BEFORE');
  const pid = (await a.screen()).find(line => line.startsWith('BEFORE'));
  const cursor = async () => a.page.locator('#cursor').evaluate(el => {
    const range = document.createRange();
    range.selectNodeContents(el.parentNode);
    range.setEndBefore(el);
    const rows = range.toString().split('\n');
    return [rows.at(-1).length, rows.length - 1];
  });
  assert.match(pid, /^BEFORE pid=\d+$/);
  assert.equal((await cursor())[0], 8);
  assert.equal(await a.page.getByText('BEFORE', {exact:true}).evaluate(el => getComputedStyle(el).color), 'rgb(255, 112, 64)');
  assert.equal(await a.page.getByText('ready', {exact:true}).evaluate(el => getComputedStyle(el).backgroundColor), 'rgb(16, 100, 130)');
  await a.shot('before');
  await a.page.locator('pre').hover();
  await a.page.mouse.wheel(0, -500);
  await a.visible('history 00');
  const top = await a.screen();
  await a.shot('scroll');
  await a.page.mouse.wheel(0, 500);
  await a.visible('BEFORE');
  const bottom = await a.screen();
  const history = [...top, ...bottom].filter(line => line.startsWith('history'));
  assert.deepEqual(history, Array.from({length:46}, (_, i) => `history ${String(i).padStart(2,'0')}`));

  await a.click('take');
  await a.wait('#owner', 'owner: ok');
  await a.wait('#size', '96×32');
  const b = await client();
  await b.attach();
  await b.wait('#size', '96×32');
  await b.click('request');
  await b.wait('#owner', 'observer:');
  await b.shot('observer');
  let expected = Buffer.alloc(0);
  async function input(key, text, size = '96x32') {
    if (key === 'paste') {
      // Synthetic browser paste: never read or overwrite the workstation clipboard.
      await a.page.locator('pre').evaluate(el => {
        const data = new DataTransfer();
        data.setData('text/plain', 'pΩ9');
        el.dispatchEvent(new ClipboardEvent('paste', {clipboardData: data, bubbles: true, cancelable: true}));
      });
    } else await a.page.keyboard.press(key);
    expected = Buffer.concat([expected, Buffer.from(text)]);
    if (key === 'f') return a.visible('FULL SCREEN');
    await a.visible(`${size} RX ${expected.length} ${expected.toString('hex')}`);
    assert.deepEqual(readFileSync('received'), expected);
  }
  await input('a','a');
  await b.visible('96x32 RX 1 61');
  await b.click('small');
  await b.wait('#owner', 'owner: ok');
  await a.wait('#size','80×24');
  await input('ArrowUp','\x1b[A','80x24');
  await b.visible('80x24 RX 4');
  await b.shot('transfer');
  await a.click('take');
  await b.wait('#size','96×32');
  await b.detach();
  await input('Tab','\t');
  await input('Backspace','\x7f');
  await input('Enter','\r');
  await input('Escape','\x1b');
  await input('Control+c','\x03');
  await input('paste','\x1b[200~pΩ9\x1b[201~');
  await a.shot('keys');
  await input('f','f');
  assert.deepEqual(await cursor(), [24,8]);
  assert.deepEqual(await a.screen(), ['FULL SCREEN','        redraw','                cursor:']);
  await a.shot('alternate');
  await input('g','g');
  const before = await a.screen();
  assert(before.includes(pid));
  await a.detach();
  const output = Buffer.concat(a.frames.slice(1));
  assert.deepEqual(output, readFileSync('sent').subarray(start));
  console.log('live bytes matched fixture:', output.length);

  writeFileSync('away','');
  await waitFile('written');
  const resume = readFileSync('sent').length;
  await a.attach();
  await a.visible('AWAY 4');
  const away = Array.from({length:5}, (_, i) => `AWAY ${i} ${pid.slice(7)}`);
  const restored = await a.screen();
  assert.deepEqual(restored, [...before, ...away].slice(-32));
  await input('z','z');
  await a.shot('reconnected');
  await a.detach();
  assert.deepEqual(Buffer.concat(a.frames.slice(1)), readFileSync('sent').subarray(resume));
  assert.deepEqual(readFileSync('received'), expected);
  assert.deepEqual(errors, []);
  console.log('matched input bytes:', expected.length, expected.toString('hex'));
}

writeFileSync('init.lua','');
console.log(cli('version','--json'));
const server = spawn(rex, ['--autostart=false', 'server','run','--listen',endpoint,
  '--config',`${dir}/init.lua`,'--state-dir',`${dir}/state`,'--restore=false','--no-fs',
  '--max-sessions','1','--max-blocks','1','--log-level','error'], {stdio:'inherit'});
try {
  await waitFile('s');
  const created = cli('new','trial','--shell=none','--json','-c',dir,'--','/usr/bin/python3','-I',`${dir}/fixture.py`);
  await waitFile('ready');
  bridge = spawn('./build/debug/bridge', [], {stdio:['pipe','pipe','inherit']});
  bridge.stdin.end(JSON.stringify({secret,session:created.session_id,block:created.initial_windows[0].block_ids[0]}));
  const lines = createInterface({input:bridge.stdout});
  [origin] = await once(lines, 'line');
  lines.on('line', line => console.log(line));
  browser = await chromium.launch({channel:'chrome'});
  console.log('Chrome', browser.version());
  await trial();
} catch (error) {
  for (const context of browser?.contexts() ?? []) {
    for (const page of context.pages()) {
      console.error(await page.locator('body').innerText({timeout:1000}));
      await page.screenshot({path:`${shots}/failure.png`});
    }
  }
  throw error;
} finally {
  await browser?.close();
  await stop(bridge);
  await stop(server);
}
