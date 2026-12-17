<script lang="ts">
  import { tick } from 'svelte';
  import { Rejection, runs, terminalAvailability } from './api';
  import Terminal from './Terminal.svelte';
  import Meta from './Meta.svelte';
  import { issueLink, timestamp, type Detail, type Runs, type SessionAction, type SessionNotice } from './model';

  let { issue, route, token, expire, steer, notice }: {
    issue: Detail; route: URLSearchParams; token: string; expire: () => void;
    steer: (action: SessionAction) => void; notice?: SessionNotice;
  } = $props();
  let data = $state.raw<Runs>();
  let error = $state('');
  let retry = $state(0);
  const selected = $derived(route.get('run'));
  const run = $derived(data?.runs.find(item => item.id === selected));
  const current = $derived(data?.current);
  const active = $derived(current && current.run_id === run?.id && current.generation === run.authority_generation ? current : null);
  let availability = $state.raw<{ run_id: string; generation: number; available: boolean }>();
  const checked = $derived(active && availability?.run_id === active.run_id && availability.generation === active.generation
    ? availability : undefined);
  function rexCandidate(attempt: Runs['runs'][number]) {
    return attempt.rex?.registered && attempt.terminal && attempt.terminal === attempt.rex.block_id
      && !attempt.ended_at && attempt.claim_authority !== 'expired' && attempt.harness_ready !== false;
  }
  let terminal = $state.raw<{ issue: string; run_id: string; generation: number }>();
  let opener = $state<HTMLButtonElement>();
  let stale = $state(false);

  async function closeTerminal() {
    terminal = undefined;
    await tick();
    opener?.focus();
  }

  $effect(() => {
    if (terminal && (selected !== terminal.run_id || !active || active.generation !== terminal.generation)) {
      stale = selected === terminal.run_id;
      terminal = undefined;
    }
    if (!selected) stale = false;
  });
  const receipt = $derived(notice?.issue === issue.id ? notice.receipt : undefined);
  let expanded = $state<Record<string, boolean>>({});
  const launchDelivery = $derived.by(() => {
    if (!selected) return;
    for (const { op, payload } of issue.events) {
      if (op !== 'set' || !payload || typeof payload !== 'object' || !('launch_delivery' in payload)) continue;
      const delivery = payload.launch_delivery;
      if (delivery && typeof delivery === 'object' && 'run_id' in delivery && delivery.run_id === selected) return delivery;
    }
  });

  $effect(() => {
    // Issue replacements include SSE resync and explicit refresh after an action.
    // A probe is advisory and never attaches. Do not poll a live stream.
    const id = issue.id, attempt = selected;
    void notice;
    void retry;
    const controller = new AbortController();
    let timer: number;
    async function refresh() {
      try {
        const result = await runs(id, token, AbortSignal.any([controller.signal, AbortSignal.timeout(15000)]));
        if (controller.signal.aborted) return;
        error = '';
        data = result;
        const target = result.current;
        const candidate = result.runs.find(item => item.id === attempt);
        if (target && candidate && target.run_id === candidate.id && target.generation === candidate.authority_generation
            && rexCandidate(candidate)) {
          if (terminal?.run_id === target.run_id && terminal.generation === target.generation) return;
          const { run_id, generation } = target;
          let available = false;
          try {
            ({ available } = await terminalAvailability(token, id, run_id, generation));
          } catch (e) {
            if (controller.signal.aborted) return;
            if (e instanceof Rejection && e.status === 401) return expire();
          }
          if (!controller.signal.aborted) availability = { run_id, generation, available };
          return;
        }
        availability = undefined;
      } catch (status) {
        if (controller.signal.aborted) return;
        if (status === 401) return expire();
        error = 'Could not read sessions.';
        if (terminal) return; // the relay independently enforces current authority
        data = undefined;
      }
      if (attempt && !controller.signal.aborted) timer = window.setTimeout(refresh, 10000);
    }
    void refresh();
    return () => { controller.abort(); clearTimeout(timer); };
  });
</script>

