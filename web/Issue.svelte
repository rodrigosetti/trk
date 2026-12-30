<script lang="ts">
  import { detail } from './api';
  import { graphLink } from './graph';
  import { issueLink, timestamp, type Detail, type Link, type SessionAction, type SessionNotice, type Snapshot } from './model';
  import type { Action, IssueAction } from './operations';
  import Sessions from './Sessions.svelte';
  import GateProgress from './GateProgress.svelte';
  import Meta from './Meta.svelte';

  let { id, route, token, snapshot, expire, refresh, actor, start, steer, sessionNotice, live }: {
    live: boolean;
    id: string; route: URLSearchParams; token: string; snapshot: Snapshot; expire: () => void;
    refresh: number; actor: string; start: (action: Action) => void;
    steer?: (action: SessionAction) => void; sessionNotice?: SessionNotice;
  } = $props();
  let issue = $state.raw<Detail>();
  let message = $state('Loading issue…');
  let retry = $state(0);
  const result = $derived(issue?.waiting?.result ?? issue?.gate_result);
  const row = $derived(snapshot.issues.find(item => item.id === id));
  const check = $derived(snapshot.queue.scheduler.checks.find(item => item.wait_id === issue?.waiting?.wait_id));
  const operation = $derived(snapshot.queue.scheduler.operations.find(item =>
    item.issue_id === id && item.kind === 'gate' && (item.wait_id === check?.wait_id || (!item.wait_id && check?.phase === 'running'))));

  $effect(() => {
    // A new dashboard object includes reconnects with the same content token.
    void snapshot;
    void refresh;
    void retry;
    const controller = new AbortController();
    const { signal } = controller;
    detail(id, token, signal).then(data => {
      if (signal.aborted) return;
      issue = data;
      message = '';
    }).catch(status => {
      if (signal.aborted) return;
      if (status === 401) return expire();
      issue = undefined;
      message = status === 404 ? `Issue #${id} not found.` : 'Could not read this issue.';
    });
    return () => controller.abort();
  });

  function act(kind: IssueAction, target?: string) {
    if (issue) start({ kind, issue, target });
  }

  function safeURL(link: Link) {
    if (link.url && !link.warning) {
      const url = URL.parse(link.url);
      if (url && ['http:', 'https:'].includes(url.protocol) && !url.username && !url.password) return url;
    }
    return null;
  }
</script>

