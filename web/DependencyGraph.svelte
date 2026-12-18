<script lang="ts">
  import { tick } from 'svelte';
  import { graphLink, indexGraph, traverse, type Direction } from './graph';
  import Help from './Help.svelte';
  import Meta from './Meta.svelte';
  import { repository, type GraphIssue, type Navigation, type Snapshot } from './model';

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
  function isDone(node: string) {
    const issue = graph.issues.get(node);
    return issue?.state === 'closed' && issue.close_reason === 'done';
  }

  function isBlocker(prerequisite: string, dependent: string) {
    const issue = graph.issues.get(dependent);
    return issue && issue.state !== 'closed' && !isDone(prerequisite) &&
      !(issue.blocker_mode === 'any' && graph.incoming.get(dependent)?.some(isDone));
  }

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

{#snippet metadata(issue: GraphIssue)}
  {@const repo = issue.repository_id ? repos.get(issue.repository_id) : undefined}
  <div class="metadata">
    <Meta kind="type" value={issue.type} />
    {#each issue.tags as tag (tag)}<Meta kind="tag" value={tag} />{/each}
    {#if issue.epic}<Meta kind="epic" value={issue.epic} />{/if}
    {#if repo}<Meta kind="repo" value={repository(repo)} title={repo.primary_root} />
    {:else}<span class="quiet">{repository(null)}</span>{/if}
    {#if !matches(issue.id)}<span class="quiet">Outside current filters</span>{/if}
  </div>
{/snippet}

{#snippet relation(from: string, to: string)}
  {#if direction === 'incoming'}
    {#if isBlocker(to, from)}<Meta kind="blocker" value="Blocked by" />
    {:else}<span class="quiet">Depends on</span>{/if}
  {:else}
    {#if isBlocker(from, to)}<Meta kind="blocker" value="Blocks" />
    {:else}<span class="quiet">Prerequisite for</span>{/if}
  {/if}
{/snippet}

{#if root}
  <div class="graph">
    <div class="eyebrow">Dependency graph</div>
    <h1 class="issue-heading" aria-label={root.title}>
      <Meta kind="priority" value={root.priority} />
      <Meta kind="id" value={root.id} />
      <span class="issue-title">{root.title}</span>
      <Meta kind="state" value={root.state} closeReason={root.close_reason} />
    </h1>
    {@render metadata(root)}
    <nav class="actions graph-nav" aria-label="Dependency direction">
      <a aria-current={direction === 'incoming' ? 'page' : undefined} href={graphLink(route, id, 'incoming')}>← Prerequisites</a>
      <a aria-current={direction === 'outgoing' ? 'page' : undefined} href={graphLink(route, id, 'outgoing')}>Dependents →</a>
    </nav>
    {#if direction === 'incoming'}
      <Help text={root.blocker_mode === 'all' ? 'All prerequisites must finish as done.' : 'Any one prerequisite must finish as done.'}>
        {#snippet children(description, trigger)}
          <label class="actions graph-mode" {@attach trigger}>
            <input type="checkbox" aria-describedby={description} bind:checked={onlyBlockers} onchange={() => { page = 0; target = ''; }} />
            Only unresolved blockers
          </label>
        {/snippet}
      </Help>
    {/if}
    {#if path.length}
      <h3 bind:this={pathHeading} tabindex="-1">{blockers ? 'Blocker' : 'Dependency'} path · {path.length - 1} hops</h3>
      <ol class="graph-path" aria-label="Shortest dependency path">
        {#each path as node, i (node)}
          <li class="metadata">
            {#if i}{@render relation(path[i - 1], node)}{/if}
            <a href={graphLink(route, node)} aria-label={'#' + node} title={graph.issues.get(node)?.title}><Meta kind="id" value={node} /></a>
          </li>
        {/each}
      </ol>
      <button class="inline" onclick={async () => { target = ''; await tick(); resultsHeading?.focus(); }}>Hide path</button>
    {/if}
    <div class="actions">
      <Help text="Grouped by shortest distance. Shared issues appear once; “Via” shows every connecting branch.">
        {#snippet children(description, trigger)}
          <!-- svelte-ignore a11y_no_noninteractive_tabindex (The heading is the keyboard trigger for graph results help.) -->
          <h3 {@attach trigger} bind:this={resultsHeading} tabindex="0" aria-describedby={description}>{walk.visits.length - 1} reachable {direction === 'incoming' ? blockers ? 'blockers' : 'prerequisites' : 'dependents'}</h3>
        {/snippet}
      </Help>
    </div>
    {#if visible.length}
      <ol class="graph-nodes" start={current * pageSize + 1}>
        {#each visible as visit, i (visit.id)}
          {@const issue = graph.issues.get(visit.id)!}
          <li>
            {#if i === 0 || visible[i - 1].hop !== visit.hop}<b class="graph-hop">{visit.hop} {visit.hop === 1 ? 'hop' : 'hops'}</b>{/if}
            <div class="issue-heading">
              <Meta kind="priority" value={issue.priority} />
              <Meta kind="id" value={issue.id} />
              <span class="issue-title"><a href={graphLink(route, issue.id)} aria-label={`#${issue.id} ${issue.title}`}>{issue.title}</a></span>
              <Meta kind="state" value={issue.state} closeReason={issue.close_reason} />
            </div>
            {@render metadata(issue)}
            <div class="metadata graph-branches">
              <span class="quiet">Via:</span>
              {#each walk.via.get(issue.id) ?? [] as branch (branch)}
                <span class="metadata"><Meta kind="id" value={branch} /> {@render relation(branch, issue.id)}</span>
              {/each}
            </div>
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
  <p role="status">Issue <Meta kind="id" value={id} /> not found.</p>
{/if}

<style>
  .issue-title a { color: inherit; }
  .graph-branches { margin-block: .25rem; }
</style>
