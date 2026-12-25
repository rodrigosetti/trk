<script lang="ts">
  import { automation, control, Rejection, supervisorLog } from './api';
  import { issueLink, timestamp, type Automation, type Failure, type Snapshot, type Worker } from './model';
  import Help from './Help.svelte';
  import Queue from './Queue.svelte';
  import Meta from './Meta.svelte';

  let { tab, token, actor, route, snapshot, expire, live }: {
    live: boolean;
    tab: 'queue' | 'workers'; token: string; actor: string; route: URLSearchParams; snapshot: Snapshot; expire: () => void;
  } = $props();
  const titles = { start_queue: 'Start queue', stop_queue: 'Stop queue', force_queue: 'Force stop queue', start_worker: 'Start worker', pause_worker: 'Pause worker', bind_worker: 'Bind destination' };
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
      : kind === 'force_queue' ? { force: true } : worker ? { worker: worker.worker } : {};
    const command = kind === 'force_queue' ? 'stop_queue' : kind;
    pending ??= { body: JSON.stringify({ confirmed: true, revision, control: { [command]: args } }), key: crypto.randomUUID() };
    try {
      const result = await control(token, pending.body, pending.key);
      notice = result.outcome === 'draining' ? 'Queue disabled. Active gates are finishing.'
        : result.outcome === 'interrupting' ? 'Queue disabled. Interrupting local checks.'
        : `${worker?.worker ?? 'Queue'}: ${result.outcome}.`;
      if (result.remote?.length) notice += ' Remote shutdown is not confirmed; remote runners were not signalled.';
      if (result.outcome === 'incomplete') notice += ' Check queue locks before restarting.';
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
    <p class="warning">Last failure · <time class="quiet" datetime={item.at}>{timestamp(item.at)}</time> · {item.message}
      {#if item.exit != null} · exit <span class="machine">{item.exit}</span>{/if}{#if item.signal != null} · signal <span class="machine">{item.signal}</span>{/if}
      {#if retrying && item.next_retry_at}<br>Retrying at <time class="quiet" datetime={item.next_retry_at}>{timestamp(item.next_retry_at)}</time> after {item.consecutive_failures} failures. Check the supervisor log.{/if}
    </p>
  {/if}
{/snippet}

<div class="relation">
  <span>Installation-wide · <span class="quiet">{actor}</span></span>
  <div class="actions">
    <button class="inline" aria-label="Refresh automation" onclick={() => refresh++}>Refresh</button>
    <button class="inline" disabled={reading} onclick={readLog}>{logs === undefined ? 'Supervisor log' : 'Refresh log'}</button>
    {#if logs !== undefined}<button class="inline" onclick={() => logs = undefined}>Hide log</button>{/if}
  </div>
</div>
{#if logs !== undefined}<small>Queue and workers · latest 32 KiB</small><pre>{logs}</pre>{/if}
{#if notice}<p role="status">{notice}</p>{/if}
{#snippet refreshError()}
  <p role="alert">Could not refresh automation. Check the connection and refresh.</p>
{/snippet}
{#if tab === 'queue'}
  <article aria-label="Waiting queue">
    <Queue {snapshot} {route} {live} schedule={data?.schedule} />
    {#if failed}{@render refreshError()}
    {:else if data}
      {@const q = data.queue}
      <h2>Runner and controls</h2>
      {#if q.set_at}<small class="quiet">{q.set_by} · <time datetime={q.set_at}>{timestamp(q.set_at)}</time></small>{/if}
      <p>Runner: {#if q.runner}<span class="machine">{q.runner.host ?? 'unknown'}</span> · PID <span class="machine">{q.runner.pid}</span>{:else}none{/if}<br>
        Supervisor: {#if q.supervisor}<span class="machine">{q.supervisor.host}</span> · PID <span class="machine">{q.supervisor.pid}</span>{:else}none{/if}
      </p>
      <p>Pause {data.pause} · automatic cleanup {data.no_gc ? 'off' : 'on'}
        {#if q.runner?.last_pass_finished_at}<br>Last pass <time class="quiet" datetime={q.runner.last_pass_finished_at}>{timestamp(q.runner.last_pass_finished_at)}</time>{/if}
        {#if q.runner?.next_pass_at}<br>Next pass <time class="quiet" datetime={q.runner.next_pass_at}>{timestamp(q.runner.next_pass_at)}</time>{/if}
      </p>
      {@render failure(q.last_failure, q.status === 'restarting')}
      <div class="actions">
        {#if q.status !== 'draining' && (!q.enabled || q.status === 'down')}<button aria-label={titles.start_queue} onclick={() => open('start_queue')}>Start</button>{/if}
        {#if q.status !== 'draining' && (q.enabled || q.runner)}<button class="secondary" aria-label={titles.stop_queue} onclick={() => open('stop_queue')}>Stop</button>{/if}
        {#if q.runner || q.status === 'draining'}<button class="secondary" aria-label={titles.force_queue} onclick={() => open('force_queue')}>Force stop</button>{/if}
      </div>
      <h2>Recent gate attempts</h2>
      {#each data.attempts as attempt (attempt.attempt_id)}
        {@const result = attempt.result}
        {@const evidence = result?.evidence}
        <details class="module">
          <summary><Meta kind="id" value={attempt.issue} /> · <Meta kind="gate" value={attempt.gate} /> · {evidence?.kind === 'observation' ? evidence.observation.outcome : evidence?.kind ?? 'unfinished'}</summary>
          <a href={issueLink(route, attempt.issue)}>Inspect <Meta kind="id" value={attempt.issue} /></a> · <time class="quiet" datetime={attempt.started_at}>{timestamp(attempt.started_at)}</time>
          <small class="machine">{attempt.wait_id}<br>{attempt.attempt_id}</small>
          {#if result}<small><span class="machine">{result.result_id}</span> · finished <time class="quiet" datetime={result.finished_at}>{timestamp(result.finished_at)}</time></small>{/if}
          {#if evidence?.kind === 'runner_error'}<p class="warning"><span class="machine">{evidence.error.code}</span> · {evidence.error.diagnostic.text}</p>
          {:else if evidence}
            <p>{evidence.observation.summary}</p>
            {#if Object.keys(evidence.observation.facts).length}<pre>{JSON.stringify(evidence.observation.facts, null, 2)}</pre>{/if}
            {#if evidence.observation.receipt}<b>Completion receipt</b><pre>{JSON.stringify(evidence.observation.receipt, null, 2)}</pre>{/if}
          {/if}
          {#if result?.disposition}<p>Disposition: {result.disposition.disposition} {result.disposition.detail}</p>{/if}
          {#if result?.wake}<p>Delivery: {result.wake.status} · {result.wake.detail}</p>{/if}
        </details>
      {:else}<p class="hint">No attempts recorded.</p>{/each}
    {:else}<p>Reading automation…</p>{/if}
  </article>
{:else if failed}{@render refreshError()}
{:else if data}
    <article aria-label="Workers">
      {#each data.workers as worker (worker.worker)}
        <div class="module">
          <div class="relation"><b class="machine" title={worker.worker}>{worker.worker.split(':').pop()}</b><span>{worker.intent} · {worker.status}</span></div>
          <div class="metadata">
            {#if worker.repository}<Meta kind="repo" value={worker.repository} />{:else}<small>Installation</small>{/if}
            {#if worker.set_at}<small class="quiet">{worker.set_by} · <time datetime={worker.set_at}>{timestamp(worker.set_at)}</time></small>{/if}
          </div>
          {#if worker.query}<p><code>{worker.query}</code></p>{/if}
          <p><Help text="Waiting sessions retain their slots.">
            {#snippet children(description, trigger)}
              <!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users can read the slot help on the label.) -->
              <b {@attach trigger} tabindex="0" aria-describedby={description}>{worker.owners.length}/{worker.slots ?? '–'} slots</b>
            {/snippet}
          </Help> · {worker.available} available</p>
          {#each worker.owners as owner}
            <div><a href={issueLink(route, owner.issue, owner.run_id)}><Meta kind="id" value={owner.issue} /> · <Meta kind="state" value={owner.state} /></a> · {owner.phase}<small class="quiet">{owner.actor}</small></div>
            {#if owner.phase === 'reserved'}<p class="warning">Preparing launch. The slot is retained until the local owner is confirmed gone.</p>
            {:else if owner.phase === 'launching'}<p class="warning">Launch unconfirmed. Inspect the launcher and session before releasing the slot. Do not retry blindly.</p>{/if}
          {/each}
          <p><Help text="Selection previews do not reserve work.">
            {#snippet children(description, trigger)}
              <!-- svelte-ignore a11y_no_noninteractive_tabindex (Keyboard users can read the preview help on the label.) -->
              <span {@attach trigger} tabindex="0" aria-describedby={description}>Selection preview: <b>{worker.selection.decision}</b></span>
            {/snippet}
          </Help>
            {#each worker.selection.issues as issue} <a href={issueLink(route, issue)}><Meta kind="id" value={issue} /></a>{/each}
          </p>
          {#if worker.selection.release_backoff}
            {@const deferred = worker.selection.release_backoff}
            <p class="warning"><a href={issueLink(route, deferred.issue)}><Meta kind="id" value={deferred.issue} /></a> was released by its worker agent. Eligible for automatic retry at <time datetime={deferred.retry_at}>{timestamp(deferred.retry_at)}</time>. To start sooner when safe, use <code>trk run {deferred.issue}</code>.</p>
          {/if}
          {#if worker.selection.error}<p class="warning">Fix the query or saved view: {worker.selection.error.message}</p>{/if}
          {#if !worker.slots}<p class="warning">Restore the checkout or worker definition, or pause admissions.</p>{/if}
          {#if worker.status === 'down'}<p class="warning">No live local coordinator. Start the local server to restore enabled workers.</p>
          {:else if worker.status === 'conflict'}<p class="warning">Legacy supervisor owns admissions. Stop workers and queue with the old binary before starting them here. Do not remove locks.</p>{/if}
          {#if worker.last_dispatch}<small>Last dispatch: {worker.last_dispatch}</small>{/if}
          {@render failure(worker.last_failure, worker.status === 'backoff')}
          {#if worker.rex_routing === 'repository' && worker.rex_profiles.length}<p>Rex routes by checkout folder. Independent issues use <code>trk-independent</code>.</p>
          {:else if worker.destination}<p>Rex · {#if worker.destination.profile}<span class="machine">{worker.destination.profile}</span>{:else}unverified profile{/if}<br><code>{worker.destination.session_id}</code></p>
          {:else if worker.rex_routing === 'fixed' && worker.rex_profiles.length}<p>No fixed Rex destination. Bind a session before using Rex.</p>{/if}
          <div class="actions">
            {#if worker.slots && !worker.selection.error && (!worker.enabled || worker.status === 'down')}<button aria-label={titles.start_worker} onclick={() => open('start_worker', worker)}>Start</button>{/if}
            {#if worker.enabled}<button class="secondary" aria-label={titles.pause_worker} onclick={() => open('pause_worker', worker)}>Pause</button>
            {:else if worker.rex_routing === 'fixed' && worker.rex_profiles.length}<button class="secondary" onclick={() => open('bind_worker', worker)}>Bind destination</button>{/if}
          </div>
        </div>
      {:else}<p>No workers configured.</p>{/each}
    </article>
{:else}<p>Reading automation…</p>{/if}

<dialog bind:this={dialog} aria-labelledby="automation-title" oncancel={event => { if (busy) event.preventDefault(); }}>
  {#if review}
    {@const worker = review.worker}
    <form class="editor" onsubmit={confirm}>
      <div class="editor-title"><div class="eyebrow quiet">{actor}</div><h1 id="automation-title">{titles[review.kind]}</h1></div>
      <div class="edit-scroll">
        {#if worker}
          <b class="machine">{worker.worker}</b>
          <p>{#if worker.repository}<Meta kind="repo" value={worker.repository} />{:else}Installation{/if} · {#if worker.query}<code>{worker.query}</code>{:else}Missing definition{/if}</p>
        {/if}
        {#if review.kind === 'start_queue'}<p>Enable checks across all repositories now and on every local server start, even from a CLI read or dashboard. Gates may merge work, wake sessions and close issues. Cleanup may remove eligible resources. Worker intent stays unchanged.</p>
        {:else if review.kind === 'stop_queue'}<p>Disable automatic checks across restarts. Active gates finish normally; no new checks or retries start. Workers and sessions are unaffected.</p>
        {:else if review.kind === 'force_queue'}<p>Disable automatic checks and interrupt active local checks instead of waiting for them to finish. Remote runners are not signalled. Workers and sessions are unaffected.</p>
        {:else if review.kind === 'start_worker'}<p>Allow automatic launches using trusted checkout and launcher settings. Future selections may differ from the preview. Queue intent stays unchanged.</p>
          {#if worker?.destination}<code>{worker.destination.profile} · {worker.destination.session_id}</code>
          {:else if worker?.rex_routing === 'repository' && worker.rex_profiles.length}<p>Rex opens each issue in its checkout folder’s session, or <code>trk-independent</code>.</p>{/if}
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
