<script lang="ts">
  import { automation, control, Rejection, supervisorLog } from './api';
  import { issueLink, timestamp, type Automation, type Failure, type Snapshot, type Worker } from './model';

  let { tab, token, actor, route, snapshot, expire }: {
    tab: 'queue' | 'workers'; token: string; actor: string; route: URLSearchParams; snapshot: Snapshot; expire: () => void;
  } = $props();
  const titles = { start_queue: 'Start queue', stop_queue: 'Stop queue', start_worker: 'Start worker', pause_worker: 'Pause worker', bind_worker: 'Bind destination' };
  type Kind = keyof typeof titles;
  let data = $state.raw<Automation>();
  let refresh = $state(0);
  let failed = $state(false);
  let logs = $state<string>();
  let reading = $state(false);
  let dialog: HTMLDialogElement;
  let review = $state.raw<{ kind: Kind; revision: string; worker?: Worker }>();
  let profile = $state('');
  let session = $state('');
  let busy = $state(false);
  let notice = $state('');
  let error = $state('');
  let pending = $state.raw<{ body: string; key: string }>();

  $effect(() => {
    void snapshot;
    void refresh;
    const controller = new AbortController();
    automation(token, controller.signal).then(value => {
      if (controller.signal.aborted) return;
      data = value;
      failed = false;
    }).catch(e => {
      if (controller.signal.aborted) return;
      if (e === 401) expire();
      else failed = true;
    });
    return () => controller.abort();
  });

  async function readLog() {
    reading = true;
    try { logs = (await supervisorLog(token)) || 'No supervisor output yet.'; }
    catch (e) {
      if (e === 401) expire();
      else logs = 'Cannot read the supervisor log. Check permissions on this host.';
    } finally { reading = false; }
  }

  function open(kind: Kind, worker?: Worker) {
    review = { kind, worker, revision: worker?.revision ?? data!.revision };
    session = profile = error = notice = '';
    pending = undefined;
    dialog.showModal();
  }

  async function confirm(event: SubmitEvent) {
    event.preventDefault();
    if (!review || busy) return;
    busy = true;
    error = '';
    const { kind, revision, worker } = review;
    const args = kind === 'bind_worker' ? { worker: worker!.worker, profile, session_id: session.trim() }
      : worker ? { worker: worker.worker } : {};
    pending ??= { body: JSON.stringify({ confirmed: true, revision, control: { [kind]: args } }), key: crypto.randomUUID() };
    try {
      const result = await control(token, pending.body, pending.key);
      notice = `${worker?.worker ?? 'Queue'}: ${result.outcome}.`;
      if (result.outcome === 'remote') notice += ' Remote runners were not signalled.';
      if (result.outcome === 'timeout') notice += ' Intent disabled. Check the runner before restarting.';
      dialog.close();
    } catch (e) {
      if (e instanceof Rejection && e.status === 401) return expire();
      if (e instanceof Rejection && e.status < 500) {
        notice = e.message === 'stale_issue' ? 'Automation changed. Review the latest state before confirming again.'
          : e.message === 'outcome_unknown' ? 'Outcome unknown. Inspect intent, liveness and logs before acting again.'
          : `${titles[kind]} refused (${e.message}). Check permissions, worker configuration and the selected launcher. For Rex, pause and bind a live session first.`;
        dialog.close();
      } else error = 'No receipt. Check the current state or retry this same request.';
    } finally { busy = false; refresh++; }
  }
</script>

