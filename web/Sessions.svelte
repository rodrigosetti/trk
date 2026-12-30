<script lang="ts">
  import { tick } from 'svelte';
  import { Rejection, runs, terminalAvailability } from './api';
  import Terminal from './Terminal.svelte';
  import Help from './Help.svelte';
  import Meta from './Meta.svelte';
  import { issueLink, timestamp, type Detail, type Runs, type SessionAction, type SessionNotice } from './model';

  let { issue, route, token, expire, steer, notice, issueResultId }: {
    issue: Detail; route: URLSearchParams; token: string; expire: () => void;
    steer: (action: SessionAction) => void; notice?: SessionNotice;
    issueResultId?: string;
  } = $props();
  let data = $state.raw<Runs>();
  let error = $state('');
  let retry = $state(0);
  const selected = $derived(route.get('run'));
  const run = $derived(data?.runs.find(item => item.id === selected));
  const current = $derived(data?.current);
  const active = $derived(current && current.run_id === run?.id && current.generation === run.authority_generation ? current : null);
  const canWait = $derived(data?.can_wait && (selected === null || selected === current?.run_id));
  const canMessage = $derived(active && run?.terminal && !run.ended_at && run.terminal_presence !== false
    && run.harness_ready !== false && run.claim_authority !== 'expired' ? active : null);
  const canResume = $derived(canMessage?.wait_id && canMessage.wait_id === run?.waiting?.wait_id
    && canMessage.wait_id === issue.waiting?.wait_id && !issue.waiting?.resumption && !run?.waiting?.resumption ? canMessage : null);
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

