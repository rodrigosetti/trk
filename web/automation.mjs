// Driven by the repository HTTP fixture with TRK_TEST_BROWSER=1. The code is
// single-use and arrives over stdin, never the command line or a URL.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { chromium } from 'playwright-core';

const [origin, state] = process.argv.slice(2);
const browser = await chromium.launch({ channel: 'chrome' });
try {
  const page = await browser.newPage({ viewport: { width: state === 'down' ? 340 : 1200, height: 850 } });
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.goto(origin);
  await page.getByLabel('Pairing code').fill(readFileSync(0, 'utf8'));
  await page.getByRole('button', { name: 'Open dashboard' }).click();
  await page.locator('.health > summary').click();
  const panel = page.locator('.automation');
  await panel.getByText(`enabled · ${state}`, { exact: true }).first().waitFor();
  await panel.getByText('paused · disabled').waitFor();
  await panel.getByText('full', { exact: true }).waitFor();
  await panel.getByText('1/1 slots').waitFor();
  await panel.getByRole('link', { name: '#00001 · waiting' }).waitFor();
  await panel.getByRole('link', { name: '#00003 · claimed' }).waitFor();
  await panel.getByText(/Launch unconfirmed.*Do not retry blindly/).waitFor();
  if (state === 'working') {
    await panel.getByText('enabled · backoff').waitFor();
    assert.equal(await panel.getByText(/Legacy supervisor/).count(), 0);
    await panel.getByText(/Retrying at/).waitFor();
    await panel.getByText('running', { exact: true }).waitFor();
  } else {
    await panel.getByText('enabled · conflict').waitFor();
    await panel.getByText(/Legacy supervisor owns admissions.*old binary/).waitFor();
    await panel.getByText(/Enabled but down/).waitFor();
    await panel.getByText('stalled', { exact: true }).waitFor();
  }
  await panel.locator('summary').filter({ hasText: 'publish · satisfied' }).click();
  await panel.getByText('Completion receipt').waitFor();
  await panel.locator('pre').filter({ hasText: 'publication' }).waitFor();
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  assert.deepEqual(errors, []);
  await page.screenshot({ path: new URL(`../target/automation-${state}.png`, import.meta.url).pathname, fullPage: true });
} finally { await browser.close(); }
