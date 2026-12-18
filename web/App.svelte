<script lang="ts">
  import { SvelteSet } from 'svelte/reactivity';
  import { onMount, tick } from 'svelte';
  import { follow, identify, navigation, pair, recordActivity, savedView } from './api';
  import { attentionNotifications } from './attention';
  import { graphLink, type Direction } from './graph';
  import { changeFacet, facets, includesClosed, inScope, matches, replaceValues, selections, type Facet } from './filters';
  import Filters from './Filters.svelte';
  import Help from './Help.svelte';
  import { groups, issueLink, repository, timestamp, type GraphIssue, type Navigation, type Receipt, type Row, type SessionAction, type SessionNotice, type Snapshot } from './model';
  import type { Action } from './operations';
  import Editor from './Editor.svelte';
  import Issue from './Issue.svelte';
  import SessionEditor from './SessionEditor.svelte';
  import Automation from './Automation.svelte';
  import Queue from './Queue.svelte';
  import DependencyGraph from './DependencyGraph.svelte';
  import Navigator, { type Command, type Mode } from './Navigator.svelte';
  import { readFilters, writeFilters, type SavedFilters } from './saved-filters';
  import Meta from './Meta.svelte';

  const tailnet = location.protocol === 'https:';
  const pairCommand = tailnet ? 'trk dashboard --tailscale --no-open' : 'trk dashboard --no-open';
  const sessionKey = 'trk.dashboard.bearer';
  const tabs = [['issues', 'Issues'], ['epics', 'Epics'], ['queue', 'Queue'], ['workers', 'Workers']] as const;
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
  const runningWorkers = $derived.by(() => {
    let count = 0;
    for (const worker of snapshot?.workers ?? []) {
      if (worker.status === 'running') count++;
    }
    return count;
  });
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
  let showArchived = $state(false);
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
    return value === 'epics' || value === 'queue' || value === 'workers' ? value : 'issues';
  });
  const selected = $derived(tab === 'issues' ? route.get('issue') : null);
  let expanded = $state<Facet>();
  const filters = $derived(selections(route));
  const view = $derived(route.get('view') ?? '');
  const showClosed = $derived(includesClosed(filters, view));
  const needHistory = $derived(showClosed || expanded === 'status' || (expanded === 'epic' && !filters.status.length));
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
  const needsIndex = $derived(Boolean(tab === 'epics' || (mode && mode !== 'shortcuts') || graph || filters.epic.length || view || needHistory));
  const activeByEpic = $derived.by(() => {
    const counts = new Map<string, number>();
    for (const issue of index?.issues ?? []) {
      if (issue.epic && issue.state !== 'closed') counts.set(issue.epic, (counts.get(issue.epic) ?? 0) + 1);
    }
    return counts;
  });
  const visibleEpics = $derived(showArchived ? index?.epics : index?.epics.filter(epic => !epic.archived_at));
  const nodes = $derived(index ? new Map(index.issues.map(issue => [issue.id, issue])) : undefined);
  const gatePhases = $derived(new Map(snapshot?.queue.scheduler.checks.map(check => [check.wait_id, check.phase])));
  const viewIds = $derived(viewSelection?.name === view ? viewSelection.ids : undefined);
  const viewSet = $derived(viewIds ? new Set(viewIds) : undefined);
  const folded = $derived(search || view || facets.some(([key]) => filters[key].length) ? filteredFolds : boardFolds);
  const candidates = $derived.by(() => {
    if (!snapshot) return [];
    if (!view) return snapshot.issues;
    if (!viewIds) return [];
    const open = new Map(snapshot.issues.map(issue => [issue.id, issue]));
    return viewIds.flatMap(id => open.get(id) ?? []);
  });
  const history = $derived.by(() => {
    if (!needHistory) return [];
    if (!index) return undefined;
    if (!view) return index.issues.filter(issue => issue.state === 'closed');
    return viewIds?.flatMap(id => {
      const node = nodes?.get(id);
      return node?.state === 'closed' ? node : [];
    });
  });
  const rows = $derived(candidates.filter(issue => matches(issue, filters, search, view)));
  const closed = $derived(showClosed ? history?.filter(issue => matches(issue, filters, search, view)) ?? [] : []);
  const epicSummary = $derived(filters.epic.length === 1 ? index?.epics.find(item => ':' + item.name === filters.epic[0]) : undefined);
  const epicMembers = $derived(filters.epic.length ? index?.issues.filter(issue => inScope(issue, filters)) : undefined);
  const epicDone = $derived(epicMembers?.filter(issue => issue.state === 'closed' && issue.close_reason === 'done').length ?? 0);
  const epicAbandoned = $derived(epicMembers?.filter(issue => issue.state === 'closed' && issue.close_reason === 'abandoned').length ?? 0);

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
      { label: 'Open Epics', run: () => openTab('epics') },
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

  function graphMatch(id: string) {
    const issue = nodes?.get(id);
    return !!issue && (!viewSet || viewSet.has(id)) && matches(issue, filters, search, view);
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
    const kind = editor?.kind;
    editor = undefined;
    if ('name' in receipt) {
      const verb = kind === 'archive_epic' ? 'Archived' : kind === 'edit_epic' ? 'Updated' : 'Created';
      notice = `${verb} epic “${receipt.name}”.`;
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

  function applyFilters(params: URLSearchParams) {
    params.delete('tab');
    params.delete('issue');
    params.delete('run');
    params.delete('graph');
    // A second checkbox can change before the browser dispatches hashchange.
    route = params;
    location.hash = params.toString();
  }

  function change(key: Facet, values: string[]) {
    if (snapshot) applyFilters(changeFacet(snapshot, route, key, values));
  }

  function setFilter(key: 'epic' | 'view', value: string) {
    const params = new URLSearchParams(route);
    if (value) params.set(key, value);
    else params.delete(key);
    applyFilters(params);
  }

  function pickFilter(key: 'epic' | 'view', value: string) {
    mode = undefined;
    expanded = undefined;
    setFilter(key, value);
  }

  function reset() {
    search = '';
    expanded = undefined;
    location.hash = '';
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
    return preserveFilters([...browserFilters, { name, ...filters, view, search }]);
  }

  function useFilters(filters: SavedFilters) {
    const params = new URLSearchParams();
    for (const [key] of facets) replaceValues(params, key, filters[key]);
    if (filters.view) params.set('view', filters.view);
    expanded = undefined;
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

  function epicLink(name: string) {
    return '#' + new URLSearchParams({ epic: ':' + name });
  }

  function followEpic(event: MouseEvent) {
    // Leave modifier-clicks and the link's native history behavior intact.
    if (event.defaultPrevented || event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    search = '';
    expanded = undefined;
    filteredFolds.clear();
    returnFocus = 'work-heading';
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
    (document.getElementById('mentions') ?? document.getElementById('issue-title') ?? document.getElementById('back'))?.focus();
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
      notifyMessage = '';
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
    const hash = location.hash.slice(1);
    if (hash !== route.toString()) route = new URLSearchParams(hash);
    await tick();
    if (returnFocus) {
      document.getElementById(returnFocus)?.focus();
      returnFocus = '';
    } else if (tab === 'queue' && previous) {
      const gate = Array.from(document.querySelectorAll<HTMLElement>('.gate-row')).find(row => row.dataset.id === previous);
      (gate?.querySelector('a') ?? document.getElementById('tab-queue'))?.focus();
    } else if (selected) document.getElementById('back')?.focus();
    else if (previous && !expanded) (links().find(link => link.dataset.id === previous) ?? filter)?.focus();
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
    if (target?.closest('#facet-panel')) {
      if (event.key === 'Escape') {
        event.preventDefault();
        document.getElementById('work-' + expanded)?.focus();
        expanded = undefined;
      }
      return;
    }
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
    <nav class="dashboard-tabs" aria-label="Dashboard">
      {#each tabs as [id, label]}
        <a id={`tab-${id}`} href={tabLink(id)} aria-current={tab === id ? 'page' : undefined}
          aria-label={id === 'queue' || id === 'workers' ? label : undefined}
          aria-describedby={id === 'queue' || id === 'workers' ? `tab-${id}-status` : undefined}>
          {label}
          {#if id === 'queue'}
            <span class="tab-badge">{snapshot.queue.status}</span>
            <span id="tab-queue-status" hidden>Queue status: {snapshot.queue.status}</span>
          {:else if id === 'workers'}
            <span class="tab-badge">{runningWorkers}</span>
            <span id="tab-workers-status" hidden>Running workers: {runningWorkers}</span>
          {/if}
        </a>
      {/each}
    </nav>
    {#if tailnet}
      <div class="identity">{actor ? `Tailnet · Full dashboard access as ${actor}` : 'Tailnet · Read only · no human identity configured'}</div>
    {/if}
    {#if tab === 'epics'}
      <div class="heading">
        <Help text="Active counts cover all repositories and independent work, excluding closed issues.">
          {#snippet children(description, trigger)}
            <!-- svelte-ignore a11y_no_noninteractive_tabindex (The heading is the keyboard trigger for active-count help.) -->
            <h1 {@attach trigger} tabindex="0" aria-describedby={description}>Epics</h1>
          {/snippet}
        </Help>
        <div class="actions">
          <label class="show-archived"><input type="checkbox" bind:checked={showArchived} /> Show archived</label>
          {#if actor}<button onclick={() => start({ kind: 'create_epic' })}>New epic</button>{/if}
        </div>
      </div>
      {#if notice}<p role="status">{notice}</p>{/if}
      {#if navError}
        <p role="alert">{navError} <button class="inline" onclick={() => navRetry++}>Retry</button></p>
      {/if}
      {#if visibleEpics}
        {#if visibleEpics.length}
          <ul class="epic-list" aria-label="Epics">
            {#each visibleEpics as epic (epic.name)}
              <li>
                <div class="actions">
                  <a href={epicLink(epic.name)} onclick={followEpic}><Meta kind="epic" value={epic.name} /></a>
                  {#if epic.archived_at}<span class="epic-archived">Archived</span>{/if}
                </div>
                <div class="epic-counts">{epic.issue_count} total · {activeByEpic.get(epic.name) ?? 0} active</div>
                {#if actor}
                  <div class="actions epic-actions">
                    <button class="secondary" aria-label={`Edit epic ${epic.name}`} onclick={() => start({ kind: 'edit_epic', epic })}>Edit</button>
                    {#if !epic.archived_at}
                      <button class="secondary" aria-label={`Archive epic ${epic.name}`} onclick={() => start({ kind: 'archive_epic', epic })}>Archive</button>
                    {/if}
                  </div>
                {/if}
                {#if epic.description}<p class="hint">{epic.description}</p>{/if}
              </li>
            {/each}
          </ul>
        {:else}
          <p role="status">{showArchived ? 'No epics.' : 'No unarchived epics.'}</p>
        {/if}
      {:else if !navError}
        <p role="status">Loading epics…</p>
      {/if}
    {:else if tab !== 'issues'}
      {#if tab === 'workers'}<h1>Workers</h1>{/if}
      <div class="automation">
        {#if actor}
          <Automation {tab} {token} {actor} {snapshot} route={boardRoute} {expire} live={status === 'Live'} />
        {:else if tab === 'queue'}
          <article aria-label="Waiting queue">
            <Queue {snapshot} route={boardRoute} live={status === 'Live'} />
            {#if snapshot.queue.runner?.next_pass_at}<p>Next pass {timestamp(snapshot.queue.runner.next_pass_at)}</p>{/if}
          </article>
          {#if snapshot.queue.last_failure}<pre>{JSON.stringify(snapshot.queue.last_failure, null, 2)}</pre>{/if}
        {:else}
          {#each snapshot.workers as worker}
            <p><b class="machine">{worker.worker}</b> · {worker.intent} · {worker.status} ·
              <Help text="Waiting sessions retain their slots.">
                {#snippet children(description, trigger)}
                  <!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users can read the slot help on the label.) -->
                  <span {@attach trigger} tabindex="0" aria-describedby={description}>{worker.occupied}/{worker.slots ?? '–'} slots</span>
                {/snippet}
              </Help><br>{worker.next_action}</p>
          {:else}<p>No workers configured.</p>{/each}
        {/if}
      </div>
    {:else}
    <div class="workspace" class:inspecting={selected}>
      <div class="board">
        <div class="heading">
          <h1 id="work-heading" tabindex="-1">Work</h1><span aria-live="polite">{rows.length + closed.length} issues</span>
          {#if actor}
            <div class="actions">
              <button onclick={() => start({ kind: 'create' })}>New issue</button>
            </div>
          {/if}
        </div>
        {#if !tailnet}
          <div class="identity">{actor ? `Writing as ${actor}` : 'Read only · no human identity configured'}</div>
        {/if}
        <div class="filters">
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
        <Filters {snapshot} rows={candidates} {history} {filters} {search} {view} bind:expanded {change} {reset} />
        <nav class="actions work-navigation" aria-label="Work navigation">
          <button class="secondary" onclick={() => mode = 'commands'}>Commands <kbd>Ctrl/⌘ K</kbd></button>
          <button class="secondary" onclick={() => mode = 'views'}>Saved views</button>
          <button class="secondary" onclick={() => mode = 'shortcuts'}>Shortcuts</button>
          <button class="secondary" aria-pressed={grouped} onclick={() => grouped = !grouped}>Group by epic</button>
        </nav>
        {#if actor}
          <div class="actions attention-settings">
            <Help text="New attention items only.">
              {#snippet children(description, trigger)}
                <button {@attach trigger} class="inline" aria-pressed={notifyOn} aria-describedby={description} disabled={notifyPending || status !== 'Live'} onclick={toggleNotifications}>Desktop notifications</button>
              {/snippet}
            </Help>
            <small role="status">
              {notifyOn ? 'On for this tab' : 'Off for this tab'}
              {#if notifyMessage}<span class="reason"> · {notifyMessage}</span>{/if}
            </small>
          </div>
        {/if}
        {#if view}
          <div class="actions active-view">
            <b class="machine">@{view}</b><button class="inline" aria-label="Clear saved view" onclick={() => setFilter('view', '')}>Clear</button>
            {#if viewError}<span role="alert">{viewError}</span><button class="inline" onclick={() => navRetry++}>Retry</button>
            {:else if !viewIds}<span role="status">Reading saved view…</span>{/if}
          </div>
        {/if}
        {#if epicMembers}
          <div class="epic-progress">
            <div class="actions">
              {#if filters.epic.length > 1}<b>{filters.epic.length} selections</b>
              {:else if epicSummary}<Meta kind="epic" value={epicSummary.name} />
              {:else}<b>No epic</b>{/if}
              <Help text={`${filters.repo.length ? 'In this repository scope' : 'Across all repositories and independent work'} · independent of other filters.`}>
                {#snippet children(description, trigger)}
                  <!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users can read the scope help on the label.) -->
                  <span {@attach trigger} tabindex="0" aria-describedby={description}>{epicDone} of {epicMembers.length} done</span>
                {/snippet}
              </Help>
              {#if epicAbandoned}<span>· {epicAbandoned} abandoned</span>{/if}
              {#if epicSummary?.archived_at}<span>· Archived</span>{/if}
            </div>
            <progress aria-label="Completion" value={epicDone} max={epicMembers.length || 1}></progress>
          </div>
        {/if}
        {#if needsIndex && navError && !mode && !graph}<p role="alert">{navError} <button class="inline" onclick={() => navRetry++}>Retry</button></p>{/if}
        {#if !rows.length && !closed.length && (!view || viewIds) && (!showClosed || history)}
          <p role="status">No matching issues.</p>
        {/if}
        {#snippet disclosure(key: string, title: string, count: string, epic = false)}
          <button class="inline fold" aria-expanded={!folded.has(key)}
            onclick={() => folded.has(key) ? folded.delete(key) : folded.add(key)}>
            {#if epic}<Meta kind="epic" value={title} />{:else}{title}{/if} <span>{count}</span>
          </button>
        {/snippet}
        {#snippet issueRow(row: Row | GraphIssue, blocked = false)}
          {@const active = 'session' in row ? row : undefined}
          {@const repo = 'repository' in row ? row.repository : snapshot?.repositories.find(item => item.id === row.repository_id) ?? null}
          {@const runId = actor ? active?.session?.run_id : undefined}
          {@const phase = active?.waiting?.gate ? gatePhases.get(active.waiting.wait_id) ?? active.waiting.phase : undefined}
          <div class="issue-entry">
            <a class="row" href={issueLink(boardRoute, row.id, runId)} data-id={row.id} aria-current={selected === row.id ? 'page' : undefined}>
              <div class="issue-heading">
                <Meta kind="priority" value={row.priority} />
                <Meta kind="id" value={row.id} />
                <b class="issue-title">{row.title}</b>
                <Meta kind="state" value={row.state} closeReason={row.close_reason} />
              </div>
              <div class="row-meta">
                <div class="metadata">
                  <Meta kind="type" value={row.type} />
                  {#each row.tags as tag}<Meta kind="tag" value={tag} />{/each}
                  {#if row.epic}<Meta kind="epic" value={row.epic} />{/if}
                  <Meta kind="repo" value={repository(repo)} title={repo?.primary_root} />
                </div>
                {#if active?.attention.length}<div class="reason">{active.attention.join(' · ')}</div>{/if}
                {#if active?.waiting}
                  <div class="metadata">
                    <Meta kind="gate" value={active.waiting.gate} />
                    {#if phase}<span class="quiet">{phase}</span>{/if}
                  </div>
                  <div class="quiet">{active.waiting.pending_work}</div>
                {:else if active?.session}
                  <div class="quiet">{active.session.agent ?? active.session.actor}{active.session.alive === false ? ' · offline' : ''}</div>
                {/if}
                {#if runId}<div class="quiet">Session · <code>{runId.slice(0, 8)}</code> →</div>{/if}
              </div>
            </a>
            {#if blocked && active}
              <div class="metadata row-meta row-blockers">
                <Meta kind="blocker" />
                {#each active.blocked_by.filter(edge => edge.state !== 'closed' || edge.close_reason !== 'done') as edge (edge.id)}
                  <a href={issueLink(boardRoute, edge.id)} aria-label={'#' + edge.id}><Meta kind="id" value={edge.id} /></a>
                {/each}
              </div>
            {/if}
          </div>
        {/snippet}
        {#each sections as { group, label, items, buckets } (group)}
          {#snippet issueRows(list: typeof items)}
            {#each list as row (row.id)}{@render issueRow(row, group === 'blocked')}{/each}
          {/snippet}
          <section class={group}>
            <h2>{@render disclosure(group, label, String(items.length))}</h2>
            {#if !folded.has(group)}
              {#each buckets as [name, bucket] (name)}
                {@const key = group + ':' + (name ?? '')}
                <h3>{@render disclosure(key, name ?? 'No epic', name ? `${bucket.length}/${snapshot.epic_totals[name]}` : String(bucket.length), !!name)}</h3>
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
            {#each closed as row (row.id)}{@render issueRow(row)}{/each}
          </section>
        {/if}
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
              <Issue id={selected} {route} {token} {snapshot} {expire} {refresh} {actor} {start} live={status === 'Live'}
                {sessionNotice} steer={actor ? action => sessionEditor = action : undefined} />
            {/key}
          {/if}
        {:else}
          <h2>Recent activity</h2>
          {#each snapshot.activity as event (event.seq)}
            <div class="activity">
              {#if event.issue_id}<a href={issueLink(route, event.issue_id)} aria-label={'#' + event.issue_id}><Meta kind="id" value={event.issue_id} /></a>{/if}
              <b>{event.op}</b> · <time class="quiet" datetime={event.at}>{timestamp(event.at)}</time>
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
      repositories={snapshot?.repositories ?? []} reloadEpics={() => navRetry++} cancel={() => editor = undefined} />
  {:else if sessionEditor}
    <SessionEditor action={sessionEditor} {token} {actor} {expire} {pairForm}
      saved={sessionSaved} cancel={() => sessionEditor = undefined} />
  {/if}
  {#if mode && snapshot && !editing}
    {#key mode}
      <Navigator {mode} {commands} {index} repositories={snapshot.repositories} error={navError} retry={() => navRetry++} close={() => mode = undefined}
        {pickIssue} pickEpic={name => pickFilter('epic', ':' + name)} pickView={name => pickFilter('view', name)}
        browserViews={browserFilters} save={actor ? saveFilters : undefined} use={useFilters}
        remove={name => preserveFilters(browserFilters.filter(item => item.name !== name))} />
    {/key}
  {/if}
</main>
