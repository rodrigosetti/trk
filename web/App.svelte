<script lang="ts">
  import { SvelteSet } from 'svelte/reactivity';
  import { onMount, tick } from 'svelte';
  import { follow, identify, navigation, pair, recordActivity, savedView } from './api';
  import { attentionNotifications } from './attention';
  import { graphLink, issueMatches, type Direction } from './graph';
  import { groups, issueLink, repository, timestamp, type Navigation, type Receipt, type SessionAction, type SessionNotice, type Snapshot } from './model';
  import type { Action } from './operations';
  import Editor from './Editor.svelte';
  import Issue from './Issue.svelte';
  import SessionEditor from './SessionEditor.svelte';
  import Automation from './Automation.svelte';
  import DependencyGraph from './DependencyGraph.svelte';
  import Navigator, { type Command, type Mode } from './Navigator.svelte';
  import { readFilters, writeFilters, type SavedFilters } from './saved-filters';

  const tailnet = location.protocol === 'https:';
  const pairCommand = tailnet ? 'trk dashboard --tailscale --no-open' : 'trk dashboard --no-open';
  const sessionKey = 'trk.dashboard.bearer';
  const tabs = [['issues', 'Issues'], ['queue', 'Queue'], ['workers', 'Workers']] as const;
  type Tab = typeof tabs[number][0];
  let token = $state(rememberedBearer());
  let identityVerified = false;
  let actor = $state('');
  let editor = $state.raw<Action>();
  let sessionEditor = $state.raw<SessionAction>();
  let sessionNotice = $state.raw<SessionNotice>();
  const editing = $derived(editor || sessionEditor);
  let refresh = $state(0);
  let notice = $state('');
  let code = $state('');
  let pairing = $state(false);
  let error = $state('');
  let snapshot = $state.raw<Snapshot>();
  let status = $state('Connecting');
  let online = $state(navigator.onLine);
  let search = $state('');
  let filter = $state<HTMLInputElement>();
  let sort = $state<'default' | 'priority' | 'updated_at' | 'created_at' | 'type'>('default');
  let reverse = $state(false);
  let grouped = $state(false);
  const boardFolds = new SvelteSet<string>();
  const filteredFolds = new SvelteSet<string>();
  let route = $state.raw(new URLSearchParams(location.hash.slice(1)));
  let mode = $state<Mode>();
  let index = $state.raw<Navigation>();
  let navError = $state('');
  let navRetry = $state(0);
  let viewSelection = $state.raw<{ name: string; ids: string[] }>();
  let viewError = $state('');
  const notifications = attentionNotifications();
  let notifyOn = $state(false);
  let notifyPending = $state(false);
  let notifyMessage = $state('');
  let browserFilters = $state.raw<SavedFilters[]>([]);
  const tab = $derived.by((): Tab => {
    const value = route.get('tab');
    return value === 'queue' || value === 'workers' ? value : 'issues';
  });
  const selected = $derived(tab === 'issues' ? route.get('issue') : null);
  const repo = $derived(route.get('repo') ?? '');
  const view = $derived(route.get('view') ?? '');
  const tag = $derived(route.get('tag') ?? '');
  const tags = $derived.by(() => {
    const names = new Set<string>();
    if (tag.startsWith(':')) names.add(tag.slice(1));
    for (const row of snapshot?.issues ?? []) for (const name of row.tags) names.add(name);
    for (const row of closedCandidates ?? []) for (const name of row.tags) names.add(name);
    return [...names].sort();
  });
  const graph = $derived.by((): Direction | undefined => {
    const direction = route.get('graph');
    return selected && (direction === 'incoming' || direction === 'outgoing') ? direction : undefined;
  });
  const boardRoute = $derived.by(() => {
    if (!route.has('tab') && !graph) return route;
    const params = new URLSearchParams(route);
    params.delete('tab');
    params.delete('graph');
    return params;
  });
  const needsIndex = $derived(Boolean((mode && mode !== 'shortcuts') || graph || route.get('epic') || view));
  const nodes = $derived(index ? new Map(index.issues.map(issue => [issue.id, issue])) : undefined);
  const viewIds = $derived(viewSelection?.name === view ? viewSelection.ids : undefined);
  const viewSet = $derived(viewIds ? new Set(viewIds) : undefined);
  const allEpics = $derived(Object.keys(snapshot?.epic_totals ?? {}).sort());
  const epics = $derived(epicsIn(repo));
  const epic = $derived.by(() => {
    const requested = route.get('epic') ?? '';
    return validEpic(requested, epics) || index?.epics.some(item => ':' + item.name === requested) ? requested : '';
  });
  const folded = $derived(tag || search || repo || epic || view ? filteredFolds : boardFolds);
  const rows = $derived.by(() => {
    if (!snapshot) return [];
    if (!view) return snapshot.issues.filter(inBoard);
    if (!viewIds) return [];
    const open = new Map(snapshot.issues.map(issue => [issue.id, issue]));
    return viewIds.flatMap(id => {
      const row = open.get(id);
      return row && inBoard(row) ? [row] : [];
    });
  });
  const epicSummary = $derived(index?.epics.find(item => ':' + item.name === epic));
  const epicMembers = $derived(epic ? index?.issues.filter(issue => inScope(issue.repository_id, issue.epic)) : undefined);
  const epicDone = $derived(epicMembers?.filter(issue => issue.state === 'closed' && issue.close_reason === 'done').length ?? 0);
  const epicAbandoned = $derived(epicMembers?.filter(issue => issue.state === 'closed' && issue.close_reason === 'abandoned').length ?? 0);
  const closedCandidates = $derived.by(() => {
    return view ? viewIds?.flatMap(id => {
      const node = nodes?.get(id);
      return node ? [node] : [];
    }) : epicMembers;
  });
  const closed = $derived(closedCandidates?.filter(issue =>
    issue.state === 'closed' && inScope(issue.repository_id, issue.epic) && matches(issue)) ?? []);

  const sections = $derived.by(() => {
    const key = sort;
    const direction = (reverse ? -1 : 1) * (key === 'updated_at' ? -1 : 1);
    return groups.map(([group, label]) => {
      const items = rows.filter(row => row.group === group);
      if (key !== 'default') items.sort((a, b) => direction * a[key].localeCompare(b[key]));
      const buckets = new Map<string | null, typeof items>();
      if (grouped && items.some(row => row.epic)) {
        for (const row of items) {
          const bucket = buckets.get(row.epic);
          if (bucket) bucket.push(row);
          else buckets.set(row.epic, [row]);
        }
        const unassigned = buckets.get(null);
        if (unassigned) {
          buckets.delete(null);
          buckets.set(null, unassigned);
        }
      }
      return { group, label, items, buckets };
    });
  });
  const commands = $derived.by(() => {
    const list: Command[] = [
      { label: 'Command palette', key: 'Ctrl/⌘ K', run: () => mode = 'commands' },
      { label: 'Find visible work', key: '/', run: focusSearch },
      { label: 'Choose repository', key: 'B', run: focusRepository },
      { label: 'Choose tag', key: 'T', run: () => showBoard('work-tag') },
      { label: 'Browse epics', key: 'E', run: () => mode = 'epics' },
      { label: 'Open saved views', key: 'V', run: () => mode = 'views' },
      { label: 'Open Queue', run: () => openTab('queue') },
      { label: 'Open Workers', key: 'W', run: () => openTab('workers') },
      { label: 'Keyboard shortcuts', key: '?', run: () => mode = 'shortcuts' },
    ];
    if (selected) list.push({ label: 'Open dependency graph', key: 'G', run: openGraph });
    if (selected && !graph) list.push({ label: 'Follow issue mentions', key: '#', run: focusMentions });
    if (view) list.push({ label: 'Clear saved view', run: () => pickFilter('view', '') });
    if (actor) list.push({ label: 'New issue', key: 'C', run: newIssue });
    return list;
  });

  function inScope(repositoryId: string | null, epicName: string | null) {
    return (!repo || (repositoryId ?? 'none') === repo) &&
      (!epic || (epicName ? `:${epicName}` : 'none') === epic);
  }

  function matches(issue: { id: string; title: string; tags: string[] }) {
    return (!tag || (tag === 'none' ? !issue.tags.length : issue.tags.includes(tag.slice(1)))) && issueMatches(issue, search);
  }

  function inBoard(row: Snapshot['issues'][number]) {
    return inScope(row.repository?.id ?? null, row.epic) && matches(row);
  }

  function graphMatch(id: string) {
    const issue = nodes?.get(id);
    return !!issue && (!viewSet || viewSet.has(id)) && inScope(issue.repository_id, issue.epic) && matches(issue);
  }

  $effect(() => { browserFilters = readFilters(actor); });

  $effect(() => {
    const session = token;
    if (!session || !snapshot || !needsIndex) return;
    void navRetry;
    void refresh;
    const controller = new AbortController();
    navError = '';
    navigation(session, controller.signal).then(data => {
      if (!controller.signal.aborted) index = data;
    }).catch(status => {
      if (controller.signal.aborted) return;
      if (status === 401) return expire();
      navError = 'Could not load navigation.';
    });
    return () => controller.abort();
  });

  $effect(() => {
    const session = token;
    const name = view;
    if (!session || !snapshot || !name) return;
    void navRetry;
    const controller = new AbortController();
    viewError = '';
    savedView(name, session, controller.signal).then(ids => {
      if (!controller.signal.aborted) viewSelection = { name, ids };
    }).catch(status => {
      if (controller.signal.aborted) return;
      if (status === 401) return expire();
      viewSelection = undefined;
      viewError = status === 404 ? `Saved view @${name} does not exist.` : `Cannot read @${name}. Check its configured query.`;
    });
    return () => controller.abort();
  });

  function epicsIn(scope: string) {
    return scope ? snapshot?.epics_by_repository[scope] ?? [] : allEpics;
  }

  function validEpic(value: string, names: string[]) {
    return value === 'none' || (value.startsWith(':') && names.includes(value.slice(1)));
  }

  function rememberedBearer() {
    try {
      return sessionStorage.getItem(sessionKey) ?? '';
    } catch {
      return '';
    }
  }

  function rememberBearer(bearer: string) {
    // Storage can be blocked by browser policy. Pairing still works in memory.
    try {
      if (bearer) sessionStorage.setItem(sessionKey, bearer);
      else sessionStorage.removeItem(sessionKey);
    } catch {}
  }

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    pairing = true;
    error = '';
    const session = pair(code);
    code = '';
    try {
      const bearer = await session;
      const principal = await identify(bearer);
      const identity = principal.kind === 'human' ? principal.actor : '';
      if (editing && actor !== identity) {
        error = `Pair as ${actor} to continue this draft.`;
        return;
      }
      actor = identity;
      identityVerified = true;
      rememberBearer(bearer);
      token = bearer;
    } catch {
      error = `Pairing failed. Run ${pairCommand} for a fresh code.`;
    } finally {
      pairing = false;
    }
  }

  function expire() {
    identityVerified = false;
    rememberBearer('');
    token = '';
    snapshot = undefined;
    sessionNotice = undefined;
    mode = undefined;
    index = undefined;
    viewSelection = undefined;
    notifications.reset();
    notifyOn = false;
    notifyMessage = '';
    error = `Session ended. Run ${pairCommand} to pair again.`;
  }

  onMount(() => {
    const events = new AbortController();
    const options = { signal: events.signal, capture: true, passive: true };
    function activity(event: Event) {
      const session = token;
      // No activity on load, focus, reconnect, or programmatic clicks.
      if (!session || !event.isTrusted || document.hidden) return;
      // Pointer clicks were already reported on pointerdown. Keep activation
      // without a pointer (e.g. assistive technology).
      if (event instanceof MouseEvent && event.type === 'click' && event.detail) return;
      void recordActivity(session).catch(status => {
        if (!events.signal.aborted && status === 401 && token === session) expire();
      });
    }
    for (const type of ['pointerdown', 'click', 'keydown', 'wheel']) {
      window.addEventListener(type, activity, options);
    }
    return () => events.abort();
  });

  function start(action: Action) {
    notice = '';
    editor = action;
  }

  function saved(receipt: Receipt) {
    const id = 'id' in receipt ? receipt.id : editor?.issue?.id;
    editor = undefined;
    if ('name' in receipt) {
      notice = `Created epic “${receipt.name}”.`;
      refresh++;
    }
    else if (id === selected) refresh++;
    else if (id) location.hash = issueLink(boardRoute, id);
  }

  function sessionSaved(notice: SessionNotice) {
    sessionEditor = undefined;
    sessionNotice = notice;
    refresh++;
    const runId = 'run_id' in notice.receipt ? notice.receipt.run_id : undefined;
    location.hash = issueLink(route, notice.issue, runId);
  }

  $effect(() => {
    const session = token;
    // Reconnect on network transitions, but keep trying loopback even when
    // the browser reports no internet connection.
    void online;
    if (!session) return;
    const controller = new AbortController();
    let timer: number;
    let delay = 500;
    status = 'Connecting';
    async function subscribe() {
      try {
        if (!identityVerified) {
          const principal = await identify(session);
          if (controller.signal.aborted) return;
          actor = principal.kind === 'human' ? principal.actor : '';
          identityVerified = true;
        }
        await follow(session, controller.signal, data => {
          if (controller.signal.aborted) return;
          const failure = notifications.publish(actor, data, () => token === session && identityVerified && notifyOn);
          if (failure) notifyMessage = failure;
          notifyOn = notifications.enabled(actor);
          snapshot = data;
          status = 'Live';
          delay = 500;
        });
      } catch (e) {
        if (!controller.signal.aborted && e === 401) return expire();
      }
      if (!controller.signal.aborted) {
        status = 'Disconnected · retrying';
        timer = window.setTimeout(subscribe, delay);
        delay = Math.min(8000, delay * 2);
      }
    }
    void subscribe();
    return () => { controller.abort(); clearTimeout(timer); };
  });

  function setFilter(key: string, value: string) {
    const params = new URLSearchParams(route);
    if (value) params.set(key, value);
    else params.delete(key);
    if (key === 'repo' && !validEpic(epic, epicsIn(value))) params.delete('epic');
    params.delete('tab');
    params.delete('issue');
    params.delete('run');
    params.delete('graph');
    location.hash = params.toString();
  }

  function pickFilter(key: string, value: string) {
    mode = undefined;
    setFilter(key, value);
  }

  function pickIssue(id: string) {
    mode = undefined;
    location.hash = graphLink(boardRoute, id);
  }

  function preserveFilters(next: SavedFilters[]) {
    try {
      writeFilters(actor, next);
      browserFilters = next;
      return '';
    } catch {
      return 'Could not save changes in this browser.';
    }
  }

  function saveFilters(name: string) {
    if (browserFilters.some(item => item.name === name)) return 'A browser view already has this name.';
    return preserveFilters([...browserFilters, { name, repo, epic, tag, view, search }]);
  }

  function useFilters(filters: SavedFilters) {
    const params = new URLSearchParams();
    for (const key of ['repo', 'epic', 'tag', 'view'] as const) {
      const value = filters[key];
      if (value) params.set(key, value);
    }
    search = filters.search;
    mode = undefined;
    location.hash = params.toString();
  }

  async function showBoard(control: string) {
    mode = undefined;
    if (tab !== 'issues' || selected) {
      returnFocus = control;
      location.hash = graphLink(boardRoute, null);
    } else {
      await tick();
      document.getElementById(control)?.focus();
    }
  }

  function focusSearch() { void showBoard('work-search'); }
  function focusRepository() { void showBoard('work-repo'); }

  function tabLink(next: Tab) {
    const params = new URLSearchParams(route);
    if (next === 'issues') params.delete('tab');
    else params.set('tab', next);
    return '#' + params;
  }

  async function openTab(next: Tab) {
    mode = undefined;
    if (next !== tab) {
      returnFocus = `tab-${next}`;
      location.hash = tabLink(next);
    } else {
      await tick();
      document.getElementById(`tab-${next}`)?.focus();
    }
  }

  async function focusMentions() {
    mode = undefined;
    await tick();
    document.getElementById('mentions')?.focus();
  }

  function openGraph() {
    mode = undefined;
    if (selected) location.hash = graphLink(route, selected, 'incoming');
  }

  function newIssue() {
    mode = undefined;
    start({ kind: 'create' });
  }

  async function toggleNotifications() {
    if (!actor || status !== 'Live' || notifyPending) return;
    if (notifyOn) {
      notifications.disable();
      notifyOn = false;
      notifyMessage = 'Desktop notifications off.';
      return;
    }
    const session = token;
    notifyPending = true;
    const message = await notifications.enable(actor, () => identityVerified && token === session);
    if (token === session) {
      notifyOn = notifications.enabled(actor);
      notifyMessage = message;
    }
    notifyPending = false;
  }

  let returnFocus = '';

  function links() {
    return Array.from(document.querySelectorAll<HTMLAnchorElement>('.row'));
  }

  async function navigate() {
    const previous = selected;
    route = new URLSearchParams(location.hash.slice(1));
    await tick();
    if (returnFocus) {
      document.getElementById(returnFocus)?.focus();
      returnFocus = '';
    } else if (selected) document.getElementById('back')?.focus();
    else if (previous) (links().find(link => link.dataset.id === previous) ?? filter)?.focus();
  }

  function keys(event: KeyboardEvent) {
    if (editing || mode || !snapshot || event.altKey || event.defaultPrevented || event.isComposing) return;
    if (event.target instanceof Element && event.target.closest('dialog')) return;
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
      event.preventDefault();
      mode = 'commands';
      return;
    }
    if (event.ctrlKey || event.metaKey) return;
    const target = event.target instanceof Element ? event.target : null;
    if (target === filter) {
      if (event.key === 'Escape') {
        search = '';
        filter?.blur();
      } else if (['Enter', 'ArrowDown', 'ArrowUp'].includes(event.key)) {
        const visible = links();
        const item = event.key === 'ArrowUp' ? visible.at(-1) : visible[0];
        if (item) {
          event.preventDefault();
          if (event.key === 'Enter') item.click();
          else item.focus();
        }
      }
      return;
    }
    if (target?.closest('input:not([type=checkbox]), select, textarea, [contenteditable]')) return;
    if (tab !== 'issues' && event.key === 'Escape') return;
    if (event.key === 'Escape') {
      if (graph) location.hash = graphLink(route, selected);
      else if (selected) location.hash = issueLink(route, route.has('run') ? selected : null);
      else { search = ''; filter?.focus(); }
      return;
    }
    const command = commands.find(command => command.key?.toLowerCase() === event.key.toLowerCase());
    if (command) {
      event.preventDefault();
      command.run();
      return;
    }
    if (graph || tab !== 'issues') return;
    const direction = ['j', 'ArrowDown'].includes(event.key) ? 1 : ['k', 'ArrowUp'].includes(event.key) ? -1 : 0;
    if (!direction || (selected && event.key.startsWith('Arrow'))) return;
    const list = links();
    const current = list.findIndex(link => selected ? link.dataset.id === selected : link === document.activeElement);
    const next = list[current < 0 ? (direction > 0 ? 0 : list.length - 1) : current + direction];
    if (next) {
      event.preventDefault();
      if (selected) next.click();
      else next.focus();
    }
  }
