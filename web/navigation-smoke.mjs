import assert from 'node:assert/strict';

export async function exerciseNavigation({ page, context, target, cli, create, scoped, close, email, url, bearer, repository }) {
  const epic = 'keyboard-work';
  cli('epic', 'create', epic);
  cli('epic', 'create', 'empty-navigation');
  const shared = create('Independent shared blocker', '--id', '00001');
  let chain = shared;
  let nextToShared;
  for (let i = 1; i <= 26; i++) {
    chain = create(`Long chain ${i}`, '--blocked-by', chain);
    nextToShared ??= chain;
  }
  const left = scoped('Inland branch', 'inland', '--blocked-by', chain).id;
  const typeName = 'harbor_crossing_readiness_and_navigation_equipment_inspection';
  const right = scoped('Harbor branch', 'harbor', '--type', typeName, '--difficulty', 'hard',
    '--epic', epic, '--tag', 'boarding', '--blocked-by', shared).id;
  const root = scoped('Navigation root', 'harbor', '--id', '00002', '--epic', epic, '--tag', 'timetable', '--tag', 'boarding', '--blocked-by', left, '--blocked-by', right).id;
  assert.match(right, /^harbor-[0123456789abcdefghjkmnpqrstvwxyz]{5,}$/);
  cli('note', root, `Review #${right} and #${shared} before departure.`);
  const done = create('Closed navigation work', '--id', '00003', '--epic', epic);
  close(done);
  const abandoned = create('Abandoned navigation work', '--epic', epic);
  cli('claim', abandoned);
  cli('close', abandoned, '--abandoned');
  const personal = cli('--as', `human:${email}`, 'create', 'Personal query match', '--field', 'question=Which?', '--field', 'scope=Browser.').id;
  const alternative = create('Alternative blockers satisfied', '--blocker-mode', 'any', '--blocked-by', done, '--blocked-by', abandoned);

  const key = name => page.keyboard.press(name);
  const type = text => page.keyboard.type(text);
  const aside = page.locator('aside');
  const dialog = page.getByRole('dialog');
  const pressControl = async (locator, action = 'Enter') => {
    await locator.waitFor();
    for (let i = 0; i < 84; i++) {
      if (await locator.evaluate(el => el === document.activeElement)) {
        if (action) await key(action);
        return;
      }
      await key('Tab');
    }
    assert.fail(`Unreachable by keyboard: ${await locator.textContent()}`);
  };
  const heading = name => aside.getByRole('heading', { name, exact: true });
  const params = () => new URL(page.url()).hash.slice(1);
  const find = async (query, title) => {
    await key('Control+k');
    await dialog.getByLabel('Search issues and commands').waitFor();
    await type(query);
    await dialog.getByRole('button', { name: new RegExp(title) }).waitFor();
    await key('Enter');
    await heading(title).waitFor();
  };
  const checkSize = () => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
  const row = id => page.locator(`.row[data-id="${id}"]`);
  await row(root).waitFor();
  await page.setViewportSize({ width: 1200, height: 840 });
  const longLabel = row(right).locator('.meta-type');
  assert.equal(await longLabel.textContent(), typeName);
  assert.equal(await longLabel.evaluate(el => getComputedStyle(el).textTransform), 'uppercase');
  await row(right).locator('.meta-state').getByText('Open', { exact: true }).waitFor();
  await row(root).locator('..').getByRole('link', { name: `#${right} Harbor branch`, exact: true }).waitFor();
  await row(right).locator('..').getByRole('link', { name: `#${shared} Independent shared blocker`, exact: true }).waitFor();
  await key('t');
  await page.waitForFunction(() => document.activeElement?.id === 'work-tag');
  await key('Enter');
  const panel = page.locator('#facet-panel');
  const timetable = panel.getByRole('checkbox', { name: 'timetable 1' });
  const boarding = panel.getByRole('checkbox', { name: 'boarding 2' });
  await pressControl(timetable, 'Space');
  await row(right).waitFor({ state: 'hidden' });
  assert.deepEqual(await page.locator('.row').evaluateAll(rows => rows.map(row => row.dataset.id)), [root]);
  await boarding.check();
  await row(right).waitFor();
  assert.equal(await page.locator('.row').count(), 2);
  await panel.getByRole('button', { name: /^All tags/ }).click();
  await panel.getByRole('checkbox', { name: /^Untagged/ }).check();
  await row(root).waitFor({ state: 'hidden' });
  await row(right).waitFor({ state: 'hidden' });
  await row(left).waitFor();
  await panel.getByRole('button', { name: /^All tags/ }).click();
  await key('Escape');
  await page.waitForFunction(() => document.activeElement?.id === 'work-tag');
  await row(right).waitFor();
  await row(root).waitFor();
  const sort = page.getByLabel('Sort active issues');
  await sort.selectOption('type');
  const first = page.locator('.blocked .row').first();
  assert.equal(await first.locator('.meta-type').textContent(), 'change');
  await page.getByRole('button', { name: 'Reverse' }).click();
  assert.equal(await first.locator('.meta-type').textContent(), 'research');
  await sort.selectOption('default');
  await page.locator('#work-status').click();
  await panel.getByRole('button', { name: /^All statuses/ }).click();
  await panel.getByRole('button', { name: 'Done' }).click();
  const epicBadge = id => row(id).locator('.meta-epic');
  const closed = page.locator('.board .closed');
  await epicBadge(right).getByText(epic, { exact: true }).waitFor();
  await epicBadge(done).getByText(epic, { exact: true }).waitFor();
  const group = page.getByRole('button', { name: 'Group by epic' });
  await group.click();
  const bucket = page.locator('.blocked').getByRole('button', { name: /keyboard-work 2\/4/ });
  await bucket.locator('.meta-epic').getByText(epic, { exact: true }).waitFor();
  await page.locator('.blocked h3').getByRole('button', { name: /^No epic/ }).waitFor();
  assert.equal(await epicBadge(root).count(), 0);
  assert.equal(await epicBadge(right).count(), 0);
  assert.equal(await epicBadge(left).count(), 0);
  for (const id of [done, abandoned]) {
    await closed.locator(`[data-id="${id}"] .meta-epic`).getByText(epic, { exact: true }).waitFor();
  }
  assert.deepEqual(await row(right).locator('.metadata > span').evaluateAll(badges =>
    badges.map(badge => badge.textContent.trim())), [typeName, 'boarding', 'harbor']);
  await row(right).locator('..').getByRole('link', { name: `#${shared} Independent shared blocker`, exact: true }).waitFor();
  await bucket.press('Enter');
  await row(root).waitFor({ state: 'hidden' });
  await row(left).waitFor();
  await bucket.press('Enter');
  await row(root).waitFor();
  await row(right).click();
  await aside.locator('.meta-epic').getByText(epic, { exact: true }).waitFor();
  await key('Escape');
  await heading('Recent activity').waitFor();
  await group.click();
  for (const id of [root, right, done, abandoned]) {
    await epicBadge(id).getByText(epic, { exact: true }).waitFor();
  }
  await page.getByRole('button', { name: 'Remove Status: All' }).click();

  // Empty and nonempty epics are browsable, including closed/abandoned members.
  await key('e');
  await dialog.getByLabel('Find epics').waitFor();
  await type('empty-navigation');
  await dialog.getByRole('button', { name: /empty-navigation/ }).waitFor();
  await key('ArrowDown');
  await key('Enter');
  await page.getByText('0 of 0 done').waitFor();
  await key('e');
  await dialog.getByLabel('Find epics').waitFor();
  await type(epic);
  await dialog.getByRole('button', { name: /keyboard-work/ }).waitFor();
  await key('Enter');
  await page.getByText('1 of 4 done').waitFor();
  await page.getByText('· 1 abandoned').waitFor();
  await row(done).waitFor();
  await row(done).getByText('Done', { exact: true }).waitFor();
  await row(abandoned).getByText('Abandoned', { exact: true }).waitFor();
  const blockedRows = page.locator('section.blocked');
  const showRows = () => blockedRows.evaluate(el => window.scrollTo(0, el.getBoundingClientRect().top + scrollY - 68));
  await showRows();
  await page.screenshot({ path: target + '/console-metadata-wide.png' });
  await page.setViewportSize({ width: 340, height: 760 });
  assert(await checkSize());
  await showRows();
  await page.screenshot({ path: target + '/console-metadata-small.png' });
  await page.setViewportSize({ width: 1200, height: 840 });
  await page.locator('#work-type').click();
  await panel.locator(`input[value="${typeName}"]`).check();
  await row(root).waitFor({ state: 'hidden' });
  await row(right).waitFor();
  await panel.getByRole('button', { name: 'Done' }).click();
  await page.getByRole('button', { name: `Remove Type: ${typeName}` }).click();

  await key('v');
  await dialog.getByLabel('Find saved views').waitFor();
  await type('@keyboard-work');
  await dialog.getByRole('button', { name: '@keyboard-work' }).waitFor();
  await key('Enter');
  await page.locator('.active-view').getByText('@keyboard-work', { exact: true }).waitFor();
  await row(root).waitFor();
  const configured = await page.evaluate(async ({ bearer }) => {
    const get = name => fetch('/api/v1/navigation/views/' + name, { headers: { Authorization: `Bearer ${bearer}` } }).then(r => r.json());
    return Promise.all([get('keyboard-work'), get('browser-mine')]);
  }, { bearer });
  assert.deepEqual(configured[0], [root, done, right, abandoned].sort().reverse());
  assert.deepEqual(configured[1], [personal]);

  await key('b');
  await key('Enter');
  await pressControl(panel.getByRole('checkbox', { name: /^harbor/ }), 'Space');
  await key('Escape');
  await page.getByText('0 of 2 done').waitFor();
  await key('Control+k');
  await dialog.getByLabel('Search issues and commands').waitFor();
  await type('find visible');
  await key('Enter');
  await page.waitForFunction(() => document.activeElement?.id === 'work-search');
  await type('Navigation root');
  await key('Enter');
  await heading('Navigation root').waitFor();
  const idLabel = aside.locator('.issue-detail-heading .meta-id');
  const rawId = await idLabel.evaluate(el => {
    const selection = window.getSelection();
    selection.selectAllChildren(el);
    return selection.toString();
  });
  assert.equal(rawId, '00002');
  if (context.browser().browserType().name() === 'chromium') {
    await context.grantPermissions(['clipboard-read'], { origin: url });
    await key('ControlOrMeta+c');
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), '00002');
  }
  await page.evaluate(() => window.getSelection().removeAllRanges());
  await key('Escape');
  await page.waitForFunction(() => !new URLSearchParams(location.hash.slice(1)).has('issue'));
  // The URL changes before hashchange restores focus to the filtered board.
  await page.waitForFunction(id => document.activeElement?.dataset.id === id, root);
  await key('/');
  await page.waitForFunction(() => document.activeElement?.id === 'work-search');
  await key('Escape');
  await row(right).waitFor();
  await key('Control+k');
  await dialog.getByLabel('Search issues and commands').waitFor();
  await type('#0000');
  await dialog.getByText('No matches.').waitFor();
  await key('Escape');
  await find('#00002', 'Navigation root');
  await key('#');
  await heading('Issue mentions').waitFor();
  assert(await heading('Issue mentions').evaluate(el => el === document.activeElement));
  await pressControl(aside.getByRole('link', { name: '#' + right, exact: true }));
  await heading('Harbor branch').waitFor();
  assert.equal(new URLSearchParams(params()).get('issue'), right);
  await page.goBack();
  await heading('Navigation root').waitFor();
  await key('#');
  await pressControl(aside.getByRole('link', { name: '#' + shared, exact: true }));
  await heading('Independent shared blocker').waitFor();
  assert.equal(new URLSearchParams(params()).get('repo'), repository.id);
  assert.equal(await heading('Issue mentions').count(), 0);
  assert.equal(await heading('Notes · 0').count(), 0);
  assert.equal(await aside.getByRole('button', { name: 'Add note', exact: true }).innerText(), '+ Note');
  await key('#');
  assert(await heading('Independent shared blocker').evaluate(el => el === document.activeElement));
  await key('Control+k');
  await dialog.getByLabel('Search issues and commands').fill('Follow issue mentions');
  await key('Enter');
  await page.waitForFunction(() => document.activeElement?.id === 'issue-title');
  await page.goBack();
  await heading('Navigation root').waitFor();

  await key('g');
  await heading('29 reachable prerequisites').waitFor();
  const graph = aside.locator('.graph');
  const results = graph.getByRole('heading', { name: '29 reachable prerequisites' });
  const resultsHelp = graph.getByRole('tooltip').filter({ hasText: 'Grouped by shortest distance' });
  await results.hover();
  await resultsHelp.waitFor();
  await resultsHelp.hover();
  assert(await resultsHelp.isVisible(), 'hover can move onto the tooltip');
  await key('Escape');
  await resultsHelp.waitFor({ state: 'hidden' });
  assert(new URLSearchParams(params()).has('graph'), 'Escape dismisses help before leaving the graph');
  await page.mouse.move(0, 0);
  const sharedNode = graph.locator('.graph-nodes li').filter({ hasText: 'Independent shared blocker' });
  assert.equal(await sharedNode.count(), 1);
  await sharedNode.getByText(/No repository.*Outside current filters/s).waitFor();
  assert.deepEqual((await sharedNode.locator('.graph-branches .meta-id').allTextContents()).sort(), [right, nextToShared].sort());
  await graph.getByRole('link', { name: `#${left} Inland branch` }).waitFor();
  await pressControl(graph.getByRole('checkbox', { name: 'Only unresolved blockers' }), 'Space');
  await heading('29 reachable blockers').waitFor();
  await pressControl(graph.getByRole('button', { name: 'Show path to #' + shared }));
  await heading('Blocker path · 2 hops').waitFor();
  const pathLinks = graph.getByRole('list', { name: 'Shortest dependency path' }).getByRole('link');
  assert.deepEqual(await pathLinks.allTextContents(), [root, right, shared]);
  assert(await checkSize());
  await page.screenshot({ path: target + '/console-graph-wide.png' });
  await page.setViewportSize({ width: 340, height: 680 });
  assert(await checkSize());
  await page.screenshot({ path: target + '/console-graph-small.png' });
  await pressControl(graph.getByRole('button', { name: 'Next page' }));
  await graph.getByText('Page 2 of 2').waitFor();
  await graph.getByRole('link', { name: `#${nextToShared} Long chain 1`, exact: true }).waitFor();
  await pressControl(graph.getByRole('button', { name: 'Previous page' }));
  await pressControl(graph.getByRole('link', { name: 'Center graph on #' + shared }));
  await heading('Independent shared blocker').waitFor();
  await pressControl(graph.getByRole('link', { name: 'Dependents →' }));
  await heading('29 reachable dependents').waitFor();
  assert.equal(new URLSearchParams(params()).get('view'), 'keyboard-work');
  await key('Escape');
  await aside.getByRole('link', { name: /Back to work/ }).waitFor();
  await find('#' + alternative, 'Alternative blockers satisfied');
  await key('g');
  await heading('2 reachable prerequisites').waitFor();
  await pressControl(graph.getByRole('checkbox'), 'Space');
  await graph.getByText('No unresolved blocker paths.').waitFor();
  const blockerHelp = graph.getByRole('tooltip').filter({ hasText: 'Any one prerequisite must finish as done.' });
  await blockerHelp.waitFor();
  await key('Escape');
  await blockerHelp.waitFor({ state: 'hidden' });
  await key('Escape');
  await aside.getByRole('link', { name: /Back to work/ }).waitFor();
  await key('Escape');
  await page.getByLabel('Find issue', { exact: true }).waitFor();

  // A browser view round-trips all filters through reload without a tracker write.
  await page.locator('#work-tag').click();
  await panel.getByRole('checkbox', { name: 'boarding 2' }).check();
  await panel.getByRole('checkbox', { name: 'timetable 1' }).check();
  await panel.getByRole('button', { name: 'All tags 2' }).waitFor();
  assert(await checkSize());
  await page.screenshot({ path: target + '/console-filters-small.png' });
  await key('Escape');
  await key('Control+k');
  await dialog.getByLabel('Search issues and commands').waitFor();
  await type('open saved');
  await key('Enter');
  await pressControl(dialog.getByLabel('Browser view name'), null);
  await type('Harbor session');
  await pressControl(dialog.getByRole('button', { name: 'Save current filters' }));
  await dialog.getByRole('button', { name: 'Harbor session', exact: true }).waitFor();
  await key('Escape');
  await page.goto(url);
  await page.getByText('Live', { exact: true }).waitFor();
  await key('v');
  await dialog.getByLabel('Find saved views').waitFor();
  await type('Harbor session');
  await key('Enter');
  await page.getByText('0 of 2 done').waitFor();
  const progressHelp = page.getByText('0 of 2 done', { exact: true });
  await progressHelp.hover();
  await page.getByRole('tooltip').filter({ hasText: 'In this repository scope' }).waitFor();
  await page.mouse.move(0, 0);
  const restored = new URLSearchParams(params());
  assert.equal(restored.get('repo'), repository.id);
  assert.equal(restored.get('view'), 'keyboard-work');
  assert.deepEqual(restored.getAll('tag'), [':boarding', ':timetable']);
  await row(root).waitFor();
  await row(right).waitFor();
  assert.equal(await page.locator('.row').count(), 2);
  await key('?');
  await dialog.getByRole('heading', { name: 'Keyboard shortcuts' }).waitFor();
  assert(await checkSize());
  await key('Escape');

  const unpaired = await context.newPage();
  await unpaired.goto(url);
  assert.deepEqual(await unpaired.evaluate(async () => Promise.all([
    '/api/v1/navigation', '/api/v1/navigation/views/keyboard-work',
  ].map(async path => (await fetch(path)).status))), [401, 401]);
  assert.equal(await unpaired.getByRole('button', { name: 'Desktop notifications', exact: true }).count(), 0);
  await unpaired.close();
}

