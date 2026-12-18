// Run via cargo test -p trk-cli --test repositories isolated_terminal_browser -- --ignored --nocapture
// Uses isolated Playwright browsers, not the desktop browser.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { connect } from 'node:net';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium, webkit } from 'playwright-core';

const input = createInterface({ input: process.stdin });
const fixture = JSON.parse((await once(input, 'line'))[0]);
const { origin, run } = fixture;
const url = `${origin}/#issue=00001&run=${run}`;
const errors = [];
const shot = (page, name) => page.screenshot({ path: fileURLToPath(new URL(`../target/terminal-${name}.png`, import.meta.url)) });
const button = (page, name) => page.getByRole('button', { name, exact: true });
async function until(test, label) {
  for (let i = 0; i < 120; i++) {
    if (await test()) return;
    await delay(30);
  }
  throw Error(`Timed out: ${label}`);
}

// Tunnel only this disposable dashboard's WebSocket. Destroy the TCP connection
// mid-stream without a close frame; the dashboard and the PTY keep running.
let transport;
const endpoint = new URL(origin);
const proxy = createServer();
proxy.on('connect', (req, client, head) => {
  if (req.url !== endpoint.host) return client.destroy();
  const upstream = connect(+endpoint.port, endpoint.hostname, () => {
    client.write('HTTP/1.1 200 Connection Established\r\n\r\n');
    upstream.write(head);
    client.pipe(upstream).pipe(client);
  });
  transport = client;
  client.on('error', () => client.destroy());
  upstream.on('error', () => upstream.destroy());
  client.on('close', () => upstream.destroy());
  upstream.on('close', () => client.destroy());
});
proxy.listen(0, '127.0.0.1');
await once(proxy, 'listening');
const browser = await chromium.launch({ args: [
  `--proxy-server=http=direct://;https=127.0.0.1:${proxy.address().port}`, '--proxy-bypass-list=<-loopback>',
] });
async function client(engine, target, code, mobile = false) {
  const page = await engine.newPage({ viewport: mobile ? {width:390,height:844} : {width:1380,height:900},
    isMobile: mobile, hasTouch: mobile, permissions: engine === browser ? ['clipboard-read', 'clipboard-write'] : [] });
  page.setDefaultTimeout(5000);
  page.on('pageerror', error => { errors.push(error); console.error(error); });
  page.on('console', msg => { if (msg.type() === 'error') console.error(msg.text()); });
  const requests = [], streams = [];
  await page.context().route('**/*', route => {
    const request = new URL(route.request().url());
    assert.equal(request.origin, new URL(target).origin);
    requests.push(request.pathname);
    return route.continue();
  });
  page.on('websocket', ws => {
    assert.equal(ws.url(), origin.replace('http:', 'ws:') + '/api/v1/terminal');
    const frames = [], sent = [], notices = [];
    streams.push({ frames, sent, notices });
    ws.on('framereceived', ({ payload }) => Buffer.isBuffer(payload) ? frames.push(payload) : notices.push(JSON.parse(payload)));
    ws.on('framesent', ({ payload }) => {
      const frame = JSON.parse(payload);
      if (!frame.token) sent.push(frame);
    });
  });
  await page.goto(target);
  await page.getByLabel('Pairing code').fill(code);
  const [session] = await Promise.all([page.waitForResponse('**/api/v1/session'), button(page, 'Open dashboard').click()]);
  await page.getByText('Live', { exact:true }).waitFor();
  const grid = page.locator('.terminal-grid');
  const visible = text => grid.filter({ hasText: text }).waitFor();
  const screen = () => grid.locator(':scope > div').allTextContents();
  const open = async (action = 'Terminal') => {
    const n = streams.length;
    if (mobile) await button(page, action).tap();
    else await button(page, action).click();
    await grid.locator('.cursor').waitFor();
    assert.equal(streams.length, n + 1);
    const stream = streams.at(-1);
    assert.equal(stream.frames[0].toString('ascii', 0, 8), 'GHOSTSNP');
    await until(() => stream.notices.some(m => m.mine), 'take geometry');
    const [cols, rows] = stream.notices.findLast(m => m.mine).size;
    await page.locator('.terminal-tools').getByText(`${cols} × ${rows}`).waitFor();
    return stream;
  };
  return { page, requests, streams, grid, visible, screen, open, token:(await session.json()).token };
}