{#snippet failure(item: Failure | null, retrying: boolean)}
  {#if item}
    <p class="warning">Last failure · {timestamp(item.at)} · {item.message}
      {#if item.exit != null} · exit {item.exit}{/if}{#if item.signal != null} · signal {item.signal}{/if}
      {#if retrying && item.next_retry_at}<br>Retrying at {timestamp(item.next_retry_at)} after {item.consecutive_failures} failures. Check the supervisor log.{/if}
    </p>
  {/if}
{/snippet}

<div class="relation">
  <span>Installation-wide · {actor}</span>
  <div class="actions">
    <button class="inline" onclick={() => refresh++}>Refresh automation</button>
    <button class="inline" disabled={reading} onclick={readLog}>{logs === undefined ? 'Supervisor log' : 'Refresh log'}</button>
    {#if logs !== undefined}<button class="inline" onclick={() => logs = undefined}>Hide log</button>{/if}
  </div>
</div>
{#if logs !== undefined}<small>Queue and workers · latest 32 KiB</small><pre>{logs}</pre>{/if}
{#if notice}<p role="status">{notice}</p>{/if}
{#if failed}<p role="alert">Could not refresh automation. Check the connection and refresh.</p>
{:else if data}
  {#if tab === 'queue'}
    {@const q = data.queue}
    <article aria-label="Waiting queue">
      <div class="relation"><h2>Waiting queue</h2><span class="pill">{q.enabled ? 'enabled' : 'disabled'} · {q.status}</span></div>
      {#if q.set_at}<small>{q.set_by} · {timestamp(q.set_at)}</small>{/if}
      <p>Runner: {q.runner ? `${q.runner.host ?? 'unknown'} · PID ${q.runner.pid}` : 'none'}<br>Supervisor: {q.supervisor ? `${q.supervisor.host} · PID ${q.supervisor.pid}` : 'none'}</p>
      {#if q.status === 'down'}<p class="warning">Enabled but down. The local server resumes checks on startup. Check server status and the supervisor log.</p>{/if}
      {#if q.runner?.current_issue_id}<p>Checking <a href={issueLink(route, q.runner.current_issue_id)}>#{q.runner.current_issue_id}</a>{q.runner.current_started_at ? ` since ${timestamp(q.runner.current_started_at)}` : ''}</p>{/if}
      <p>Pause {data.pause} · automatic cleanup {data.no_gc ? 'off' : 'on'}
        {#if q.runner?.last_pass_finished_at}<br>Last pass {timestamp(q.runner.last_pass_finished_at)}{/if}
        {#if q.runner?.next_pass_at}<br>Next pass {timestamp(q.runner.next_pass_at)}{/if}
      </p>
      {@render failure(q.last_failure, q.status === 'restarting')}
      <div class="actions">
        {#if !q.enabled || q.status === 'down'}<button onclick={() => open('start_queue')}>Start queue</button>{/if}
        {#if q.enabled || q.runner}<button class="secondary" onclick={() => open('stop_queue')}>Stop queue</button>{/if}
      </div>
      <h3>Serial schedule</h3>
      {#each data.schedule as check (check.wait_id)}
        <div class="module">
          <a href={issueLink(route, check.issue)}>#{check.issue} {check.title}</a>
          <div>{check.gate} · <b>{check.phase}</b>{check.position ? ` #${check.position}` : ''}</div>
          {#if check.started_at}Started {timestamp(check.started_at)}{:else if check.next_run_at}Due {timestamp(check.next_run_at)}{/if}
          {#if check.eta_at && !check.started_at} · ETA {timestamp(check.eta_at)}{/if}
          <small>Interval {check.interval_seconds}s · timeout {check.timeout_ms / 1000}s</small>
        </div>
      {:else}<p class="hint">No named gates waiting. Manual waits never run here.</p>{/each}
      <h3>Recent gate attempts</h3>
      {#each data.attempts as attempt (attempt.attempt_id)}
        {@const result = attempt.result}
        {@const evidence = result?.evidence}
        <details class="module">
          <summary>#{attempt.issue} · {attempt.gate} · {evidence?.kind === 'observation' ? evidence.observation.outcome : evidence?.kind ?? 'unfinished'}</summary>
          <a href={issueLink(route, attempt.issue)}>Inspect #{attempt.issue}</a> · {timestamp(attempt.started_at)}
          <small>{attempt.wait_id}<br>{attempt.attempt_id}</small>
          {#if result}<small>{result.result_id} · finished {timestamp(result.finished_at)}</small>{/if}
          {#if evidence?.kind === 'runner_error'}<p class="warning">{evidence.error.code} · {evidence.error.diagnostic.text}</p>
          {:else if evidence}
            <p>{evidence.observation.summary}</p>
            {#if Object.keys(evidence.observation.facts).length}<pre>{JSON.stringify(evidence.observation.facts, null, 2)}</pre>{/if}
            {#if evidence.observation.receipt}<b>Completion receipt</b><pre>{JSON.stringify(evidence.observation.receipt, null, 2)}</pre>{/if}
          {/if}
          {#if result?.disposition}<p>Disposition: {result.disposition.disposition} {result.disposition.detail}</p>{/if}
          {#if result?.wake}<p>Delivery: {result.wake.status} · {result.wake.detail}</p>{/if}
        </details>
      {:else}<p class="hint">No attempts recorded.</p>{/each}
    </article>
  {:else}
    <article aria-label="Workers">
      <p class="hint">Waiting sessions retain their slots. Selection previews do not reserve work.</p>
      {#each data.workers as worker (worker.worker)}
        <div class="module">
          <div class="relation"><b>{worker.worker.split(':').pop()}</b><span class="pill">{worker.intent} · {worker.status}</span></div>
          <small>{worker.repository ?? 'Installation'}{worker.set_at ? ` · ${worker.set_by} · ${timestamp(worker.set_at)}` : ''}</small>
          {#if worker.query}<p><code>{worker.query}</code></p>{/if}
          <p><b>{worker.owners.length}/{worker.slots ?? '–'} slots</b> · {worker.available} available</p>
          {#each worker.owners as owner}
            <div><a href={issueLink(route, owner.issue, owner.run_id)}>#{owner.issue} · {owner.state}</a> · {owner.phase}<small>{owner.actor}</small></div>
            {#if owner.phase === 'reserved'}<p class="warning">Preparing launch. The slot is retained until the local owner is confirmed gone.</p>
            {:else if owner.phase === 'launching'}<p class="warning">Launch unconfirmed. Inspect the launcher and session before releasing the slot. Do not retry blindly.</p>{/if}
          {/each}
          <p>Selection preview: <b>{worker.selection.decision}</b>
            {#each worker.selection.issues as issue} <a href={issueLink(route, issue)}>#{issue}</a>{/each}
          </p>
          {#if worker.selection.error}<p class="warning">Fix the query or saved view: {worker.selection.error.message}</p>{/if}
          {#if !worker.slots}<p class="warning">Restore the checkout or worker definition, or pause admissions.</p>{/if}
          {#if worker.status === 'down'}<p class="warning">No live local coordinator. Start the local server to restore enabled workers.</p>
          {:else if worker.status === 'conflict'}<p class="warning">Legacy supervisor owns admissions. Stop workers and queue with the old binary before starting them here. Do not remove locks.</p>{/if}
          {#if worker.last_dispatch}<small>Last dispatch: {worker.last_dispatch}</small>{/if}
          {@render failure(worker.last_failure, worker.status === 'backoff')}
          {#if worker.destination}<p>Rex · {worker.destination.profile ?? 'unverified profile'}<br><code>{worker.destination.session_id}</code></p>
          {:else if worker.rex_profiles.length}<p>No Rex binding. Bind a destination before using Rex.</p>{/if}
          <div class="actions">
            {#if worker.slots && !worker.selection.error && (!worker.enabled || worker.status === 'down')}<button onclick={() => open('start_worker', worker)}>Start worker</button>{/if}
            {#if worker.enabled}<button class="secondary" onclick={() => open('pause_worker', worker)}>Pause worker</button>
            {:else if worker.rex_profiles.length}<button class="secondary" onclick={() => open('bind_worker', worker)}>Bind destination</button>{/if}
          </div>
        </div>
      {:else}<p>No workers configured.</p>{/each}
    </article>
  {/if}
{:else}<p>Reading automation…</p>{/if}

<dialog bind:this={dialog} aria-labelledby="automation-title" oncancel={event => { if (busy) event.preventDefault(); }}>
  {#if review}
    {@const worker = review.worker}
    <form class="editor" onsubmit={confirm}>
      <div class="editor-title"><div class="eyebrow">{actor}</div><h1 id="automation-title">{titles[review.kind]}</h1></div>
      <div class="edit-scroll">
        {#if worker}<b>{worker.worker}</b><p>{worker.repository ?? 'Installation'} · {worker.query ?? 'Missing definition'}</p>{/if}
        {#if review.kind === 'start_queue'}<p>Enable checks across all repositories now and on every local server start, even from a CLI read or dashboard. Gates may merge work, wake sessions and close issues. Cleanup may remove eligible resources. Worker intent stays unchanged.</p>
        {:else if review.kind === 'stop_queue'}<p>Disable automatic checks across restarts and stop local watchers. Remote runners stop at their next boundary. Workers and sessions are unaffected.</p>
        {:else if review.kind === 'start_worker'}<p>Allow automatic launches using trusted checkout and launcher settings. Future selections may differ from the preview. Queue intent stays unchanged.</p>
          {#if worker?.destination}<code>{worker.destination.profile} · {worker.destination.session_id}</code>{/if}
        {:else if review.kind === 'pause_worker'}<p>Stop new admissions. Keep existing sessions, occupied slots and the waiting queue unchanged.</p>
        {:else if worker}
          <fieldset disabled={busy || !!pending}>
            <p>Save a destination for future admissions only. The worker stays paused.</p>
            <label>Selected Rex profile<select required bind:value={profile}><option value="">Choose profile</option>{#each worker.rex_profiles as name}<option>{name}</option>{/each}</select></label>
            <label>Full Rex session ID<input required bind:value={session} placeholder="session:…" /></label>
          </fieldset>
        {/if}
        {#if error}<p role="alert">{error}</p>{/if}
      </div>
      <div class="actions editor-bar">
        <button type="button" class="secondary" disabled={busy} onclick={() => dialog.close()}>Cancel</button>
        <button disabled={busy}>{busy ? 'Applying…' : pending ? 'Retry same request' : `Confirm ${titles[review.kind].toLowerCase()}`}</button>
      </div>
    </form>
  {/if}
</dialog>