export async function exerciseAttention({ page, context, cli, cliAt, create, email, target }) {
  await page.setViewportSize({ width: 1200, height: 840 });
  const live = page.getByText('Live', { exact: true });
  const search = page.getByRole('searchbox', { name: 'Find issue' });
  const row = id => page.locator(`.row[data-id="${id}"]`);
  const needsYou = id => page.locator(`.attention .row[data-id="${id}"]`);
  const human = (...args) => cli('--as', `human:${email}`, ...args);
  const wait = (id, reason) => {
    cli('claim', id);
    cli('wait', id, '--reason', reason);
  };
  const requests = () => page.evaluate(() => window.notificationFixture.requests);
  const notices = () => page.evaluate(() => window.notificationFixture.notices.map(notice => notice.options.tag));
  const tag = id => `trk-attention-${id}`;
  const existing = create('Decision before the dashboard starts');
  wait(existing, 'Review existing decision');

  // Stub only the browser/OS boundary; the actual console and event stream
  // still receive the CLI changes from the disposable tracker.
  await page.addInitScript(() => {
    const permissionKey = 'fixture:notification-permission';
    const permission = () => sessionStorage.getItem(permissionKey) ?? 'default';
    const fixture = window.notificationFixture = { answer: 'granted', requests: [], notices: [] };
    if (permission() === 'unsupported') {
      Object.defineProperty(window, 'Notification', { value: undefined });
      return;
    }
    window.Notification = class {
      static get permission() { return permission(); }
      static async requestPermission() {
        fixture.requests.push({ active: navigator.userActivation?.isActive, permission: permission() });
        if (fixture.answer === 'reject') throw new Error('Unavailable');
        sessionStorage.setItem(permissionKey, fixture.answer);
        return fixture.answer;
      }
      constructor(title, options) {
        if (permission() !== 'granted') throw new Error('Not allowed');
        this.options = options;
        fixture.notices.push(this);
      }
      close() {}
    };
  });
  const setPermission = value => page.evaluate(value => sessionStorage.setItem('fixture:notification-permission', value), value);
  const reload = async permission => {
    if (permission) await setPermission(permission);
    await page.reload();
    await live.waitFor();
    await needsYou(existing).waitFor();
    assert.deepEqual(await requests(), [], 'load must not request permission');
    assert.deepEqual(await notices(), [], 'load must silently baseline existing attention');
  };
  const addAttention = async title => {
    const id = create(title);
    wait(id, 'Review the notice');
    await needsYou(id).getByText('Review the notice').waitFor();
    return id;
  };
  const offline = async () => {
    await context.setOffline(true);
    await page.getByText('Disconnected · retrying').waitFor();
  };
  const online = async () => {
    await context.setOffline(false);
    await live.waitFor();
  };
  const interacted = [{ active: true, permission: 'default' }];

  for (const answer of ['denied', 'default', 'reject']) {
    await reload('default');
    await page.evaluate(answer => { window.notificationFixture.answer = answer; }, answer);
    await search.click();
    await search.press('ArrowRight');
    await search.click();
    assert.deepEqual(await requests(), interacted, `${answer}: request once with activation`);
    await addAttention(`Attention with ${answer} permission`);
    assert.deepEqual(await notices(), []);
  }
  await reload('unsupported');
  await search.click();
  await addAttention('Attention in an unsupported browser');
  assert.deepEqual(await notices(), []);

  await reload('default');
  await search.dispatchEvent('click');
  assert.deepEqual(await requests(), [], 'synthetic click must not prompt');
  await search.focus();
  await search.press('ArrowRight');
  assert.deepEqual(await requests(), interacted, 'keyboard activation can grant permission');
  assert.deepEqual(await notices(), [], 'grant must not replay attention');
  const other = create('An unrelated issue');
  await row(other).waitFor();
  assert.deepEqual(await notices(), []);
  const id = create('Decide on the harbor notice');
  await row(id).waitFor();
  await offline();
  wait(id, 'Review the notice');
  await online();
  await needsYou(id).waitFor();
  assert.deepEqual(await notices(), [tag(id)]);

  await search.fill('No match for the harbor notice');
  await needsYou(id).waitFor({ state: 'hidden' });
  await search.clear();
  await needsYou(id).waitFor();
  await offline();
  human('close', id);
  cli('reopen', id);
  wait(id, 'Replacement decision while offline');
  await online();
  await needsYou(id).getByText('Replacement decision while offline').waitFor();
  assert.deepEqual(await notices(), [tag(id)], 'new wait identity without observed exit is not a new entry');
  cli('edit', id, '--title', 'Revised harbor notice');
  await needsYou(id).getByText('Revised harbor notice').waitFor();
  await offline();
  await online();
  assert.deepEqual(await notices(), [tag(id)], 'title changes and duplicate snapshots must be silent');
  await page.evaluate(() => window.notificationFixture.notices[0].onclick());
  await page.locator('aside').getByRole('heading', { name: 'Revised harbor notice', exact: true }).waitFor();
  assert.equal(new URLSearchParams(new URL(page.url()).hash.slice(1)).get('issue'), id);

  await reload(); // The browser remembers its grant; the dashboard has no opt-in to restore.
  assert.equal(await page.getByRole('button', { name: 'Desktop notifications', exact: true }).count(), 0);
  assert.equal(await page.getByText(/On for this tab|Off for this tab/).count(), 0);
  await page.screenshot({ path: target + '/console-attention.png' });
  human('close', id);
  await needsYou(id).waitFor({ state: 'hidden' });
  cli('reopen', id);
  wait(id, 'Genuine re-entry');
  await needsYou(id).getByText('Genuine re-entry').waitFor();
  assert.deepEqual(await notices(), [tag(id)], 'a granted browser alerts on re-entry without a gesture after reload');
  await search.click();
  assert.deepEqual(await requests(), [], 'never request permission when already granted');
  await setPermission('denied');
  await addAttention('Attention after permission revoked');
  await search.press('ArrowRight');
  assert.deepEqual(await notices(), [tag(id)], 'revocation takes effect on the next entry');
  assert.deepEqual(await requests(), [], 'never request permission when denied');

  await setPermission('granted');
  const expired = create('Expired route survey');
  const blockerTitle = 'Finish the tide survey';
  const blocker = create(blockerTitle);
  await row(expired).waitFor();
  await offline();
  // Use the test clock for the launch only; the next normal write sweeps it.
  cliAt(new Date(Date.now() - 86_400_000).toISOString(), '--as', `human:${email}`, 'run', expired);
  const run = cli('show', expired).claim.run_id;
  cli('dep', 'add', blocker, '--blocks', expired);
  await online();

  const entry = page.locator(`.blocked .issue-entry:has(.row[data-id="${expired}"])`);
  const blockerLink = entry.getByRole('link', { name: `#${blocker} ${blockerTitle}` });
  await blockerLink.waitFor();
  assert.equal(await needsYou(expired).count(), 0);
  assert.deepEqual(await notices(), [tag(id)], 'a blocked expiry must not notify');
  await row(expired).click();
  const detail = page.locator('aside');
  const sessions = detail.locator('.sessions');
  await sessions.getByRole('link', { name: /Historical.*expired/ }).click();
  await sessions.getByText('Historical · ended expired', { exact: true }).waitFor();
  assert.equal(new URLSearchParams(new URL(page.url()).hash.slice(1)).get('run'), run);
  assert.equal(await detail.getByRole('button', { name: /^(Claim|Preview launch|Resume session)$/ }).count(), 0);
  await blockerLink.click();
  await detail.getByRole('heading', { name: blockerTitle, exact: true }).waitFor();

  human('close', blocker);
  await needsYou(expired).getByText('lease expired; claim ended', { exact: true }).waitFor();
  assert.deepEqual(await notices(), [tag(id), tag(expired)], 'unblocked expiry remains visible and notifies on entry');
}

