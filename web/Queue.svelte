<script lang="ts">
  import type { ScheduledGate, SchedulerOperation, Usage } from './client.mjs';
  import { issueLink, repository, type Automation, type Snapshot } from './model';
  import GateProgress from './GateProgress.svelte';
  import Meta from './Meta.svelte';

  let { snapshot, route, live, schedule }: {
    snapshot: Snapshot; route: URLSearchParams; live: boolean; schedule?: Automation['schedule'];
  } = $props();
  const queue = $derived(snapshot.queue);
  const scheduler = $derived(queue.scheduler);
  const counts = $derived(scheduler.counts);
  const issues = $derived(new Map(snapshot.issues.map(issue => [issue.id, issue])));
  const deferred = $derived(snapshot.issues.filter(issue => issue.waiting?.resumption === 'gate'));
  const repos = $derived(new Map(snapshot.repositories.map(repo => [repo.id, repo])));
  const intervals = $derived(new Map(schedule?.map(item => [item.wait_id, item.interval_seconds])));
  // Delivery may outlive the wait. Keep those owners, recovery fences and
  // non-gate operations visible without attributing them to a later wait.
  const rows = $derived.by(() => {
    const active = new Map(scheduler.operations.map(op => [op.issue_id, op]));
    const checks = scheduler.checks.map(check => {
      const op = active.get(check.issue_id);
      if (check.phase === 'running' && op?.kind === 'gate' && (op.wait_id === check.wait_id || !op.wait_id)) {
        active.delete(check.issue_id);
        return { check, operation: op };
      }
      return { check, operation: undefined };
    });
    return { checks, owners: active.values() };
  });
</script>

{#snippet usage(label: string, slots: Usage, namedPool = false)}
  <div class="queue-usage">
    <span class:machine={namedPool}>{label}</span> <b>{slots.used}/{slots.limit}</b>
    {#if slots.limit}<progress aria-label={label} max={slots.limit} value={slots.used}></progress>{/if}
  </div>
{/snippet}

{#snippet row(item: ScheduledGate | SchedulerOperation, check?: ScheduledGate, operation?: SchedulerOperation)}
  {@const issue = issues.get(item.issue_id)}
  {@const repo = item.repository_id ? repos.get(item.repository_id) : null}
  {@const repoName = repo ? repository(repo) : item.repository_id}
  {@const interval = check && intervals.get(check.wait_id)}
  <li class="gate-row" data-id={item.issue_id}>
    <a href={issueLink(route, item.issue_id)}><Meta kind="id" value={item.issue_id} /> <span class="issue-title">{issue?.title ?? ''}</span></a>
    <div class="metadata">
      {#if item.gate}<Meta kind="gate" value={item.gate} />
      {:else if operation}<b>{operation.kind}</b>{/if}
      {#if repoName}
        <Meta kind="repo" value={repoName} title={repo?.primary_root} />
      {:else}<span class="quiet">No repository</span>{/if}
      {#if interval && !check?.admission.timer}<span class="quiet">Interval {interval}s</span>{/if}
    </div>
    <GateProgress {check} {operation} {route} {live} />
  </li>
{/snippet}

<div class="relation">
  <h1>Waiting queue</h1>
  <span class="pill">{queue.enabled ? 'enabled' : 'disabled'} · {queue.status}</span>
</div>
{#if !live}<p class="warning" role="status">Showing the last queue snapshot. Waiting to reconnect.</p>{/if}
{#if queue.status === 'down'}<p class="warning">Enabled but down. The local server resumes checks on startup. Check server status and the supervisor log.</p>{/if}
{#if queue.status === 'draining'}<p role="status">Draining active gates. No new automatic checks will start.</p>{/if}
<div class="queue-counts" role="status">
  <span><b>{counts.running}</b> running</span>
  <span><b>{counts.blocked}</b> blocked</span>
  <span><b>{counts.scheduled}</b> upcoming</span>
  {#if counts.queued + counts.stalled > counts.blocked}<span><b>{counts.queued + counts.stalled - counts.blocked}</b> ready to check</span>{/if}
  {#if counts.recovery}<span class="reason"><b>{counts.recovery}</b> need recovery</span>{/if}
</div>
<div class="queue-capacity">
  {@render usage('Global', scheduler.global)}
  {@render usage('Non-timer', scheduler.non_timer)}
  {#each Object.entries(scheduler.pools) as [name, slots] (name)}{@render usage(name, slots, true)}{/each}
</div>
{#if scheduler.operations.length || rows.checks.length}
  <div class="gate-columns" aria-hidden="true"><span>Issue</span><span>Gate / repository</span><span>Status / detail</span></div>
  <ul class="gate-list" aria-label="Gate schedule and resource owners">
    {#each rows.owners as op (op.issue_id)}{@render row(op, undefined, op)}{/each}
    {#each rows.checks as { check, operation } (check.wait_id)}{@render row(check, check, operation)}{/each}
  </ul>
{:else}
  <p class="hint">No named gates waiting for a check. Manual waits never run here.</p>
{/if}
{#if deferred.length}
  <h2>Gate wakes awaiting worker capacity</h2>
  {#each deferred as issue (issue.id)}
    <p><a href={issueLink(route, issue.id)}><Meta kind="id" value={issue.id} /> {issue.title}</a> · Delivery deferred</p>
  {/each}
{/if}
