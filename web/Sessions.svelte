<script lang="ts">
  import { runs } from './api';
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
    // Terminal presence can also change without any tracker write.
    const id = issue.id;
    const watching = selected !== null;
    void retry;
    const controller = new AbortController();
    let timer: number;
    async function refresh() {
      try {
        const result = await runs(id, token, AbortSignal.any([controller.signal, AbortSignal.timeout(15000)]));
        if (controller.signal.aborted) return;
        data = result;
        error = '';
      } catch (status) {
        if (controller.signal.aborted) return;
        if (status === 401) return expire();
        data = undefined;
        error = 'Could not read sessions.';
      }
      if (watching) timer = window.setTimeout(refresh, 10000);
    }
    void refresh();
    return () => { controller.abort(); clearTimeout(timer); };
  });
</script>

{#snippet record(label: string, value: unknown, key?: string)}
  <details bind:open={expanded[key ?? label]}>
    <summary>{label}</summary>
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
      {#if receipt.briefing_delivery}
        Session started · Briefing: <strong class:reason={receipt.briefing_delivery === 'not_delivered'}>{receipt.briefing_delivery.replaceAll('_', ' ')}</strong>
      {:else if receipt.delivered}
        Message delivered to launcher. Not an acknowledgement or completion.
      {:else}
        Focus requested for this terminal.
      {/if}
    </div>
  {:else if receipt && 'id' in receipt && selected === null}
    <div role="status" class="outcome">Wait submitted for #{receipt.id}.</div>
  {/if}
  {#if error}
    <span role="alert">{error}</span> <button class="inline" onclick={() => retry++}>Retry sessions</button>
  {:else if !data}
    <div class="hint" role="status">Loading sessions…</div>
  {:else if selected !== null}
    {#if run}
      {@const active = current && current.run_id === run.id && current.generation === run.authority_generation ? current : null}
      {@const evidence = run.waiting?.result ?? run.result}
      <div class="relation">
        <b>{active ? 'Current' : 'Historical'} · {run.phase} {run.outcome ?? ''}</b>
        <button class="inline" onclick={() => retry++}>Refresh session</button>
      </div>
      <a class="run-id" href={issueLink(route, issue.id, run.id)}><code>{run.id}</code></a>
      <div class="hint">{timestamp(run.created_at)}{run.ended_at ? ` → ${timestamp(run.ended_at)}` : ''} · Generation {run.authority_generation}</div>
      <div class="hint">{run.actor}</div>
      <dl class="signals">
        <div><dt>Terminal</dt><dd>{run.terminal_presence === null ? 'Unknown' : run.terminal_presence ? 'Present' : 'Absent'}</dd></div>
        <div><dt>Harness</dt><dd>{run.harness_ready === null ? 'Unverified' : run.harness_ready ? 'Ready' : 'Not ready'}</dd></div>
        <div><dt>Authority</dt><dd>{run.claim_authority}</dd></div>
      </dl>
      {#if run.harness_activity}<div>Reported activity: {run.harness_activity}</div>{/if}
      <div>{run.harness ?? 'Unknown harness'} · {run.launcher ?? 'No launcher'} · {run.terminal ?? 'No terminal recorded'}</div>
      {#if run.workspace || run.worktree || run.session_dir}
        <div class="hint">{run.workspace?.cwd ?? run.worktree ?? run.session_dir}{run.branch ? ` · ${run.branch}` : ''}</div>
      {/if}
      {#if run.waiting}
        <p><strong>{run.waiting.gate ?? 'Manual wait'} · {run.waiting.phase ?? 'waiting'}</strong><br>{run.waiting.pending_work}</p>
        {#if run.waiting.next_run_at}<div>Next check {timestamp(run.waiting.next_run_at)} · On pass: {run.waiting.on_pass}</div>{/if}
        {@render record('Accepted wait', run.waiting)}
      {/if}
      {#if run.recovery}<p class="reason">{run.recovery}</p>{/if}
      {#if active && run.terminal && !run.ended_at && run.terminal_presence !== false && run.harness_ready !== false && run.claim_authority !== 'expired'}
        <div class="actions issue-actions">
          <button onclick={() => steer({ kind: 'send', issue, current: active })}>Send message</button>
          <button class="secondary" onclick={() => steer({ kind: 'focus', issue, current: active })}>Focus terminal</button>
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
        <h3>{evidence.accepted.gate} · {timestamp(evidence.finished_at)}</h3>
        {#if event.kind === 'observation'}<p>{event.observation.outcome} · {event.observation.summary}</p>
        {:else}<p>Runner error · {event.error.code}</p><pre>{event.error.diagnostic.text}</pre>{/if}
        {@render record('Stored gate evidence', evidence)}
      {/if}
      <h3>Delivery</h3>
      <div class="hint">Launcher delivery is not harness acknowledgement or completion. Sending a message does not restore authority.</div>
      {#if launchDelivery}{@render record('Launch delivery', launchDelivery)}{/if}
      {#if run.delivery.wake}{@render record('Wake delivery', run.delivery.wake)}{/if}
      {#each run.delivery.inbox as entry (entry.message_id)}
        {@render record(`${entry.source} · ${entry.state} · ${timestamp(entry.created_at)}`, entry, entry.message_id)}
      {:else}<div class="hint">No retained inbox receipts.</div>{/each}
      {@render record('Full attempt record', run)}
    {:else}
      <p role="alert">No attempt with this exact run ID belongs to #{issue.id}.</p>
    {/if}
  {:else}
    {#each data.runs as attempt (attempt.id)}
      <a class="attempt" href={issueLink(route, issue.id, attempt.id)}>
        <strong>{attempt.id === current?.run_id ? 'Current' : 'Historical'} · {attempt.harness ?? attempt.actor} · {attempt.outcome ?? attempt.phase}</strong>
        <span class="hint">{timestamp(attempt.created_at)} · <code>{attempt.id}</code></span>
      </a>
    {:else}<div class="hint">No recorded attempts.</div>{/each}
  {/if}
</div>