export async function exerciseEpicTab({ page, target, cli, create, scoped, close, url, repository }) {
  const epic = 'all-crossings';
  const fullDescription = 'Work across both shores.\nCoordinate crossings with the inland team.';
  const otherEpic = 'zebra-crossings';
  const otherDescription = 'Reserve the last crossing.';
  cli('epic', 'create', otherEpic, '-d', otherDescription);
  cli('epic', 'create', epic, '-d', fullDescription);
  cli('epic', 'create', 'old-crossings');
  const archived = create('Retired crossing', '--epic', 'old-crossings');
  close(archived);
  cli('epic', 'archive', 'old-crossings');
  const open = scoped('Open crossing', 'harbor', '--epic', epic).id;
  const claimed = scoped('Claimed crossing', 'inland', '--epic', epic).id;
  cli('claim', claimed);
  const waiting = create('Waiting crossing', '--epic', epic);
  cli('claim', waiting);
  cli('wait', waiting, '--reason', 'Review the crossing');
  const done = create('Finished crossing', '--epic', epic);
  close(done);
  const abandoned = create('Abandoned crossing', '--epic', epic);
  cli('claim', abandoned);
  cli('close', abandoned, '--abandoned');

  const tabs = page.getByRole('navigation', { name: 'Dashboard' });
  const epics = tabs.getByRole('link', { name: 'Epics', exact: true });
  const catalog = page.getByRole('list', { name: 'Epics', exact: true });
  const link = name => catalog.getByRole('link', { name, exact: true });
  const entry = name => catalog.getByRole('listitem').filter({ has: page.getByRole('link', { name, exact: true }) });
  const disclosure = name => entry(name).getByLabel(`Description for ${name}`, { exact: true });
  const descriptionText = (name, text) => entry(name).getByText(text, { exact: true });
  const assertOrder = async () => {
    assert.deepEqual((await catalog.getByRole('link').allTextContents()).map(text => text.trim()),
      [epic, 'empty-navigation', 'independent', 'keyboard-work', 'retired', 'routing', otherEpic]);
  };
  const revealDescription = async (name, text) => {
    await disclosure(name).click();
    await descriptionText(name, text).waitFor();
  };
  const search = page.getByRole('searchbox', { name: 'Find issue' });
  const issueRows = page.locator('.board .row');
  const assertMembers = async (...ids) => {
    await page.locator('.board .heading').getByText(`${ids.length} issues`, { exact: true }).waitFor();
    assert.deepEqual((await issueRows.evaluateAll(rows => rows.map(row => row.dataset.id))).sort(), ids.sort());
  };
  const expectCounts = (name, counts) => entry(name).getByText(counts, { exact: true }).waitFor();
  const stale = new URLSearchParams({ repo: repository.id, view: 'keyboard-work', tag: ':timetable',
    status: 'active', epic: ':keyboard-work', issue: open, graph: 'incoming' });
  await page.setViewportSize({ width: 1200, height: 840 });
  await page.goto(url + '#' + stale);
  await page.locator('.graph h1 .meta-id').getByText(open, { exact: true }).waitFor();
  await search.fill('stale search');
  assert.deepEqual(await tabs.getByRole('link').evaluateAll(links => links.map(link => link.id)),
    ['tab-issues', 'tab-epics', 'tab-queue', 'tab-workers']);
  assert.equal(await page.getByRole('button', { name: 'New epic', exact: true }).count(), 0);
  assert.equal(await page.getByRole('button', { name: 'Epics', exact: true }).count(), 0);
  await page.getByRole('button', { name: 'New issue', exact: true }).waitFor();
  await page.locator('#work-epic').waitFor();
  // Discover the new tab through the command palette, then follow its native
  // anchor with the keyboard starting from the focused tab.
  await search.blur();
  await page.keyboard.press('Control+k');
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Search issues and commands').fill('open epics');
  await dialog.getByRole('button', { name: 'Open Epics', exact: true }).waitFor();
  await page.keyboard.press('Enter');
  await page.waitForFunction(() => document.activeElement?.id === 'tab-epics');
  await disclosure(epic).waitFor();
  await assertOrder();
  const epicText = descriptionText(epic, fullDescription);
  const otherText = descriptionText(otherEpic, otherDescription);
  assert.equal(await epicText.isVisible(), false);
  assert.equal(await otherText.isVisible(), false);
  await disclosure(epic).focus();
  await page.keyboard.press('Enter');
  await epicText.waitFor();
  assert.equal(await epicText.textContent(), fullDescription);
  assert.equal(await otherText.isVisible(), false);
  await page.keyboard.press('Space');
  await epicText.waitFor({ state: 'hidden' });
  await page.locator('#tab-epics').focus();
  await expectCounts(epic, '5 total · 3 active');
  await expectCounts('empty-navigation', '0 total · 0 active');
  assert.equal(await link('old-crossings').count(), 0);
  for (let i = 0; i < 24 && !(await link(epic).evaluate(el => el === document.activeElement)); i++) {
    await page.keyboard.press('Tab');
  }
  assert(await link(epic).evaluate(el => el === document.activeElement));
  const href = await link(epic).getAttribute('href');
  assert.deepEqual([...new URLSearchParams(href.slice(1))], [['epic', ':' + epic]]);
  await page.keyboard.press('Enter');
  await assertMembers(open, claimed, waiting, done, abandoned);
  assert.equal(await search.inputValue(), '');
  assert.equal(new URL(page.url()).hash, href);
  assert.equal(await page.locator(':focus').getAttribute('id'), 'work-heading');
  assert.equal(await page.locator('aside #back').count(), 0);
  await page.reload();
  await assertMembers(open, claimed, waiting, done, abandoned);

  await page.goBack();
  await epics.and(page.locator('[aria-current=page]')).waitFor();
  await expectCounts(epic, '5 total · 3 active');
  await page.goForward();
  await assertMembers(open, claimed, waiting, done, abandoned);
  await page.goBack();
  await link(epic).waitFor();
  await revealDescription(epic, fullDescription);
  cli('close', claimed);
  await expectCounts(epic, '5 total · 2 active');
  await assertOrder();
  assert(await epicText.isVisible());
  assert.equal(await otherText.isVisible(), false);
  await disclosure(epic).click();
  await epicText.waitFor({ state: 'hidden' });
  const arrival = create('New crossing', '--epic', epic);
  await expectCounts(epic, '6 total · 3 active');
  await assertOrder();
  assert.equal(await epicText.isVisible(), false);
  assert.equal(await otherText.isVisible(), false);
  await link(epic).click();
  await assertMembers(open, claimed, waiting, done, abandoned, arrival);

  await page.goBack();
  const showArchived = page.getByRole('checkbox', { name: 'Show archived' });
  await showArchived.check();
  await entry('old-crossings').getByText('Archived', { exact: true }).waitFor();
  await expectCounts('old-crossings', '1 total · 0 active');
  await page.screenshot({ path: target + '/console-epics-wide.png' });
  await page.setViewportSize({ width: 340, height: 680 });
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.screenshot({ path: target + '/console-epics-small.png' });
  await link('old-crossings').click();
  await assertMembers(archived);
  await page.goBack();
  await link('old-crossings').waitFor();
  assert(await showArchived.isChecked());
  await showArchived.uncheck();
  await link('old-crossings').waitFor({ state: 'hidden' });
  await link('empty-navigation').click();
  await page.getByText('No matching issues.').waitFor();
  await assertMembers();

  await epics.click();
  const edit = name => entry(name).getByRole('button', { name: `Edit epic ${name}`, exact: true }).click();
  const archive = name => entry(name).getByRole('button', { name: `Archive epic ${name}`, exact: true }).click();
  const name = dialog.getByLabel('Name', { exact: true });
  const description = dialog.getByLabel('Description', { exact: true });
  const warning = dialog.getByText(/Saved filters and bookmarks/);
  const save = dialog.getByRole('button', { name: 'Save changes', exact: true });
  const cancel = dialog.getByRole('button', { name: 'Cancel', exact: true });
  const roster = (epic, all = false) => cli('epic', 'list', ...(all ? ['--all'] : [])).find(row => row.name === epic);
  const submit = async () => {
    await save.click();
    await dialog.waitFor({ state: 'hidden' });
  };
  await edit(epic);
  assert.equal(await name.inputValue(), epic);
  assert.equal(await description.inputValue(), fullDescription);
  assert(await save.isDisabled());
  assert.equal(await warning.count(), 0);
  await name.fill('discarded-crossings');
  await description.fill('Discarded draft');
  await warning.waitFor();
  await cancel.click();
  assert.equal(roster(epic).description, fullDescription);
  assert.equal(roster('discarded-crossings'), undefined);

  const renamed = 'shared-crossings';
  await edit(epic);
  await name.fill(renamed);
  await warning.waitFor();
  await page.screenshot({ path: target + '/console-edit-epic.png' });
  await submit();
  await link(epic).waitFor({ state: 'hidden' });
  await revealDescription(renamed, fullDescription);
  await expectCounts(renamed, '6 total · 3 active');
  assert.equal(await link(renamed).getAttribute('href'), '#epic=%3Ashared-crossings');
  await link(renamed).click();
  await assertMembers(open, claimed, waiting, done, abandoned, arrival);
  await epics.click();

  for (const value of ['Updated description', '']) {
    await edit(renamed);
    await description.fill(value);
    assert.equal(await warning.count(), 0);
    await submit();
    if (value) await revealDescription(renamed, value);
    else await disclosure(renamed).waitFor({ state: 'detached' });
    assert.equal(roster(renamed).description, value);
  }

  await edit(renamed);
  await description.fill('Change both');
  for (const rejected of ['empty-navigation', 'Invalid Name']) {
    await name.fill(rejected);
    await save.click();
    await dialog.getByText(/unique epic name/).waitFor();
    assert.equal(roster(renamed).description, '');
  }
  cli('epic', 'edit', renamed, '-d', 'Concurrent CLI change');
  await name.fill('stale-crossings');
  await save.click();
  await dialog.getByText(/This epic changed/).waitFor();
  assert(await save.isDisabled());
  assert.equal(roster('stale-crossings'), undefined);
  await cancel.click();
  await revealDescription(renamed, 'Concurrent CLI change');

  const finalName = 'harbor-crossings';
  await edit(renamed);
  await name.fill(finalName);
  await description.fill('Change both');
  const endpoint = '**/api/v1/operations';
  let failedAttempt;
  await page.route(endpoint, route => {
    failedAttempt = [route.request().postData(), route.request().headers()['idempotency-key']];
    return route.abort();
  }, { times: 1 });
  await save.click();
  await dialog.getByText(/Outcome unknown/).waitFor();
  assert.equal(roster(renamed).description, 'Concurrent CLI change');
  const retry = page.waitForRequest(endpoint);
  await dialog.getByRole('button', { name: 'Retry same request' }).click();
  const request = await retry;
  assert.deepEqual([request.postData(), request.headers()['idempotency-key']], failedAttempt);
  await dialog.waitFor({ state: 'hidden' });
  await revealDescription(finalName, 'Change both');
  await link(renamed).waitFor({ state: 'hidden' });
  await expectCounts(finalName, '6 total · 3 active');

  await archive(finalName);
  await dialog.getByText(/Existing issues stay in this epic/).waitFor();
  await cancel.click();
  assert.equal(roster(finalName).archived_at, null);
  await archive(finalName);
  await dialog.getByRole('button', { name: 'Archive', exact: true }).click();
  await dialog.waitFor({ state: 'hidden' });
  await link(finalName).waitFor({ state: 'hidden' });
  assert.equal(roster(finalName), undefined);
  assert(roster(finalName, true).archived_at);
  await showArchived.check();
  await entry(finalName).getByText('Archived', { exact: true }).waitFor();
  assert.equal(await entry(finalName).getByRole('button', { name: /^Archive epic / }).count(), 0);
  await expectCounts(finalName, '6 total · 3 active');
  await link(finalName).click();
  await assertMembers(open, claimed, waiting, done, abandoned, arrival);
  await page.getByRole('button', { name: 'New issue', exact: true }).click();
  await dialog.getByLabel('Epic', { exact: true }).waitFor();
  assert.equal(await dialog.getByLabel('Epic', { exact: true }).getByRole('option', { name: finalName }).count(), 0);
  await cancel.click();
  // A bookmark using the original name is not redirected to the new epic.
  await page.goto(url + href);
  await page.getByText('No matching issues.').waitFor();
  await assertMembers();
}