async function fullscreenTrial(client, engine) {
  const { page, grid, streams } = client;
  const output = grid.getByText('BEFORE', {exact: true});
  const restore = button(page, 'Restore');
  await output.waitFor();
  const pane = page.locator('aside');
  const detail = await pane.boundingBox();
  const embedded = await button(page, 'Fullscreen').boundingBox();
  assert(detail.x > 400 && embedded.x > detail.x, 'terminal starts in the wide detail pane');
  const stream = streams.at(-1);
  const size = () => stream.notices.findLast(n => n.mine).size.slice(0, 2);
  const initial = size();
  let wide;
  await button(page, 'Fullscreen').click();
  for (const phase of ['fullscreen', 'resized']) {
    if (phase === 'resized') {
      // Force the ancestor paint clip reported in Safari. Newer Playwright
      // WebKit builds do not necessarily exhibit it without this stress case.
      if (engine === 'webkit') await pane.evaluate(el => { el.style.clipPath = 'inset(0 round 10px)'; });
      await page.setViewportSize({width: 1160, height: 740});
    }
    await until(() => phase === 'fullscreen' ? size()[0] > 100 : size()[0] < wide[0] && size()[1] < wide[1], phase);
    if (phase === 'fullscreen') wide = size();
    // The server's resize acknowledgement can precede the worker's redraw.
    await page.locator('.terminal-tools').getByText(size().join(' × '), {exact: true}).waitFor();
    await output.waitFor();
    const text = await output.evaluate(el => el.getBoundingClientRect().toJSON());
    const screenshot = await shot(page, `${engine}-${phase}`);
    // Screenshot pixels catch clipping even when layout reports full bounds.
    const painted = await page.evaluate(async ({png, text}) => {
      const image = await createImageBitmap(new Blob([Uint8Array.from(atob(png), c => c.charCodeAt(0))]));
      const canvas = document.createElement('canvas');
      canvas.width = image.width;
      canvas.height = image.height;
      const ctx = canvas.getContext('2d');
      ctx.drawImage(image, 0, 0);
      const corner = x => [...ctx.getImageData(x, 1, 1, 1).data.slice(0, 3)];
      const glyph = ctx.getImageData(Math.floor(text.x), Math.floor(text.y), Math.ceil(text.width), Math.ceil(text.height)).data;
      return { left: corner(1), right: corner(image.width - 2),
        output: glyph.some((v, i) => i % 4 === 0 && v > 200 && glyph[i + 1] < 150 && glyph[i + 2] < 100) };
    }, {png: screenshot.toString('base64'), text});
    assert.deepEqual(painted, {left: [22, 37, 37], right: [22, 37, 37], output: true}, `${engine} ${phase} terminal paint`);
    assert(text.x >= 0 && text.x + text.width < detail.x, 'output is left of the original pane');
    await restore.click({trial: true});
    await button(page, 'Close terminal').click({trial: true});
  }
  await restore.click();
  await page.setViewportSize({width: 1380, height: 900});
  await until(() => size().every((n, i) => n === initial[i]), 'embedded resize');
  await page.locator('.terminal-tools').getByText(initial.join(' × '), {exact: true}).waitFor();
  await output.waitFor();
  assert(await output.evaluate(el => el.getBoundingClientRect().x) >= detail.x);
  assert.equal(streams.at(-1), stream, 'restore keeps the same connection');
  await grid.hover();
  await page.mouse.wheel(0, -1000);
  await client.visible('older');
  await button(page, 'Latest').click();
  await output.waitFor();
  await shot(page, `${engine}-restored`);
}