{#snippet waitControl()}
  <button class="secondary" onclick={() => steer({ kind: 'wait', issue })}>{issue.waiting ? 'Replace wait' : 'Set wait'}</button>
{/snippet}

{#snippet gateEvidence(evidence: Detail['gate_result'])}
  {#if evidence && (!issueResultId || evidence.result_id !== issueResultId)}
    {@const event = evidence.evidence}
    <h3><Meta kind="gate" value={evidence.accepted.gate} /> · <time class="quiet" datetime={evidence.finished_at}>{timestamp(evidence.finished_at)}</time></h3>
    {#if event.kind === 'observation'}<p>{event.observation.outcome} · {event.observation.summary}</p>
    {:else}<p>Runner error · <span class="machine">{event.error.code}</span></p><pre>{event.error.diagnostic.text}</pre>{/if}
    {@render record('Stored gate evidence', evidence, evidence.result_id)}
  {/if}
{/snippet}

<div class="sessions">
  <div class="heading">
    <h2>Sessions{data ? ` · ${data.runs.length}` : ''}</h2>
    {#if selected !== null}
      <div class="actions">
        <a href={issueLink(route, issue.id)}>All attempts</a>
        {#if run}<button class="inline" aria-label="Refresh session" onclick={() => retry++}>Refresh</button>{/if}
      </div>
    {:else if issue.derived.ready || canWait}
      <div class="actions">
        {#if issue.derived.ready}<button onclick={() => steer({ kind: 'launch', issue })}>Preview launch</button>{/if}
        {#if canWait}{@render waitControl()}{/if}
      </div>
    {/if}
  </div>
  {#if receipt && 'run_id' in receipt && receipt.run_id === selected}
    <div role="status" class="outcome">
      {#if 'briefing_delivery' in receipt}
        Session started · Briefing: <strong class:reason={receipt.briefing_delivery === 'not_delivered'}>{receipt.briefing_delivery.replaceAll('_', ' ')}</strong>
      {:else if receipt.delivered}
        Message delivered to launcher. Not an acknowledgement or completion.
      {:else}
        Resume request queued for worker capacity. This receipt does not confirm delivery or restore a claim.
      {/if}
    </div>
  {:else if receipt && 'id' in receipt && selected === null}
    <div role="status" class="outcome">Wait submitted for <Meta kind="id" value={receipt.id} />.</div>
  {/if}
  {#if error}
    <span role="alert">{error}</span> <button class="inline" aria-label="Retry sessions" onclick={() => retry++}>Retry</button>
  {/if}
  {#if !data}
    {#if !error}<div class="hint" role="status">Loading sessions…</div>{/if}
  {:else if selected !== null}
    {#if run}
      {@const wait = run.waiting}
      {@const sameWait = wait && wait.wait_id === issue.waiting?.wait_id ? issue.waiting : null}
      <strong>{active ? 'Current' : 'Historical'} · {run.phase} {run.outcome ?? ''}</strong>
      <dl class="signals">
        <div><dt>Terminal</dt><dd>{run.terminal_presence === null ? 'Unknown' : run.terminal_presence ? 'Present' : 'Absent'}</dd></div>
        <div><dt>Harness</dt><dd>{run.harness_ready === null ? 'Unverified' : run.harness_ready ? 'Ready' : 'Not ready'}</dd></div>
        <div><dt>Authority</dt><dd>{run.claim_authority}</dd></div>
      </dl>
      {#if (active && checked?.available) || canMessage || canWait}
        <div class="actions issue-actions">
          {#if active && checked?.available}
            <Help text="Shell access. Typing does not restore authority.">
              {#snippet children(description, trigger)}
                <button {@attach trigger} bind:this={opener} aria-describedby={description} disabled={!!terminal} onclick={() => {
                  stale = false;
                  terminal = { issue: issue.id, run_id: run.id, generation: run.authority_generation };
                }}>Terminal</button>
              {/snippet}
            </Help>
          {/if}
          {#if canMessage}<button aria-label="Send message" onclick={() => steer({ kind: 'send', issue, current: canMessage! })}>Message</button>{/if}
          {#if canResume}<button aria-label="Resume session" onclick={() => steer({ kind: 'resume', issue, current: canResume! })}>Resume</button>{/if}
          {#if canWait}{@render waitControl()}{/if}
        </div>
      {/if}
      {#if terminal && active && checked?.available && terminal.run_id === run.id && terminal.generation === active.generation}
        <Terminal target={terminal} {token} {expire} close={closeTerminal} />
      {/if}
      <a class="run-id" href={issueLink(route, issue.id, run.id)}><code>{run.id}</code></a>
      <div class="quiet"><time datetime={run.created_at}>{timestamp(run.created_at)}</time>{#if run.ended_at} → <time datetime={run.ended_at}>{timestamp(run.ended_at)}</time>{/if} · Generation {run.authority_generation}</div>
      <div class="quiet">{run.actor}</div>
      {#if run.harness_activity}<div>Reported activity: {run.harness_activity}</div>{/if}
      <div>{#if run.harness}<span class="machine">{run.harness}</span>{:else}Unknown harness{/if} · {#if run.launcher}<span class="machine">{run.launcher}</span>{:else}No launcher{/if} · {#if run.terminal}<span class="machine">{run.terminal}</span>{:else}No terminal recorded{/if}</div>
      {#if run.workspace || run.worktree || run.session_dir}
        <div class="hint machine">{run.workspace?.cwd ?? run.worktree ?? run.session_dir}{run.branch ? ` · ${run.branch}` : ''}</div>
      {/if}
      {#if wait}
        {#if !sameWait}
          <p><Meta kind="gate" value={wait.gate} /> · <strong>{wait.phase ?? 'waiting'}</strong><br><span>{wait.pending_work}</span></p>
        {:else if wait.phase && wait.phase !== sameWait.phase}
          <div>Attempt wait: {wait.phase}</div>
        {/if}
        {#if !wait.resumption && wait.next_run_at && wait.next_run_at !== sameWait?.next_run_at}
          <div>Next check <time class="quiet" datetime={wait.next_run_at}>{timestamp(wait.next_run_at)}</time></div>
        {/if}
        {#if wait.on_pass && wait.on_pass !== sameWait?.on_pass}<div>On pass: {wait.on_pass}</div>{/if}
        {@render record('Accepted wait', wait, wait.wait_id)}
      {/if}
      {#if run.recovery}<p class="reason">{run.recovery}</p>{/if}
      {#if stale}<p role="alert">Terminal disconnected. This attempt is no longer current.</p>{/if}
      {#if active && !checked?.available}
        {#if rexCandidate(run) && !checked}
          <p class="hint">Checking terminal…</p>
        {:else}
          <p class="hint">Browser terminal unavailable for this attempt.
            {#if run.launcher && run.terminal && !run.recovery && run.terminal_presence !== false}
              If the recorded launcher supports attach, use <code>trk attach {issue.id} --run {run.id}</code> on the launcher host.
            {:else}
              Check <code>trk runs {issue.id} --json</code> on the launcher host.
            {/if}
          </p>
        {/if}
      {/if}
      {#if !canMessage && active && run.terminal_presence === false && active.wait_id && active.wait_id === issue.waiting?.wait_id && !issue.waiting?.resumption}
        <p class="reason">The original terminal is absent. Check <code>trk runs {issue.id} --json</code> on the launcher host.
          Only a human can authorize a replacement after confirmed local absence:
          <code>trk resume {issue.id} --start-if-gone --message "your decision"</code>.</p>
      {:else if !active && current}
        <p><a href={issueLink(route, issue.id, current.run_id)}>View current session →</a></p>
      {/if}
      {#if run.cause}{@render record('Restoration cause', run.cause)}{/if}
      {@render gateEvidence(wait?.result)}
      {#if run.result && run.result.result_id !== wait?.result?.result_id}
        {@render gateEvidence(run.result)}
      {/if}
      <Help text="Launcher delivery is not harness acknowledgement or completion. Sending a message does not restore authority.">
        {#snippet children(description, trigger)}
          <!-- svelte-ignore a11y_no_noninteractive_tabindex (The heading is the keyboard trigger for delivery help.) -->
          <h3 {@attach trigger} tabindex="0" aria-describedby={description}>Delivery</h3>
        {/snippet}
      </Help>
      {#if launchDelivery}{@render record('Launch delivery', launchDelivery)}{/if}
      {#if run.delivery.wake}{@render record('Wake delivery', run.delivery.wake)}{/if}
      {#each run.delivery.inbox as entry (entry.message_id)}
        {@render record(`${entry.source} · ${entry.state}`, entry, entry.message_id, entry.created_at)}
      {/each}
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
