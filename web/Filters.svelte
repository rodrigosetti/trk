<script lang="ts">
  import { tick } from 'svelte';
  import { activeOnly, facets, label, options, type Facet, type Filters } from './filters';
  import type { GraphIssue, Row, Snapshot } from './model';
  import Meta from './Meta.svelte';

  let { snapshot, rows, history, filters, search, view, expanded = $bindable(), change, reset }: {
    snapshot: Snapshot; rows: Row[]; history?: GraphIssue[]; filters: Filters; search: string; view: string;
    expanded?: Facet; change: (key: Facet, values: string[]) => void; reset: () => void;
  } = $props();
  let query = $state('');
  const panel = $derived(facets.find(([key]) => key === expanded));
  const choices = $derived(expanded && history && options(expanded, snapshot, rows, history, filters, search, view));
  const needle = $derived(query.trim().toLowerCase());
  const active = $derived(activeOnly(filters, view));
  const chips = $derived(facets.flatMap(([key, title]) => filters[key].map(value => ({
    key, title, value, text: key === 'status' && value === 'all' ? 'All statuses' :
      key === 'status' && value === 'active' ? 'Active only' : label(key, value, snapshot),
  }))));

  async function show(key?: Facet) {
    const previous = expanded;
    query = '';
    expanded = key;
    await tick();
    if (key) document.getElementById('facet-panel')?.focus();
    else document.getElementById('work-' + previous)?.focus();
  }

  function toggle(key: Facet, value: string) {
    const values = filters[key].filter(item => key !== 'status' || (item !== 'active' && item !== 'all'));
    const next = values.includes(value) ? values.filter(item => item !== value) : [...values, value];
    change(key, key === 'status' && !next.length ? ['all'] : next);
  }
</script>

{#snippet optionLabel(key: Facet, value: string, text: string)}
  {#if key === 'status' && value !== 'all' && value !== 'active'}
    <Meta kind="state" {value} />
  {:else if key !== 'status' && (!(key === 'repo' || key === 'epic' || key === 'tag') || value !== 'none') &&
    !(key === 'repo' && !snapshot.repositories.some(repo => repo.id === value))}
    <Meta kind={key} value={text} />
  {:else}
    {text}
  {/if}
{/snippet}

<div class="facets" role="group" aria-label="Issue filters">
  {#each facets as [key, title]}
    {@const count = filters[key].length}
    <button class="secondary" class:applied={count} id={'work-' + key} aria-expanded={key === expanded}
      aria-controls={key === expanded ? 'facet-panel' : undefined} onclick={() => show(key === expanded ? undefined : key)}>
      {title}
      {#if key === 'status' && active}<span>Active</span>
      {:else if key === 'status' && filters.status.includes('all')}<span>All</span>
      {:else if count}<span>{count}</span>{/if}
    </button>
  {/each}
</div>
{#if panel}
  {@const [key, title, plural] = panel}
  {@const selected = filters[key]}
  <div id="facet-panel" class="facet-panel" role="group" aria-label={title + ' options'} tabindex="-1">
    <div class="actions">
      <b>{title}</b><span class="hint">Match any</span>
      <button class="inline" onclick={() => show()}>Done</button>
    </div>
    {#if choices}
      {#if choices.items.length > 6 || query}
        <input type="search" aria-label={'Find ' + plural} placeholder={'Find ' + plural} bind:value={query} />
      {/if}
      <div class="facet-presets">
        <button class="secondary" aria-pressed={key === 'status' ? !active && (!selected.length || selected.includes('all')) : !selected.length}
          onclick={() => change(key, key === 'status' ? ['all'] : [])}>All {plural} <span>{choices.all}</span></button>
        {#if key === 'status'}
          <button class="secondary" aria-pressed={active} onclick={() => change(key, ['active'])}>Active only <span>{choices.active}</span></button>
        {/if}
      </div>
      <div class="facet-options" class:paths={key === 'repo'}>
        {#each choices.items.filter(item => !needle || item.label.toLowerCase().includes(needle) || item.path?.toLowerCase().includes(needle)) as item (item.value)}
          <label>
            <input type="checkbox" value={item.value} checked={selected.includes(item.value)} onchange={() => toggle(key, item.value)} />
            <span>{@render optionLabel(key, item.value, item.label)}{#if item.path}<span class="hint machine">{item.path}</span>{/if}</span>
            <span class="facet-count">{item.count}</span>
          </label>
        {:else}<p class="hint">No matching {plural}.</p>{/each}
      </div>
    {:else}<p role="status">Loading counts…</p>{/if}
  </div>
{/if}
{#if chips.length || search || view}
  <div class="actions filter-chips">
    {#each chips as chip}
      <button class="secondary" aria-label={'Remove ' + chip.title + ': ' + chip.text}
        onclick={() => change(chip.key, filters[chip.key].filter(item => item !== chip.value))}>
        {@render optionLabel(chip.key, chip.value, chip.text)} <span aria-hidden="true">×</span>
      </button>
    {/each}
    <button class="inline" onclick={reset}>Reset filters</button>
  </div>
{/if}