try {
  const safariEngine = await webkit.launch();
  try {
    console.error('WebKit', safariEngine.version());
    const safari = await client(safariEngine, url, fixture.webkitCode);
    await button(safari.page, 'Terminal').hover();
    const help = safari.page.getByRole('tooltip').filter({ hasText: 'Shell access. Typing does not restore authority.' });
    await help.waitFor();
    await safari.page.keyboard.press('Escape');
    await help.waitFor({ state: 'hidden' });
    assert.equal(safari.page.url(), url);
    assert.equal(safari.streams.length, 0);
    await safari.open();
    await fullscreenTrial(safari, 'webkit');
  } finally {
    await safariEngine.close();
  }
  console.error('Chromium', browser.version());
  const reader = await client(browser, `${fixture.reader}/#issue=00001`, fixture.readerCode);
  await reader.page.getByRole('heading', {name:'Assigned', exact:true}).waitFor();
  assert.equal(await reader.page.locator('.sessions').count(), 0);
  assert(!reader.requests.some(path => /terminal|\/runs$/.test(path)));
  await reader.page.close();
  const legacy = await client(browser, `${fixture.legacy}/#issue=00001&run=${fixture.legacyId}`, fixture.legacyCode);
  await legacy.page.getByText('trk runs 00001 --json', {exact:true}).waitFor();
  assert.equal(await button(legacy.page, 'Focus terminal').count(), 0);
  assert.equal(await button(legacy.page, 'Terminal').count(), 0);
  assert(!legacy.requests.some(path => path.includes('terminal')));
  await legacy.page.close();
  const a = await client(browser, url, fixture.code);
  const { page, visible, grid } = a;
  await button(page, 'Terminal').waitFor();
  const terminal = button(page, 'Terminal');
  const shellHelp = page.getByRole('tooltip').filter({ hasText: 'Shell access. Typing does not restore authority.' });
  const sessions = page.locator('.sessions');
  assert.equal(await sessions.getByRole('button', { name: /^(About |\?$)/ }).count(), 0);
  const delivery = sessions.getByRole('heading', { name: 'Delivery', exact: true });
  const deliveryHelp = sessions.getByRole('tooltip').filter({ hasText: 'Launcher delivery is not harness acknowledgement or completion. Sending a message does not restore authority.' });
  await delivery.hover();
  await deliveryHelp.waitFor();
  assert.equal(await delivery.getAttribute('aria-describedby'), await deliveryHelp.getAttribute('id'));
  await page.mouse.move(0, 0);
  await deliveryHelp.waitFor({ state: 'hidden' });
  await delivery.focus();
  await page.keyboard.press('Tab');
  await page.keyboard.press('Shift+Tab');
  await deliveryHelp.waitFor();
  await page.keyboard.press('Escape');
  await deliveryHelp.waitFor({ state: 'hidden' });
  assert(await delivery.evaluate(el => el === document.activeElement));
  await shot(page, 'session-actions');
  await terminal.hover();
  await shellHelp.waitFor();
  assert.equal(await terminal.getAttribute('aria-describedby'), await shellHelp.getAttribute('id'));
  await page.mouse.move(0, 0);
  await shellHelp.waitFor({ state: 'hidden' });
  await terminal.focus();
  await page.keyboard.press('Tab');
  await page.keyboard.press('Shift+Tab');
  await shellHelp.waitFor();
  await page.keyboard.press('Escape');
  await shellHelp.waitFor({ state: 'hidden' });
  assert(await terminal.evaluate(el => el === document.activeElement));
  assert.equal(page.url(), url);
  assert.equal(a.streams.length, 0);
  assert(!a.requests.some(path => /wasm|worker\.js/.test(path)));
  assert.equal(await button(page, 'Focus terminal').count(), 0);
  const start = readFileSync('sent').length;
  const first = await a.open();
  console.error('History bytes', start, 'snapshot bytes', first.frames[0].length);
  assert(a.requests.includes('/ghostty-vt.wasm'));
  await visible('BEFORE');
  const pid = (await a.screen()).join('').match(/BEFORE (pid=\d+)/)[1];
  assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Terminal input');
  assert.equal(await grid.getByText('BEFORE', {exact:true}).evaluate(el => getComputedStyle(el).color), 'rgb(255, 112, 64)');
  await shot(page, 'attached');
  await fullscreenTrial(a, 'chromium');
  await grid.hover();
  await page.mouse.wheel(0,-1000);
  await visible('older');
  await page.keyboard.press('Shift+Home');
  await visible('older 0000');
  await button(page, 'Latest').click();
  await visible('BEFORE');
  // Fault-inject a typed theme on the test tunnel (no Rex.app involved).
  const theme = Buffer.from(JSON.stringify({theme:{foreground:'123456',background:'#eeeeee',cursor:'112233',palette:['1=ab3456'],scheme:'light'}}));
  assert(theme.length < 126);
  transport.write(Buffer.concat([Buffer.from([0x81, theme.length]),theme]));
  await until(() => grid.evaluate(el => getComputedStyle(el).color === 'rgb(18, 52, 86)'), 'theme');
  await grid.click();
  await button(page, 'Fullscreen').click();
  await until(() => first.notices.at(-1).size?.[0] > 100, 'fullscreen resize');
  assert(!existsSync('received'));
  let expected = Buffer.alloc(0);
  async function received(text) {
    expected = Buffer.concat([expected, Buffer.from(text)]);
    await until(() => existsSync('received') && readFileSync('received').length >= expected.length, 'input '+JSON.stringify(text));
    assert.deepEqual(readFileSync('received'), expected);
  }
  async function key(name, bytes) {
    await page.keyboard.press(name);
    await received(bytes);
  }
  await key('a','a');
  await visible('LIVE 4');
  await key('s','s');
  await visible('界é <b>literal</b>');
  assert.equal(await grid.locator('b').count(), 0);
  const style = await grid.getByText('styled', {exact:true}).evaluate(el => {
    const s = getComputedStyle(el);
    return [s.fontStyle, s.fontWeight, s.textDecorationLine, s.color];
  });
  assert.deepEqual(style.slice(0,3), ['italic','700','underline']);
  assert.equal(style[3], 'rgb(171, 52, 86)');
  assert.equal(await grid.getByText('界', {exact:true}).evaluate(el => el.style.width), '2ch');
  await grid.locator('.bar-cursor').waitFor();
  for (const [name, bytes] of [['Enter','\r'],['Tab','\t'],['ArrowUp','\x1b[A'],['ArrowDown','\x1b[B'],
    ['ArrowLeft','\x1b[D'],['ArrowRight','\x1b[C'],['Backspace','\x7f'],['Escape','\x1b'],['Control+c','\x03'],
    ['Control+k','\x0b'],['j','j'],['/','/'],['Shift+A','A']]) await key(name,bytes);
  assert.equal(page.url(),url);
  const paste = 'once Ω界𐐀';
  await page.evaluate(text => navigator.clipboard.writeText(text), paste);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('Input.dispatchKeyEvent', { type:'keyDown', commands:['Paste'], key:'v', code:'KeyV', modifiers:4 });
  await received(`\x1b[200~${paste}\x1b[201~`);
  await cdp.send('Input.imeSetComposition', { text:'に', selectionStart:1, selectionEnd:1 });
  await cdp.send('Input.imeSetComposition', { text:'日本', selectionStart:2, selectionEnd:2 });
  assert.deepEqual(readFileSync('received'), expected);
  await cdp.send('Input.insertText', {text:'日本'});
  await until(() => first.sent.some(m => m.key?.text === '日本'), 'IME commit frame');
  await received('日本');
  await shot(page, 'input');
  await key('f','f');
  await visible('FULL SCREEN');
  assert(!(await grid.textContent()).includes('BEFORE'));
  await shot(page, 'alternate');
  await key('g','g');
  await visible(pid);
  await button(page, 'Restore').click();
  await until(() => first.notices.at(-1).size?.[0] < 100, 'restore');
  const b = await client(browser, url, fixture.second, true);
  await b.page.setViewportSize({width:320,height:700});
  await button(b.page, 'Terminal').waitFor();
  const toolbar = b.page.locator('aside > .issue-actions');
  const controls = await toolbar.getByRole('button').evaluateAll(buttons => buttons.map(button => button.getBoundingClientRect().y));
  assert(Math.max(...controls) - Math.min(...controls) > 30, 'issue toolbar wraps on a narrow phone');
  assert(await b.page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await shot(b.page, 'mobile-actions');
  await b.page.setViewportSize({width:390,height:844});
  const phone = await b.open();
  const size = phone.notices.findLast(m => m.mine).size;
  await until(() => first.notices.at(-1).mine === false, 'browser yielding');
  assert.deepEqual(first.notices.at(-1).size, size);
  const takes = first.sent.filter(m => m.resize).length;
  await page.setViewportSize({width:1190,height:800});
  await Promise.all([page.waitForResponse('**/runs'), button(page, 'Refresh session').click()]);
  assert.equal(a.streams.length, 1);
  assert.equal(first.sent.filter(m => m.resize).length, takes);
  await button(b.page, 'Fullscreen').tap();
  await b.page.setViewportSize({width:390,height:412});
  await until(() => phone.notices.at(-1).size?.[1] < size[1], 'phone keyboard viewport');
  assert(await b.page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await b.page.keyboard.insertText('界');
  await received('界');
  await button(b.page,'Tab').tap();
  await received('\t');
  await shot(b.page, 'mobile');
  await grid.click();
  await key('x','x');
  await until(() => first.notices.at(-1).mine && !phone.notices.at(-1).mine, 'retake on activation');
  await button(b.page, 'Close terminal').tap();
  await until(() => Buffer.concat(first.frames.slice(1)).equals(readFileSync('sent').subarray(start)), 'live output ledger');
  console.error('Live bytes', readFileSync('sent').length - start, 'input bytes', expected.length, 'mobile', size.slice(0,2));
  await page.keyboard.press('Control+Shift+Space');
  await page.keyboard.press('Enter');
  await until(() => first.sent.includes('detach'), 'explicit detach');
  assert.equal(await page.evaluate(() => document.activeElement.textContent),'Terminal');
  writeFileSync('away','');
  await until(() => existsSync('written'), 'detached output');
  const detached = await a.open();
  await visible('AWAY 4');
  for (let i=0;i<5;i++) assert.equal((await a.screen()).filter(s => s.includes(`AWAY ${i} ${pid}`)).length,1);
  assert(transport && !transport.destroyed);
  writeFileSync('burst','');
  await visible('BURST 01');
  assert(!existsSync('finished'));
  // The browser handed this key to the socket but the PTY never gets it.
  transport.pause();
  await page.keyboard.press('q');
  await until(() => detached.sent.some(m => m.key?.text === 'q'), 'uncertain key');
  transport.destroy();
  await page.getByText(/Connection lost\. Last input/).waitFor();
  await until(() => existsSync('finished'), 'output during drop');
  const fresh = await a.open('Reconnect');
  await visible('BURST 11');
  assert.deepEqual((await a.screen()).map(s => s.trim()).filter(s => s.startsWith('BURST')),
    Array.from({length:12}, (_,i) => `BURST ${String(i).padStart(2,'0')} ${pid}`));
  assert.equal(fresh.sent.filter(m => m.key || m.paste).length, 0);
  await key('z','z');
  await page.locator('a.row[data-id="00002"]').click();
  await until(() => fresh.sent.includes('detach'), 'issue change detach');
  await page.goBack();
  await a.open();
  console.log('waiting');
  await once(input, 'line');
  await button(page, 'Refresh session').click();
  await page.getByText('browser fixture', {exact:false}).first().waitFor();
  await grid.click();
  await key('w','w');
  console.log('stale');
  await once(input, 'line');
  await page.getByText(/no longer current|Terminal unavailable/).first().waitFor();
  await button(page, 'Refresh session').click();
  await page.getByText(/Generation 2/).waitFor();
  await grid.waitFor({state:'detached'});
  assert.equal(a.streams.length,4);
  await a.open();
  await page.request.delete(origin+'/api/v1/session', {headers:{Origin:origin,Authorization:`Bearer ${a.token}`}});
  await page.getByText(/Session ended/).waitFor();
  await button(b.page, 'Refresh session').click();
  await b.page.getByText(/Generation 2/).waitFor();
  await b.open();
  // Inject the wire contract's incompatible protocol close code.
  const close = Buffer.from([0x88, 2, 0, 0]);
  close.writeUInt16BE(4406, 2);
  transport.end(close);
  await b.page.getByText(/Incompatible Rex terminal protocol/).waitFor();
  assert.deepEqual(readFileSync('received'),expected);
  // A child can exit before its last write paints. Deliver both frames
  // together on the test tunnel, then close as the relay would.
  await b.open('Reconnect');
  const last = Buffer.from('\r\nfinal diagnostic'), exit = Buffer.from('{"exit":1}');
  transport.end(Buffer.concat([Buffer.from([0x82, last.length]), last,
    Buffer.from([0x81, exit.length]), exit, Buffer.from([0x88, 2, 3, 232])]));
  await b.page.getByText('Process exited (1).').waitFor();
  await b.visible('final diagnostic');
  assert(await b.page.getByLabel('Terminal input').isDisabled());
  assert.equal(await button(b.page, 'Reconnect').count(), 0);
  await button(b.page, 'Close terminal').tap();
  const query = await b.open();
  writeFileSync('query', '');
  await b.visible('DEVICE QUERY');
  console.log('unavailable');
  await b.page.getByText(/Terminal unavailable for this attempt/).waitFor();
  await button(b.page, 'Close terminal').click();
  await button(b.page, 'Refresh session').click();
  await b.page.getByText(/Browser terminal unavailable/).waitFor();
  assert.equal(await button(b.page,'Terminal').count(), 0);
  assert.equal(await button(b.page,'Focus terminal').count(), 0);
  assert(!query.sent.some(m => m.key || m.paste), 'no terminal-generated input');
  assert.deepEqual(errors, []);
  console.error('PASS', pid, 'fresh snapshots', a.streams.length, 'received', expected.length);
} catch (error) {
  for (const context of browser.contexts()) for (const page of context.pages()) {
    await shot(page, 'failure');
    console.error(await page.locator('.terminal-tools, .terminal-error').allInnerTexts());
  }
  throw error;
} finally {
  input.close();
  await browser.close();
  proxy.close();
}
