// Driven by the repository HTTP fixture with TRK_TEST_BROWSER=1. The code is
// single-use and arrives over stdin, never the command line or a URL.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { chromium } from 'playwright-core';

const [origin, state] = process.argv.slice(2);
const browser = await chromium.launch({ channel: 'chrome' });
trial: try {
  const page = await browser.newPage({ viewport: { width: state === 'down' ? 340 : 1200, height: 850 } });
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.goto(origin);
  await page.getByLabel('Pairing code').fill(readFileSync(0, 'utf8'));
  await page.getByRole('button', { name: 'Open dashboard' }).click();
  const nav = page.getByRole('navigation', { name: 'Dashboard' });
  const tab = name => nav.getByRole('link', { name, exact: true });
  const panel = name => page.getByRole('article', { name, exact: true });
  const queue = panel('Waiting queue');
  const workers = panel('Workers');
  await tab('Issues').waitFor();
  if (state === 'drain-control') {
    await tab('Queue').click();
    const confirm = async name => {
      await queue.getByRole('button', { name, exact: true }).click();
      await page.getByRole('dialog', { name, exact: true })
        .getByRole('button', { name: `Confirm ${name.toLowerCase()}` }).click();
    };
    await confirm('Stop queue');
    await queue.getByText('disabled · draining', { exact: true }).waitFor();
    await queue.getByText('Draining active gates.', { exact: false }).waitFor();
    await queue.getByRole('link', { name: /#00001/ }).first().waitFor();
    assert.equal(await queue.getByRole('button', { name: 'Start queue' }).count(), 0);
    await confirm('Force stop queue');
    await queue.getByText('disabled · stopped', { exact: true }).waitFor();
    assert.deepEqual(errors, []);
    break trial;
  }
  if (state === 'resumption') {
    await tab('Workers').click();
    await workers.getByText('1/1 slots', { exact: true }).waitFor();
    await workers.getByText(/2 owned · 0 available for new launches/).waitFor();
    await workers.getByText(/started · no slot occupied/).waitFor();
    await workers.getByText(/started · slot occupied/).waitFor();
    const queued = workers.locator('p').filter({ hasText: 'Queued resumptions:' });
    await page.screenshot({ path: new URL('../target/workers-queued.png', import.meta.url).pathname, fullPage: true });
    await queued.getByRole('link', { name: '#00001' }).click();
    await page.getByText(/Resume queued · chat · Waiting for worker capacity. No claim restored/).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Resume' }).count(), 0);
    assert.deepEqual(errors, []);
    break trial;
  }
  if (state === 'release-backoff') {
    await tab('Workers').click();
    const deferred = workers.locator('p.warning').filter({ hasText: 'was released by its worker agent' });
    const issue = deferred.getByRole('link', { name: '#00001' });
    await issue.waitFor();
    await deferred.getByText('trk run 00001').waitFor();
    assert(Number.isFinite(Date.parse(await deferred.locator('time').getAttribute('datetime'))));
    await issue.click();
    await page.getByRole('link', { name: /Back to work/ }).waitFor();
    assert.deepEqual(errors, []);
    break trial;
  }
  if (state === 'routing') {
    await tab('Workers').click();
    await workers.getByText('Rex routes by checkout folder.', { exact: false }).waitFor();
    assert.equal(await workers.getByRole('button', { name: 'Bind destination' }).count(), 0);
    const start = workers.getByRole('button', { name: 'Start worker' });
    assert.equal(await start.innerText(), 'Start');
    await start.click();
    await page.getByRole('dialog', { name: 'Start worker' }).getByText('Rex opens each issue', { exact: false }).waitFor();
    assert.deepEqual(errors, []);
    break trial;
  }
  if (state === 'idle' || state === 'capacity' || state === 'recovery') {
    await tab('Queue').click();
    const row = id => queue.locator(`li[data-id="${id}"]`);
    if (state === 'idle') {
      await queue.getByText('disabled · stopped').waitFor();
      await queue.getByText(/No named gates waiting/).waitFor();
      for (const label of ['0 running', '0 blocked', '0 upcoming']) await queue.getByText(label, { exact: true }).waitFor();
    } else if (state === 'capacity') {
      await row('00001').getByText(/Global capacity full/).waitFor();
      await row('00005').getByText(/Earlier contender for/).getByRole('link', { name: '#00001' }).waitFor();
      await row('00007').getByText(/Due/).waitFor();
    } else {
      await row('00001').getByText(/Recovery required/).getByRole('link', { name: '#00006' }).waitFor();
      await row('00006').getByText('recovery required', { exact: true }).first().waitFor();
    }
    assert.deepEqual(errors, []);
    break trial;
  }
  const count = state === 'down' ? '0' : '1';
  await tab('Queue').getByText(state, { exact: true }).waitFor();
  await tab('Workers').getByText(count, { exact: true }).waitFor();
  assert.equal(await tab('Issues').innerText(), 'Issues');
  for (const [name, description] of [['Queue', `Queue status: ${state}`], ['Workers', `Running workers: ${count}`]]) {
    const id = await tab(name).getAttribute('aria-describedby');
    assert.equal(await page.locator(`[id="${id}"]`).textContent(), description);
  }
  assert(await nav.evaluate(element => element.getBoundingClientRect().top === document.querySelector('header').getBoundingClientRect().bottom));
  const tabPositions = await nav.getByRole('link').evaluateAll(links => links.map(link => link.getBoundingClientRect().top));
  assert(tabPositions.every(top => top === tabPositions[0]), 'tabs should fit on one row');
  assert.equal(await tab('Issues').getAttribute('aria-current'), 'page');
  assert.equal(await page.getByRole('button', { name: 'Refresh automation' }).count(), 0);
  await tab('Issues').focus();
  await page.keyboard.press('Tab');
  assert.equal(await page.locator(':focus').getAttribute('id'), 'tab-queue');
  await page.keyboard.press('Enter');
  await queue.getByText(`enabled · ${state}`, { exact: true }).first().waitFor();
  await queue.getByRole('heading', { name: 'Waiting queue', level: 1 }).waitFor();
  assert.equal(await page.locator('main').getByRole('heading', { level: 1 }).count(), 1);
  assert.equal(await queue.getByRole('button', { name: 'Stop queue' }).innerText(), 'Stop');
  assert.equal(await workers.count(), 0);
  assert.equal(await tab('Queue').getAttribute('aria-current'), 'page');
  if (state === 'down') {
    await queue.getByText(/Enabled but down/).waitFor();
    await queue.getByText('stalled', { exact: true }).waitFor();
    const start = queue.getByRole('button', { name: 'Start queue' });
    assert.equal(await start.innerText(), 'Start');
    await start.click();
    const review = page.getByRole('dialog', { name: 'Start queue' });
    await review.getByText(/every local server start.*merge work/).waitFor();
    await review.getByRole('button', { name: 'Cancel' }).click();
  } else {
    await queue.getByText('running', { exact: true }).waitFor();
  }
  await queue.locator('summary').filter({ hasText: 'publish · satisfied' }).click();
  await queue.getByText('Completion receipt').waitFor();
  await queue.locator('pre').filter({ hasText: 'publication' }).waitFor();
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.screenshot({ path: new URL(`../target/queue-${state}.png`, import.meta.url).pathname, fullPage: true });
  await page.route('**/api/v1/automation', route => route.fulfill({ status: 503 }));
  const refresh = page.getByRole('button', { name: 'Refresh automation' });
  assert.equal(await refresh.innerText(), 'Refresh');
  await refresh.click();
  await queue.getByRole('alert').waitFor();
  await queue.getByText('publish', { exact: true }).waitFor();
  await page.unroute('**/api/v1/automation');
  await refresh.click();
  await queue.getByRole('alert').waitFor({ state: 'hidden' });
  await page.keyboard.press('w');
  await workers.getByText('paused · disabled').waitFor();
  assert.equal(await queue.count(), 0);
  assert.equal(await tab('Workers').getAttribute('aria-current'), 'page');
  const worker = workers.locator('.module').filter({ has: page.getByRole('link', { name: '#00001 · waiting' }) });
  await worker.getByText('no_match', { exact: true }).waitFor();
  await worker.getByText('0/1 slots', { exact: true }).waitFor();
  await worker.getByText(/1 owned · 1 available for new launches/).waitFor();
  await worker.getByText(/no slot occupied/).waitFor();
  const launching = workers.locator('.module').filter({ has: page.getByRole('link', { name: '#00003 · claimed' }) });
  await launching.getByText('1/2 slots', { exact: true }).waitFor();
  await launching.getByText(/launching · slot occupied/).waitFor();
  await workers.getByText(/Launch unconfirmed.*Do not retry blindly/).waitFor();
  if (state === 'working') {
    await workers.getByText('enabled · backoff').waitFor();
    assert.equal(await workers.getByText(/Legacy supervisor/).count(), 0);
    await workers.getByText(/Retrying at/).waitFor();
    assert.equal(await workers.getByRole('button', { name: 'Pause worker' }).first().innerText(), 'Pause');
    for (const [label, text] of [
      ['0/1 slots', 'Waiting sessions stay owned without occupying slots. Eligible resumptions take priority over new launches.'],
      [/^Selection preview:/, 'Selection previews do not reserve work.'],
    ]) {
      const help = worker.getByText(text, { exact: true });
      assert(!await help.isVisible(), 'worker help should not appear inline');
      await worker.getByText(label, { exact: true }).focus();
      await page.keyboard.press('Tab');
      await page.keyboard.press('Shift+Tab');
      await help.waitFor();
      await page.keyboard.press('Escape');
      await help.waitFor({ state: 'hidden' });
    }
  } else {
    await workers.getByText('enabled · conflict').waitFor();
    await workers.getByText(/Legacy supervisor owns admissions.*old binary/).waitFor();
  }
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.screenshot({ path: new URL(`../target/workers-${state}.png`, import.meta.url).pathname, fullPage: true });
  await workers.getByRole('link', { name: '#00001 · waiting' }).click();
  await page.getByRole('link', { name: /Back to work/ }).waitFor();
  assert.equal(await tab('Issues').getAttribute('aria-current'), 'page');
  await page.goBack();
  await workers.waitFor();
  await page.reload();
  await workers.waitFor();
  assert.equal(await tab('Workers').getAttribute('aria-current'), 'page');
  await tab('Queue').getByText(state, { exact: true }).waitFor();
  await tab('Workers').getByText(count, { exact: true }).waitFor();
  assert.deepEqual(errors, []);
} finally { await browser.close(); }
