// Invoked only by branch_gates::dashboard_parallel_queue. The dashboard is
// paired as a reader; the test releases independent Git verification barriers.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { existsSync, writeFileSync } from 'node:fs';
import { chromium } from 'playwright-core';

const [origin, first, second, independent, contender, provider, timer] = process.argv.slice(2);
const { code } = JSON.parse(execFileSync('curl', [
  '-q', '-fsS', '--noproxy', '*', '--unix-socket', '.trk/server/api.sock',
  '-X', 'POST', 'http://localhost/api/v1/bootstrap',
]));
const browser = await chromium.launch({ channel: 'chrome' });
const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
page.setDefaultTimeout(6000);
const errors = [];
page.on('pageerror', e => errors.push(e.message));
page.on('request', r => { if (r.url().includes('/api/v1/automation')) errors.push('privileged request'); });
const queue = page.getByRole('article', { name: 'Waiting queue' });
const row = id => queue.locator(`li[data-id="${id}"]`);
const phase = (id, text) => row(id).getByText(text, { exact: true }).waitFor();
const capacity = (name, value) => queue.locator('.queue-usage').filter({ hasText: name }).getByText(value).waitFor();
const holder = (parent, key, id) => parent.locator('.gate-blocker').filter({ hasText: key }).getByRole('link', { name: '#' + id });
const screenshot = async size => {
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.screenshot({ path: new URL(`../target/queue-${size}.png`, import.meta.url).pathname, fullPage: true });
};
try {
  await page.goto(origin);
  await page.getByLabel('Pairing code').fill(code);
  await page.getByRole('button', { name: 'Open dashboard' }).click();
  await page.locator('#work-search').fill('departures');
  await page.locator('#tab-queue').click();
  await queue.getByText('disabled · working').waitFor();
  await queue.getByRole('heading', { name: 'Waiting queue', level: 1 }).waitFor();
  assert.equal(await page.locator('main').getByRole('heading', { level: 1 }).count(), 1);
  for (const id of [first, independent, provider]) await phase(id, 'running');
  await row(provider).getByText('std.gates.pr-merged', { exact: true }).waitFor();
  await row(independent).getByText('routing', { exact: true }).waitFor();
  await row(timer).locator('.gate-progress').getByText(/Deadline/).waitFor();
  await capacity('Global', '3/5');
  const gate = row(provider).locator('.meta-gate');
  await gate.evaluate(el => {
    window.getSelection().selectAllChildren(el);
  });
  await page.context().grantPermissions(['clipboard-read'], { origin });
  await page.keyboard.press('ControlOrMeta+c');
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), 'std.gates.pr-merged');
  await page.evaluate(() => window.getSelection().removeAllRanges());
  await capacity('build', '2/2');
  await capacity('github', '1/1');
  for (const label of ['3 running', '2 blocked', '1 upcoming']) await queue.getByText(label, { exact: true }).waitFor();
  await holder(row(second), 'repository:', first).waitFor();
  await holder(row(contender), 'resource:production', first).waitFor();
  await holder(row(second), 'Pool full', independent).waitFor();
  assert.equal(await queue.getByRole('button').count(), 0);
  const clock = row(first).locator('.elapsed');
  const initial = await clock.innerText();
  await page.waitForFunction(([id, value]) => document.querySelector(`li[data-id="${id}"] .elapsed`)?.innerText !== value, [first, initial]);
  assert(existsSync('bin/slow-read'));
  await screenshot('wide');
  await page.setViewportSize({ width: 340, height: 800 });
  await screenshot('narrow');

  const link = row(contender).getByRole('link', { name: /Publish arrivals/ });
  await link.focus();
  await page.keyboard.press('Enter');
  const detail = page.locator('aside');
  const owner = holder(detail, 'resource:production', first);
  await owner.focus();
  await page.keyboard.press('Enter');
  await detail.getByRole('heading', { name: 'Publish departures' }).waitFor();
  await detail.locator('.issue-detail-heading .meta-state').getByText('Waiting', { exact: true }).waitFor();
  await detail.locator('.gate-progress').getByText('running', { exact: true }).waitFor();
  await page.goBack();
  await owner.waitFor();
  await page.goBack();
  await link.waitFor();
  assert(await link.evaluate(a => a === document.activeElement));

  // No refresh: the lock can still block after the pool has room. Then a
  // same-repository sibling starts while the provider remains active.
  writeFileSync(process.env.HOME + '/independent.release', '');
  await capacity('build', '1/2');
  await holder(row(second), 'repository:', first).waitFor();
  assert(!await row(second).getByText(/Pool full/).count());
  writeFileSync(process.env.HOME + '/first.release', '');
  await phase(second, 'running');
  await phase(provider, 'running');
  await holder(row(contender), 'resource:production', second).waitFor();
  assert.equal(await row(second).locator('.gate-blocker').count(), 0);
  await page.context().setOffline(true);
  await queue.getByText(/last queue snapshot/).waitFor();
  await page.context().setOffline(false);
  await page.getByText('Live', { exact: true }).waitFor();
  await page.locator('#tab-issues').click();
  assert.equal(await page.locator('#work-search').inputValue(), 'departures');
  assert.deepEqual(errors, []);
  console.log(`PASS Chrome ${browser.version()}: parallel gates, live capacity and lock handoff, offline recovery, read-only navigation`);
} catch (error) {
  console.error(await page.locator('main').innerText(), errors);
  throw error;
} finally {
  await browser.close();
}