{#snippet record(label: string, value: unknown, key?: string, at?: string)}
  <details bind:open={expanded[key ?? label]}>
    <summary>{label}{#if at} · <time class="quiet" datetime={at}>{timestamp(at)}</time>{/if}</summary>
    {#if expanded[key ?? label]}<pre>{JSON.stringify(value, null, 2)}</pre>{/if}
  </details>
{/snippet}

<div class="sessions">
  <div class="heading">
    <h2>Sessions{data ? ` · ${data.runs.length}` : ''}</h2>
    <div class="actions">
      {#if selected !== null}
        <a href={issueLink(route, issue.id)}>All attempts</a>
      {:else if issue.derived.ready}
        <button onclick={() => steer({ kind: 'launch', issue })}>Preview launch</button>
      {/if}
      {#if data?.can_wait && (selected === null || selected === current?.run_id)}
        <button class="secondary" onclick={() => steer({ kind: 'wait', issue })}>{issue.waiting ? 'Replace wait' : 'Set wait'}</button>
      {/if}
    </div>
  </div>
  {#if receipt && 'run_id' in receipt && receipt.run_id === selected}
    <div role="status" class="outcome">
      {#if 'briefing_delivery' in receipt}
        Session started · Briefing: <strong class:reason={receipt.briefing_delivery === 'not_delivered'}>{receipt.briefing_delivery.replaceAll('_', ' ')}</strong>
      {:else}
        Message delivered to launcher. Not an acknowledgement or completion.
      {/if}
    </div>
  {:else if receipt && 'id' in receipt && selected === null}
    <div role="status" class="outcome">Wait submitted for <Meta kind="id" value={receipt.id} />.</div>
  {/if}
  {#if error}
    <span role="alert">{error}</span> <button class="inline" onclick={() => retry++}>Retry sessions</button>
  {/if}
  {#if !data}
    {#if !error}<div class="hint" role="status">Loading sessions…</div>{/if}
  {:else if selected !== null}
    {#if run}
      {@const evidence = run.waiting?.result ?? run.result}
      <div class="relation">
        <b>{active ? 'Current' : 'Historical'} · {run.phase} {run.outcome ?? ''}</b>
        <button class="inline" onclick={() => retry++}>Refresh session</button>
      </div>
      <a class="run-id" href={issueLink(route, issue.id, run.id)}><code>{run.id}</code></a>
      <div class="quiet"><time datetime={run.created_at}>{timestamp(run.created_at)}</time>{#if run.ended_at} → <time datetime={run.ended_at}>{timestamp(run.ended_at)}</time>{/if} · Generation {run.authority_generation}</div>
      <div class="quiet">{run.actor}</div>
      <dl class="signals">
        <div><dt>Terminal</dt><dd>{run.terminal_presence === null ? 'Unknown' : run.terminal_presence ? 'Present' : 'Absent'}</dd></div>
        <div><dt>Harness</dt><dd>{run.harness_ready === null ? 'Unverified' : run.harness_ready ? 'Ready' : 'Not ready'}</dd></div>
        <div><dt>Authority</dt><dd>{run.claim_authority}</dd></div>
      </dl>
      {#if run.harness_activity}<div>Reported activity: {run.harness_activity}</div>{/if}
      <div>{#if run.harness}<span class="machine">{run.harness}</span>{:else}Unknown harness{/if} · {#if run.launcher}<span class="machine">{run.launcher}</span>{:else}No launcher{/if} · {#if run.terminal}<span class="machine">{run.terminal}</span>{:else}No terminal recorded{/if}</div>
      {#if run.workspace || run.worktree || run.session_dir}
        <div class="hint machine">{run.workspace?.cwd ?? run.worktree ?? run.session_dir}{run.branch ? ` · ${run.branch}` : ''}</div>
      {/if}
      {#if run.waiting}
        <p><Meta kind="gate" value={run.waiting.gate ?? undefined} /> · <strong>{run.waiting.phase ?? 'waiting'}</strong><br>{run.waiting.pending_work}</p>
        {#if run.waiting.next_run_at}<div>Next check <time class="quiet" datetime={run.waiting.next_run_at}>{timestamp(run.waiting.next_run_at)}</time> · On pass: {run.waiting.on_pass}</div>{/if}
        {@render record('Accepted wait', run.waiting)}
      {/if}
      {#if run.recovery}<p class="reason">{run.recovery}</p>{/if}
      {#if stale}<p role="alert">Terminal disconnected. This attempt is no longer current.</p>{/if}
      {#if active && checked?.available}
        <div class="actions issue-actions">
          <button bind:this={opener} disabled={!!terminal} onclick={() => {
            stale = false;
            terminal = { issue: issue.id, run_id: run.id, generation: run.authority_generation };
          }}>Terminal</button>
          <span class="hint">Shell access. Typing does not restore authority.</span>
        </div>
        {#if terminal && terminal.run_id === run.id && terminal.generation === active.generation}
          <Terminal target={terminal} {token} {expire} close={closeTerminal} />
        {/if}
      {:else if active && rexCandidate(run) && !checked}
        <p class="hint">Checking terminal…</p>
      {:else if active}
        <p class="hint">Browser terminal unavailable for this attempt.
          {#if run.launcher && run.terminal && !run.recovery && run.terminal_presence !== false}
            If the recorded launcher supports attach, use <code>trk attach {issue.id} --run {run.id}</code> on the launcher host.
          {:else}
            Check <code>trk runs {issue.id} --json</code> on the launcher host.
          {/if}
        </p>
      {/if}
      {#if active && run.terminal && !run.ended_at && run.terminal_presence !== false && run.harness_ready !== false && run.claim_authority !== 'expired'}
        <div class="actions issue-actions">
          <button onclick={() => steer({ kind: 'send', issue, current: active })}>Send message</button>
          {#if active.wait_id && active.wait_id === run.waiting?.wait_id && active.wait_id === issue.waiting?.wait_id}
            <button onclick={() => steer({ kind: 'resume', issue, current: active })}>Resume session</button>
          {/if}
        </div>
      {:else if active && run.terminal_presence === false && active.wait_id && active.wait_id === issue.waiting?.wait_id}
        <p class="reason">The original terminal is absent. Check <code>trk runs {issue.id} --json</code> on the launcher host.
          Only a human can authorize a replacement after confirmed local absence:
          <code>trk resume {issue.id} --start-if-gone --message "your decision"</code>.</p>
      {:else if !active && current}
        <p><a href={issueLink(route, issue.id, current.run_id)}>View current session →</a></p>
      {/if}
      {#if run.cause}{@render record('Restoration cause', run.cause)}{/if}
      {#if evidence}
        {@const event = evidence.evidence}
        <h3><Meta kind="gate" value={evidence.accepted.gate} /> · <time class="quiet" datetime={evidence.finished_at}>{timestamp(evidence.finished_at)}</time></h3>
        {#if event.kind === 'observation'}<p>{event.observation.outcome} · {event.observation.summary}</p>
        {:else}<p>Runner error · <span class="machine">{event.error.code}</span></p><pre>{event.error.diagnostic.text}</pre>{/if}
        {@render record('Stored gate evidence', evidence)}
      {/if}
      <h3>Delivery</h3>
      <div class="hint">Launcher delivery is not harness acknowledgement or completion. Sending a message does not restore authority.</div>
      {#if launchDelivery}{@render record('Launch delivery', launchDelivery)}{/if}
      {#if run.delivery.wake}{@render record('Wake delivery', run.delivery.wake)}{/if}
      {#each run.delivery.inbox as entry (entry.message_id)}
        {@render record(`${entry.source} · ${entry.state}`, entry, entry.message_id, entry.created_at)}
      {:else}<div class="hint">No retained inbox receipts.</div>{/each}
      {@render record('Full attempt record', run)}
    {:else}
      <p role="alert">No attempt with this exact run ID belongs to <Meta kind="id" value={issue.id} />.</p>
    {/if}
  {:else}
    {#each data.runs as attempt (attempt.id)}
      <a class="attempt" href={issueLink(route, issue.id, attempt.id)}>
        <strong>{attempt.id === current?.run_id ? 'Current' : 'Historical'} · {#if attempt.harness}<span class="machine">{attempt.harness}</span>{:else}<span class="quiet">{attempt.actor}</span>{/if} · {attempt.outcome ?? attempt.phase}</strong>
        <span class="hint"><time class="quiet" datetime={attempt.created_at}>{timestamp(attempt.created_at)}</time> · <code>{attempt.id}</code></span>
      </a>
    {:else}<div class="hint">No recorded attempts.</div>{/each}
  {/if}
</div>