{#snippet external(link: Link)}
  {@const url = safeURL(link)}
  {#if url}
    <a href={url.href} target="_blank" rel="noopener noreferrer">{link.label ?? url.href} ↗</a>
    {#if link.label}<span class="hint"> {url.host}</span>{/if}
  {:else}
    {link.label ?? link.url} · {link.warning ?? 'Link unavailable'}
  {/if}
{/snippet}

{#if issue}
  <div class="issue-heading issue-detail-heading">
    <Meta kind="priority" value={issue.priority} />
    <Meta kind="id" value={issue.id} />
    <h1 id="issue-title" class="issue-title" tabindex="-1">{issue.title}</h1>
    <Meta kind="state" value={issue.state} closeReason={issue.close_reason} />
  </div>
  <div class="metadata">
    <Meta kind="type" value={issue.type} />
    {#each issue.tags as tag}<Meta kind="tag" value={tag} />{/each}
    {#if issue.epic}<Meta kind="epic" value={issue.epic} />{/if}
    <Meta kind="repo" value={issue.repository?.primary_root} />
    {#if issue.difficulty}<Meta kind="difficulty" value={issue.difficulty} />{/if}
  </div>
  <div class="hint">{issue.derived.ready ? 'Ready' : 'Not ready'} · Blocker mode: {issue.blocker_mode}</div>
  <div class="actions issue-actions">
    {#if actor}
      <button aria-label="Edit issue" onclick={() => act('edit')}>Edit</button>
      <button class="secondary" aria-label="Add note" onclick={() => act('note')}>+ Note</button>
      <button class="secondary" aria-label="Add link" onclick={() => act('link')}>+ Link</button>
      <button class="secondary" aria-label="Add blocker" onclick={() => act('add_blocker')}>+ Blocker</button>
      {#if issue.derived.ready}
        <button class="secondary" onclick={() => act('claim')}>Claim</button>
      {:else if issue.state === 'claimed'}
        <button class="secondary" onclick={() => act('release')}>Release</button>
      {/if}
      {#if issue.state !== 'closed'}
        <button class="secondary" aria-label="Close issue" onclick={() => act('close')}>Close</button>
      {/if}
      {#if issue.state === 'closed' || issue.state === 'waiting'}
        <button class="secondary" onclick={() => act('reopen')}>Reopen</button>
      {/if}
    {/if}
    <a aria-label="Dependency graph" href={graphLink(route, issue.id, 'incoming')}>Graph</a>
    {#if issue.references.length}<button class="inline" onclick={() => document.getElementById('mentions')?.focus()}>Mentions</button>{/if}
  </div>
  {#if steer}
    <Sessions {issue} {route} {token} {expire} {steer} notice={sessionNotice} issueResultId={result?.result_id} />
  {/if}
  {#if issue.waiting}
    <h3><Meta kind="gate" value={issue.waiting.gate} /></h3>
    {#if issue.waiting.resumption}
      <div>Resume queued · {issue.waiting.resumption} · Waiting for worker capacity. No claim restored.</div>
    {:else if check}
      {#if !live}<div class="reason">Last queue snapshot · reconnecting</div>{/if}
      <GateProgress {check} {operation} {route} {live} />
    {:else if issue.waiting.phase}
      <div>{issue.waiting.phase}</div>
    {/if}
    <p>{issue.waiting.pending_work}</p>
    {#if !issue.waiting.resumption && issue.waiting.next_run_at && (check?.phase !== 'scheduled' || check.next_run_at !== issue.waiting.next_run_at)}
      <div>Next check <time class="quiet" datetime={issue.waiting.next_run_at}>{timestamp(issue.waiting.next_run_at)}</time></div>
    {/if}
    {#if issue.waiting.on_pass}<div>On pass: {issue.waiting.on_pass}</div>{/if}
  {/if}
  {#if row?.attention.length}<p class="reason">{row.attention.join(' · ')}</p>{/if}
  {#if issue.claim}<p class="quiet">Claimed by {issue.claim.actor}{#if issue.claim.worktree}<br /><code>{issue.claim.worktree}</code>{/if}</p>{/if}
  {#if result}
    {@const evidence = result.evidence}
    <h3>Gate evidence · <Meta kind="gate" value={result.accepted.gate} /></h3>
    <time class="quiet" datetime={result.finished_at}>{timestamp(result.finished_at)}</time>
    {#if evidence.kind === 'observation'}
      {@const observation = evidence.observation}
      <p><b>{observation.outcome}</b> · {observation.summary}</p>
      {#if observation.primary_link}{@render external(observation.primary_link)}{/if}
      <dl>
        {#each Object.entries(observation.facts) as [name, fact]}
          <dt>{result.accepted.display.fields.find(field => field.key === name)?.label ?? name}</dt>
          <dd>
            {#if fact.value !== null && typeof fact.value === 'object'}{@render external(fact.value)}
            {:else}{fact.value ?? fact.unknown_reason ?? 'Unknown'}{/if}
          </dd>
        {/each}
      </dl>
    {:else}
      <p>Runner error · <code>{evidence.error.code}</code></p><pre>{evidence.error.diagnostic.text}</pre>
    {/if}
    <details><summary>Full gate record</summary><pre>{JSON.stringify(result, null, 2)}</pre></details>
  {/if}
  {#if issue.links?.length}
    <h3>Links</h3>
    {#each issue.links as link}
      <div class="relation">
        <div>{@render external(link)}</div>
        {#if actor && link.url}
          <button class="inline" aria-label="Remove link" onclick={() => act('unlink', link.url!)}>Remove</button>
        {/if}
      </div>
    {/each}
  {/if}
  {#each (['blocked_by', 'blocks'] as const) as relation}
    {@const edges = issue.deps[relation]}
    {#if edges.length}
      <h3>{#if relation === 'blocked_by'}<Meta kind="blocker" />{:else}Blocks{/if}</h3>
      {#each edges as edge}
        <div class="issue-relation">
          <div class="issue-heading">
            <Meta kind="priority" value={edge.priority} />
            <a class="issue-label" href={issueLink(route, edge.id)} aria-label={`#${edge.id} ${edge.title}`}>
              <Meta kind="id" value={edge.id} />
              <span class="issue-title">{edge.title}</span>
            </a>
            <Meta kind="state" value={edge.state} closeReason={edge.close_reason} />
          </div>
          <div class="relation">
            <Meta kind="repo" value={edge.repository?.primary_root} />
            {#if actor && relation === 'blocked_by'}
              <button class="inline" aria-label="Remove blocker" onclick={() => act('remove_blocker', edge.id)}>Remove</button>
            {/if}
          </div>
        </div>
      {/each}
    {/if}
  {/each}
  {#if issue.description}<p>{issue.description}</p>{/if}
  {#each issue.content.fields ?? [] as field}
    <h3>{field.replaceAll('_', ' ')}</h3><p>{issue.content.answers?.[field]}</p>
  {/each}
  {#if issue.references.length}
    <h3 id="mentions" tabindex="-1">Issue mentions</h3>
    <ul class="mentions">
      {#each issue.references as reference (reference.id)}
        <li><a href={issueLink(route, reference.id)} aria-label={reference.text ?? '#' + reference.id}>
          {#if reference.text && reference.text !== '#' + reference.id}{reference.text}
          {:else}<Meta kind="id" value={reference.id} />{/if}
        </a></li>
      {/each}
    </ul>
  {/if}
  {#if issue.notes.length}<h3>Notes · {issue.notes.length}</h3>{/if}
  {#each issue.notes as note (note.seq)}
    <div class="hint"><time datetime={note.at}>{timestamp(note.at)}</time> · {note.actor}</div>
    <p>{note.body}</p>
  {/each}
  <h3>History · {issue.events.length}</h3>
  {#each issue.events as event (event.seq)}
    <details class="activity">
      <summary><b>{event.op}</b> · <time class="quiet" datetime={event.at}>{timestamp(event.at)}</time><div class="hint">{event.actor}</div></summary>
      <pre>{JSON.stringify(event.payload, null, 2)}</pre>
    </details>
  {/each}
{:else}
  <p role="status">{message}</p>
  {#if message !== 'Loading issue…'}<button onclick={() => retry++}>Retry</button>{/if}
{/if}
