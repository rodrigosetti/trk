<script lang="ts">
  import type { AdmissionBlocker, ScheduledGate, SchedulerOperation } from './client.mjs';
  import { issueLink } from './model';
  import Meta from './Meta.svelte';

  let { check, operation, route, live }: {
    check?: ScheduledGate; operation?: SchedulerOperation; route: URLSearchParams; live: boolean;
  } = $props();

  const reasons = {
    lock: 'Lock', global_capacity: 'Global capacity full', deadline_lane: 'Non-timer capacity full · slot reserved for timers',
    pool_capacity: 'Pool full', missing_pool: 'Missing pool', fairness: 'Earlier contender for',
    recovery: 'Recovery required', no_runner: 'No runner', coordinator: 'Coordinator busy',
    invalid_request: 'Invalid gate requirements',
  } satisfies Record<AdmissionBlocker['kind'], string>;
  const blockers = $derived(check?.admission.blockers ?? []);
  const stage = $derived(operation?.stage ?? check?.admission.stage);
  const phase = $derived(operation?.recovery ? 'recovery required'
    : check?.phase === 'queued' && blockers.length ? 'blocked' : check?.phase ?? 'running');
  const deadline = $derived(check?.phase === 'scheduled' ? check.next_run_at : null);
  const timeout = $derived(operation?.timeout_ms ?? check?.timeout_ms);
  const pool = $derived(operation?.pool ?? check?.admission.pool);

  function duration(ms: number) {
    if (ms < 1000 && ms > 0) return `${Math.floor(ms)}ms`;
    const s = Math.floor(ms / 1000);
    if (s >= 3600) return `${Math.floor(s / 3600)}h ${Math.floor(s / 60) % 60}m`;
    if (s < 60) return `${s}s`;
    return `${Math.floor(s / 60)}m` + (s % 60 ? ` ${s % 60}s` : '');
  }

  // Time alone doesn't change the dashboard etag. Advance only live samples,
  // using the runner's elapsed time rather than the browser's wall clock.
  let elapsed = $state<number>();
  $effect(() => {
    const sample = operation?.elapsed_ms;
    elapsed = sample ?? undefined;
    if (sample == null || !live) return;
    const start = performance.now();
    const timer = window.setInterval(() => elapsed = sample + performance.now() - start, 1000);
    return () => clearInterval(timer);
  });
</script>

<div class="gate-progress">
  <div>
    <b class="gate-phase" class:reason={blockers.length > 0 || operation?.recovery}>{phase}</b>
    {#if stage && stage !== phase} · {stage}{/if}
    {#if elapsed != null} · <span class="elapsed quiet">{duration(elapsed)} elapsed</span>{/if}
    {#if deadline}
      · {check?.admission.timer ? 'Deadline' : 'Due'} <time class="quiet" datetime={deadline} title={deadline}>{new Date(deadline).toLocaleString()}</time>
    {/if}
  </div>
  {#each blockers as blocker}
    <div class="gate-blocker">
      {reasons[blocker.kind]}{#if blocker.key}{' '}<span class="machine">{blocker.key}</span>{/if}
      {#if blocker.holders.length}
        {blocker.kind === 'lock' ? ' held by' : ' ·'}
        {#each blocker.holders as id, i}{i ? ', ' : ' '}<a href={issueLink(route, id)}><Meta kind="id" value={id} /></a>{/each}
      {/if}
    </div>
  {/each}
  {#if pool || timeout != null}
    <div class="hint">{#if pool}Pool <span class="machine">{pool}</span>{/if}{pool && timeout != null ? ' · ' : ''}{timeout != null ? `Timeout ${duration(timeout)}` : ''}</div>
  {/if}
</div>
