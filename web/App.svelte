<script lang="ts">
  import { tick } from 'svelte';
  import { follow, identify, pair } from './api';
  import { groups, issueLink, repository, timestamp, type Receipt, type SessionAction, type SessionNotice, type Snapshot } from './model';
  import type { Action } from './operations';
  import Editor from './Editor.svelte';
  import Issue from './Issue.svelte';
  import SessionEditor from './SessionEditor.svelte';
  import Automation from './Automation.svelte';

  const tailnet = location.protocol === 'https:';
  const pairCommand = tailnet ? 'trk dashboard --tailscale --no-open' : 'trk dashboard --no-open';
  const sessionKey = 'trk.dashboard.bearer';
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
  let automationOpen = $state(false);
  let status = $state('Connecting');
  let online = $state(navigator.onLine);
  let search = $state('');
  let filter = $state<HTMLInputElement>();
  let route = $state.raw(new URLSearchParams(location.hash.slice(1)));
  const selected = $derived(route.get('issue'));
  const repo = $derived(route.get('repo') ?? '');
  const allEpics = $derived(Object.keys(snapshot?.epic_totals ?? {}).sort());
  const epics = $derived(epicsIn(repo));
  const epic = $derived.by(() => {
    const requested = route.get('epic') ?? '';
    return validEpic(requested, epics) ? requested : '';
  });
  const rows = $derived.by(() => {
    const text = search.trim().toLowerCase().replace(/^#/, '');
    return snapshot?.issues.filter(row =>
      (!repo || (row.repository?.id ?? 'none') === repo) &&
      (!epic || (row.epic ? `:${row.epic}` : 'none') === epic) &&
      (!text || row.id.includes(text) || row.title.toLowerCase().includes(text))) ?? [];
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
    error = `Session ended. Run ${pairCommand} to pair again.`;
  }

  function start(action: Action) {
    notice = '';
    editor = action;
  }

  function saved(receipt: Receipt) {
    const id = 'id' in receipt ? receipt.id : editor?.issue?.id;
    editor = undefined;
    if ('name' in receipt) notice = `Created epic “${receipt.name}”.`;
    else if (id === selected) refresh++;
    else if (id) location.hash = issueLink(route, id);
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
    params.delete('issue');
    params.delete('run');
    location.hash = params.toString();
  }

  function links() {
    return Array.from(document.querySelectorAll<HTMLAnchorElement>('.row'));
  }

  async function navigate() {
    const previous = selected;
    route = new URLSearchParams(location.hash.slice(1));
    await tick();
    if (selected) document.getElementById('back')?.focus();
    else if (previous) (links().find(link => link.dataset.id === previous) ?? filter)?.focus();
  }

  function keys(event: KeyboardEvent) {
    if (editing || !snapshot || event.altKey || event.ctrlKey || event.metaKey) return;
    if (event.target instanceof Element && event.target.closest('.health')) return;
    if (event.key === 'Escape') {
      if (selected) location.hash = issueLink(route, route.has('run') ? selected : null);
      else { search = ''; filter?.blur(); }
      return;
    }
    if (event.target instanceof HTMLInputElement || event.target instanceof HTMLSelectElement) return;
    if (event.key === '/' && !selected) {
      event.preventDefault();
      filter?.focus();
    }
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
    <details class="health" bind:open={automationOpen}>
      <summary>Queue <strong>{snapshot.queue.status}</strong> · Workers <strong>{snapshot.workers.length}</strong>
        {#each snapshot.workers as worker}<span>{worker.worker.split(':').pop()} · {worker.status} · {worker.occupied}/{worker.slots ?? '–'}</span>{/each}
      </summary>
      {#if automationOpen && actor}
        <Automation {token} {actor} {snapshot} {route} {expire} />
      {:else if !actor}
      <p>Queue {snapshot.queue.enabled ? 'enabled' : 'disabled'} · {snapshot.queue.status}
        {#if snapshot.queue.runner?.current_issue_id}· checking <a href={issueLink(route, snapshot.queue.runner.current_issue_id)}>#{snapshot.queue.runner.current_issue_id}</a>{/if}
        {#if snapshot.queue.runner?.next_pass_at}· next pass {timestamp(snapshot.queue.runner.next_pass_at)}{/if}
      </p>
      {#if snapshot.queue.last_failure}<pre>{JSON.stringify(snapshot.queue.last_failure, null, 2)}</pre>{/if}
      {#each snapshot.workers as worker}
        <p><b>{worker.worker}</b> · {worker.intent} · {worker.status} · {worker.occupied}/{worker.slots ?? '–'} slots<br>{worker.next_action}</p>
      {:else}<p>No workers configured.</p>{/each}
      {/if}
    </details>
    {#if tailnet}
      <div class="identity">{actor ? `Tailnet · Full dashboard access as ${actor}` : 'Tailnet · Read only · no human identity configured'}</div>
    {/if}
    <div class="workspace" class:inspecting={selected}>
      <div class="board">
        <div class="heading">
          <h1>Work</h1><span>{rows.length} issues</span>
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
          <select aria-label="Repository" value={repo} onchange={e => setFilter('repo', e.currentTarget.value)}>
            <option value="">All repositories</option><option value="none">No repository</option>
            {#if repo && repo !== 'none' && !snapshot.repositories.some(r => r.id === repo)}<option value={repo}>Unregistered checkout</option>{/if}
            {#each snapshot.repositories as r}<option value={r.id}>{r.primary_root}</option>{/each}
          </select>
          <select aria-label="Epic" value={epic} onchange={e => setFilter('epic', e.currentTarget.value)}>
            <option value="">All epics</option><option value="none">No epic</option>
            {#each epics as name (name)}<option value={':' + name}>{name}</option>{/each}
          </select>
          <input type="search" aria-label="Find issue" placeholder="Find issue  /" bind:this={filter} bind:value={search} />
        </div>
        {#each groups as [group, label]}
          {@const items = rows.filter(row => row.group === group)}
          <section class={group}>
            <h2>{label} <span>{items.length}</span></h2>
            {#each items as row (row.id)}
              {@const runId = actor ? row.session?.run_id : undefined}
              <a class="row" href={issueLink(route, row.id, runId)} data-id={row.id} aria-current={selected === row.id ? 'page' : undefined}>
                <code>#{row.id}</code>
                <div>
                  <b>{row.title}</b>
                  <div class="hint" title={row.repository?.primary_root}>{repository(row.repository)}{row.epic ? ' / ' + row.epic : ''} · {row.type}</div>
                  {#if row.attention.length}<div class="reason">{row.attention.join(' · ')}</div>{/if}
                  {#if row.waiting}<div>{row.waiting.pending_work}</div>
                  {:else if row.session}<div>{row.session.agent ?? row.session.actor}{row.session.alive === false ? ' · offline' : ''}</div>
                  {:else if group === 'blocked'}<div>Blocked by {row.blocked_by.filter(edge => edge.state !== 'closed' || edge.close_reason !== 'done').map(edge => '#' + edge.id).join(', ')}</div>{/if}
                  {#if runId}<small>Session · {runId.slice(0, 8)} →</small>{/if}
                </div>
                <small>{row.priority}</small>
              </a>
            {/each}
          </section>
        {/each}
        <footer>↑ ↓ or J K to move · Enter to inspect · Esc to return</footer>
      </div>
      <aside>
        {#if selected}
          <a id="back" href={issueLink(route, null)}>← Back to work</a>
          {#key selected}
            <Issue id={selected} {route} {token} {snapshot} {expire} {refresh} {actor} {start}
              {sessionNotice} steer={actor ? action => sessionEditor = action : undefined} />
          {/key}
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
  {:else}<p>{status === 'Connecting' ? 'Reading this installation…' : `Waiting for the server. If it restarted, run ${pairCommand} again.`}</p>{/if}
  {#if editor}
    <Editor action={editor} {token} {actor} {expire} {saved} {pairForm}
      repositories={snapshot?.repositories ?? []} cancel={() => editor = undefined} />
  {:else if sessionEditor}
    <SessionEditor action={sessionEditor} {token} {actor} {expire} {pairForm}
      saved={sessionSaved} cancel={() => sessionEditor = undefined} />
  {/if}
</main>