</script>

<svelte:window onhashchange={navigate} onkeydown={keys} bind:online />
<header>
  <div class="bar">
    <svg width="26" height="26" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true">
      <path d="M6 3v18M12 3v18m0-8 8-8M4 7h10M4 17h10" />
    </svg>
    <b>trk</b> <span class="subtitle">Dashboard</span>
    <span class="status" class:live={token && status === 'Live'} role="status">{token ? status : 'Not paired'}</span>
  </div>
</header>
<main>
  {#snippet pairForm()}
    <form class="pair" onsubmit={connect} autocomplete="off">
      <div class="eyebrow">{tailnet ? 'Tailnet · Private HTTPS' : editing ? 'Local · Draft held in this tab' : 'Local · Private session'}</div>
      <h1>Pair with trk</h1>
      {#if tailnet}
        <p><strong>Pair only on a trusted device.</strong> With a configured user, this grants full dashboard access and can authorize code execution on the tracker host.</p>
      {/if}
      <p>Paste the one-use code from your terminal within 60 seconds. Check that the address matches the printed URL.</p>
      <label>Pairing code <input type="password" required autocomplete="off" bind:value={code} /></label>
      <button disabled={pairing}>{pairing ? 'Pairing…' : 'Open dashboard'}</button>
      {#if error}<p role="alert">{error}</p>{/if}
      <p class="hint">Need a new code? Run <code>{pairCommand}</code> in another terminal.</p>
    </form>
  {/snippet}
  {#if !token}
    {#if !editing}{@render pairForm()}{/if}
  {:else if snapshot}
    <div class="health">
      Queue <strong>{snapshot.queue.status}</strong> · Workers <strong>{snapshot.workers.length}</strong>
      {#each snapshot.workers as worker}<span>{worker.worker.split(':').pop()} · {worker.status} · {worker.occupied}/{worker.slots ?? '–'}</span>{/each}
    </div>
    <nav class="dashboard-tabs" aria-label="Dashboard">
      {#each tabs as [id, label]}
        <a id={`tab-${id}`} href={tabLink(id)} aria-current={tab === id ? 'page' : undefined}>{label}</a>
      {/each}
    </nav>
    {#if tailnet}
      <div class="identity">{actor ? `Tailnet · Full dashboard access as ${actor}` : 'Tailnet · Read only · no human identity configured'}</div>
    {/if}
    {#if tab !== 'issues'}
      <h1>{tab === 'queue' ? 'Queue' : 'Workers'}</h1>
      <div class="automation">
        {#if actor}
          <Automation {tab} {token} {actor} {snapshot} route={boardRoute} {expire} />
        {:else if tab === 'queue'}
          <p>Queue {snapshot.queue.enabled ? 'enabled' : 'disabled'} · {snapshot.queue.status}
            {#if snapshot.queue.runner?.current_issue_id}· checking <a href={issueLink(boardRoute, snapshot.queue.runner.current_issue_id)}>#{snapshot.queue.runner.current_issue_id}</a>{/if}
            {#if snapshot.queue.runner?.next_pass_at}· next pass {timestamp(snapshot.queue.runner.next_pass_at)}{/if}
          </p>
          {#if snapshot.queue.last_failure}<pre>{JSON.stringify(snapshot.queue.last_failure, null, 2)}</pre>{/if}
        {:else}
          {#each snapshot.workers as worker}
            <p><b>{worker.worker}</b> · {worker.intent} · {worker.status} · {worker.occupied}/{worker.slots ?? '–'} slots<br>{worker.next_action}</p>
          {:else}<p>No workers configured.</p>{/each}
        {/if}
      </div>
    {:else}
    <div class="workspace" class:inspecting={selected}>
      <div class="board">
        <div class="heading">
          <h1>Work</h1><span>{rows.length + closed.length} issues</span>
          {#if actor}
            <div class="actions">
              <button class="secondary" onclick={() => start({ kind: 'create_epic' })}>New epic</button>
              <button onclick={() => start({ kind: 'create' })}>New issue</button>
            </div>
          {/if}
        </div>
        {#if !tailnet}
          <div class="identity">{actor ? `Writing as ${actor}` : 'Read only · no human identity configured'}</div>
        {/if}
        {#if notice}<p role="status">{notice}</p>{/if}
        <div class="filters">
          <select id="work-repo" aria-label="Repository" value={repo} onchange={e => setFilter('repo', e.currentTarget.value)}>
            <option value="">All repositories</option><option value="none">No repository</option>
            {#if repo && repo !== 'none' && !snapshot.repositories.some(r => r.id === repo)}<option value={repo}>Unregistered checkout</option>{/if}
            {#each snapshot.repositories as r}<option value={r.id}>{r.primary_root}</option>{/each}
          </select>
          <select aria-label="Epic" value={epic} onchange={e => setFilter('epic', e.currentTarget.value)}>
            <option value="">All epics</option><option value="none">No epic</option>
            {#each epics as name (name)}<option value={':' + name}>{name}</option>{/each}
            {#if epic.startsWith(':') && !epics.includes(epic.slice(1))}<option value={epic}>{epic.slice(1)}</option>{/if}
          </select>
          <select id="work-tag" aria-label="Tag" value={tag} onchange={e => setFilter('tag', e.currentTarget.value)}>
            <option value="">All tags</option><option value="none">Untagged</option>
            {#each tags as name}<option value={':' + name}>{name}</option>{/each}
          </select>
          <input id="work-search" type="search" aria-label="Find issue" placeholder="Find issue  /" bind:this={filter} bind:value={search} />
          <select aria-label="Sort active issues" bind:value={sort} onchange={() => reverse = false}>
            <option value="default">{view ? 'View order' : 'Default order'}</option>
            <option value="priority">Priority</option>
            <option value="updated_at">Updated</option>
            <option value="created_at">Created</option>
            <option value="type">Type</option>
          </select>
          <button class="secondary" disabled={sort === 'default'} aria-pressed={reverse} onclick={() => reverse = !reverse}>Reverse</button>
        </div>
        <nav class="actions work-navigation" aria-label="Work navigation">
          <button class="secondary" onclick={() => mode = 'commands'}>Commands <kbd>Ctrl/⌘ K</kbd></button>
          <button class="secondary" onclick={() => mode = 'epics'}>Epics</button>
          <button class="secondary" onclick={() => mode = 'views'}>Saved views</button>
          <button class="secondary" onclick={() => mode = 'shortcuts'}>Shortcuts</button>
          <button class="secondary" aria-pressed={grouped} onclick={() => grouped = !grouped}>Group by epic</button>
        </nav>
        {#if actor}
          <div class="actions attention-settings">
            <button class="inline" aria-pressed={notifyOn} disabled={notifyPending || status !== 'Live'} onclick={toggleNotifications}>Desktop notifications</button>
            <small role="status">{notifyMessage || (notifyOn ? 'On for this tab' : 'Off · New attention items only')}</small>
          </div>
        {/if}
        {#if view}
          <div class="actions active-view">
            <b>@{view}</b><button class="inline" onclick={() => setFilter('view', '')}>Clear saved view</button>
            {#if viewError}<span role="alert">{viewError}</span><button class="inline" onclick={() => navRetry++}>Retry</button>
            {:else if !viewIds}<span role="status">Reading saved view…</span>{/if}
          </div>
        {/if}
        {#if epic && epicMembers}
          <div class="epic-progress">
            <div class="actions"><b>{epicSummary?.name ?? 'No epic'}</b><span>{epicDone} of {epicMembers.length} done</span>
              {#if epicAbandoned}<span>· {epicAbandoned} abandoned</span>{/if}
              {#if epicSummary?.archived_at}<span>· Archived</span>{/if}
            </div>
            <progress aria-label="Completion" value={epicDone} max={epicMembers.length || 1}></progress>
            <div class="hint">{repo ? 'In this repository scope' : 'Across all repositories'} · independent of text and saved-view filters</div>
          </div>
        {/if}
        {#if needsIndex && navError && !mode && !graph}<p role="alert">{navError} <button class="inline" onclick={() => navRetry++}>Retry</button></p>{/if}
        {#snippet disclosure(key: string, title: string, count: string)}
          <button class="inline fold" aria-expanded={!folded.has(key)}
            onclick={() => folded.has(key) ? folded.delete(key) : folded.add(key)}>
            {title} <span>{count}</span>
          </button>
        {/snippet}
        {#each sections as { group, label, items, buckets } (group)}
          {#snippet issueRows(list: typeof items)}
            {#each list as row (row.id)}
              {@const runId = actor ? row.session?.run_id : undefined}
              <a class="row" href={issueLink(boardRoute, row.id, runId)} data-id={row.id} aria-current={selected === row.id ? 'page' : undefined}>
                <code>#{row.id}</code>
                <div>
                  <b>{row.title}</b>
                  <div class="hint" title={row.repository?.primary_root}>{repository(row.repository)}{row.epic ? ' / ' + row.epic : ''} · {row.type}</div>
                  {#if row.tags.length}<div class="hint">{row.tags.join(' · ')}</div>{/if}
                  {#if row.attention.length}<div class="reason">{row.attention.join(' · ')}</div>{/if}
                  {#if row.waiting}<div>{row.waiting.pending_work}</div>
                  {:else if row.session}<div>{row.session.agent ?? row.session.actor}{row.session.alive === false ? ' · offline' : ''}</div>
                  {:else if group === 'blocked'}<div>Blocked by {row.blocked_by.filter(edge => edge.state !== 'closed' || edge.close_reason !== 'done').map(edge => '#' + edge.id).join(', ')}</div>{/if}
                  {#if runId}<small>Session · {runId.slice(0, 8)} →</small>{/if}
                </div>
                <small>{row.priority}</small>
              </a>
            {/each}
          {/snippet}
          <section class={group}>
            <h2>{@render disclosure(group, label, String(items.length))}</h2>
            {#if !folded.has(group)}
              {#each buckets as [name, bucket] (name)}
                {@const key = group + ':' + (name ?? '')}
                <h3>{@render disclosure(key, name ?? 'No epic', name ? `${bucket.length}/${snapshot.epic_totals[name]}` : String(bucket.length))}</h3>
                {#if !folded.has(key)}{@render issueRows(bucket)}{/if}
              {:else}
                {@render issueRows(items)}
              {/each}
            {/if}
          </section>
        {/each}
        {#if closed.length}
          <section class="closed">
            <h2>Closed <span>{closed.length}</span></h2>
            {#each closed as row (row.id)}
              <a class="row" data-id={row.id} aria-current={selected === row.id ? 'page' : undefined} href={issueLink(boardRoute, row.id)}>
                <code>#{row.id}</code><div><b>{row.title}</b><div class="hint">{repository(snapshot.repositories.find(item => item.id === row.repository_id) ?? null)} · {row.close_reason}</div></div><small>{row.priority}</small>
              </a>
            {/each}
          </section>
        {/if}
        <footer>↑ ↓ or J K to move · Enter to inspect · Esc to return</footer>
      </div>
      <aside>
        {#if selected}
          {#if graph}
            <a id="back" href={graphLink(route, selected)}>← Back to issue</a>
            {#if index}
              {#key selected + ':' + graph}
                <DependencyGraph id={selected} direction={graph} {route} navigation={index} repositories={snapshot.repositories} matches={graphMatch} />
              {/key}
            {:else if navError}<p role="alert">{navError}</p><button onclick={() => navRetry++}>Retry</button>
            {:else}<p role="status">Loading dependency graph…</p>{/if}
          {:else}
            <a id="back" href={graphLink(route, null)}>← Back to work</a>
            {#if nodes?.has(selected) && !graphMatch(selected)}<p class="hint">This issue is outside your current filters.</p>{/if}
            {#key selected}
              <Issue id={selected} {route} {token} {snapshot} {expire} {refresh} {actor} {start}
                {sessionNotice} steer={actor ? action => sessionEditor = action : undefined} />
            {/key}
          {/if}
        {:else}
          <h2>Recent activity</h2>
          {#each snapshot.activity as event (event.seq)}
            <div class="activity">
              {#if event.issue_id}<a href={issueLink(route, event.issue_id)}>#{event.issue_id}</a>{/if}
              <b>{event.op}</b> · {timestamp(event.at)}
              <div class="hint">{event.actor}</div>
            </div>
          {:else}<p>No activity yet.</p>{/each}
        {/if}
      </aside>
    </div>
    {/if}
  {:else}<p>{status === 'Connecting' ? 'Reading this installation…' : `Waiting for the server. If it restarted, run ${pairCommand} again.`}</p>{/if}
  {#if editor}
    <Editor action={editor} {token} {actor} {expire} {saved} {pairForm}
      repositories={snapshot?.repositories ?? []} cancel={() => editor = undefined} />
  {:else if sessionEditor}
    <SessionEditor action={sessionEditor} {token} {actor} {expire} {pairForm}
      saved={sessionSaved} cancel={() => sessionEditor = undefined} />
  {/if}
  {#if mode && snapshot && !editing}
    {#key mode}
      <Navigator {mode} {commands} {index} error={navError} retry={() => navRetry++} close={() => mode = undefined}
        {pickIssue} pickEpic={name => pickFilter('epic', ':' + name)} pickView={name => pickFilter('view', name)}
        browserViews={browserFilters} save={actor ? saveFilters : undefined} use={useFilters}
        remove={name => preserveFilters(browserFilters.filter(item => item.name !== name))} />
    {/key}
  {/if}
</main>
