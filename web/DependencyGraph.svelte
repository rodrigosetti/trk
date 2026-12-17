<script lang="ts">
  import { tick } from 'svelte';
  import { graphLink, indexGraph, traverse, type Direction } from './graph';
  import Help from './Help.svelte';
  import { repository, type Navigation, type Snapshot } from './model';

  let { id, direction, route, navigation, repositories, matches }: {
    id: string; direction: Direction; route: URLSearchParams; navigation: Navigation;
    repositories: Snapshot['repositories']; matches: (id: string) => boolean;
  } = $props();
  let onlyBlockers = $state(false);
  let target = $state('');
  let page = $state(0);
  let pathHeading = $state<HTMLElement>();
  let resultsHeading = $state<HTMLElement>();
  const pageSize = 24;
  const graph = $derived(indexGraph(navigation));
  const repos = $derived(new Map(repositories.map(repo => [repo.id, repo])));
  const root = $derived(graph.issues.get(id));
  const blockers = $derived(direction === 'incoming' && onlyBlockers);
  const walk = $derived(traverse(graph, id, direction, blockers));
  const pages = $derived(Math.ceil((walk.visits.length - 1) / pageSize));
  const current = $derived(Math.max(0, Math.min(page, pages - 1)));
  const visible = $derived(walk.visits.slice(1 + current * pageSize, 1 + (current + 1) * pageSize));
  const path = $derived.by(() => {
    if (!target || !walk.visited.has(target)) return [];
    const path: string[] = [];
    for (let next: string | null = target; next !== null; next = walk.visited.get(next)!.parent) path.push(next);
    return path.reverse();
  });
  const arrow = $derived(direction === 'incoming' ? '←' : '→');

  async function showPath(next: string) {
    target = next;
    await tick();
    pathHeading?.focus();
  }

  async function showPage(next: number) {
    page = next;
    await tick();
    resultsHeading?.focus();
  }
</script>

{#if root}
  <div class="graph">
    <div class="eyebrow">Dependency graph · #{id}</div>
    <h1>{root.title}</h1>
    <p class="hint">{repository(repos.get(root.repository_id ?? '') ?? null)} · {root.close_reason ?? root.state}
      {#if !matches(id)} · Outside current filters{/if}</p>
    <nav class="actions graph-nav" aria-label="Dependency direction">
      <a aria-current={direction === 'incoming' ? 'page' : undefined} href={graphLink(route, id, 'incoming')}>← Prerequisites</a>
      <a aria-current={direction === 'outgoing' ? 'page' : undefined} href={graphLink(route, id, 'outgoing')}>Dependents →</a>
    </nav>
    {#if direction === 'incoming'}
      <div class="actions graph-mode">
        <label class="actions">
          <input type="checkbox" bind:checked={onlyBlockers} onchange={() => { page = 0; target = ''; }} />
          Only unresolved blockers
        </label>
        <Help label="About blocker mode" text={root.blocker_mode === 'all' ? 'All prerequisites must finish as done.' : 'Any one prerequisite must finish as done.'} />
      </div>
    {/if}
    {#if path.length}
      <h3 bind:this={pathHeading} tabindex="-1">{blockers ? 'Blocker' : 'Dependency'} path · {path.length - 1} hops</h3>
      <ol class="graph-path" aria-label="Shortest dependency path">
        {#each path as node, i (node)}
          <li>{#if i}<span aria-hidden="true">{arrow} </span>{/if}<a href={graphLink(route, node)} title={graph.issues.get(node)?.title}>#{node}</a></li>
        {/each}
      </ol>
      <button class="inline" onclick={async () => { target = ''; await tick(); resultsHeading?.focus(); }}>Hide path</button>
    {/if}
    <div class="actions">
      <h3 bind:this={resultsHeading} tabindex="-1">{walk.visits.length - 1} reachable {direction === 'incoming' ? blockers ? 'blockers' : 'prerequisites' : 'dependents'}</h3>
      <Help label="About graph results" text="Grouped by shortest distance. Shared issues appear once; “Via” shows every connecting branch." />
    </div>
    {#if visible.length}
      <ol class="graph-nodes" start={current * pageSize + 1}>
        {#each visible as visit, i (visit.id)}
          {@const issue = graph.issues.get(visit.id)!}
          <li>
            {#if i === 0 || visible[i - 1].hop !== visit.hop}<b class="graph-hop">{visit.hop} {visit.hop === 1 ? 'hop' : 'hops'}</b>{/if}
            <a href={graphLink(route, issue.id)}>#{issue.id} {issue.title}</a>
            <div class="hint">{repository(repos.get(issue.repository_id ?? '') ?? null)} · {issue.close_reason ?? issue.state}
              {#if !matches(issue.id)} · Outside current filters{/if}
            </div>
            <div class="hint">Via {walk.via.get(issue.id)?.map(id => '#' + id).join(', ')}</div>
            <div class="actions graph-node-actions">
              <button class="inline" aria-label={'Show path to #' + issue.id} onclick={() => showPath(issue.id)}>Show path</button>
              <a href={graphLink(route, issue.id, direction)} aria-label={'Center graph on #' + issue.id}>Center graph</a>
            </div>
          </li>
        {/each}
      </ol>
      {#if pages > 1}
        <nav class="actions" aria-label="Dependency graph pages">
          <button class="secondary" aria-label="Previous page" disabled={current === 0} onclick={() => showPage(current - 1)}>Previous</button>
          <span>Page {current + 1} of {pages}</span>
          <button class="secondary" aria-label="Next page" disabled={current + 1 === pages} onclick={() => showPage(current + 1)}>Next</button>
        </nav>
      {/if}
    {:else}
      <p>{blockers ? 'No unresolved blocker paths.' : 'No dependencies in this direction.'}</p>
    {/if}
  </div>
{:else}
  <p role="status">Issue #{id} not found.</p>
{/if}
