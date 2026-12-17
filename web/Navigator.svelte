<script module lang="ts">
  export type Mode = 'commands' | 'epics' | 'views' | 'shortcuts';
  export interface Command { label: string; key?: string; run: () => void }
</script>

<script lang="ts">
  import { onMount } from 'svelte';
  import { issueMatches } from './graph';
  import Help from './Help.svelte';
  import type { Navigation } from './model';
  import type { SavedFilters } from './saved-filters';

  let { mode, commands, index, error, retry, close, pickIssue, pickEpic, pickView, browserViews, save, use, remove }: {
    mode: Mode; commands: Command[]; index?: Navigation; error: string; retry: () => void;
    close: () => void; pickIssue: (id: string) => void; pickEpic: (name: string) => void; pickView: (name: string) => void;
    browserViews: SavedFilters[]; save?: (name: string) => string; use: (filters: SavedFilters) => void; remove: (name: string) => string;
  } = $props();
  let dialog: HTMLDialogElement;
  let input = $state<HTMLInputElement>();
  let query = $state('');
  let name = $state('');
  let message = $state('');
  const title = $derived({ commands: 'Command palette', epics: 'Epics', views: 'Saved views', shortcuts: 'Keyboard shortcuts' }[mode]);
  const text = $derived(query.trim().toLowerCase());
  const matches = $derived.by(() => {
    if (!(mode === 'commands' && query.trim()) || !index) return [];
    const exact = query.trim().replace(/^#/, '');
    const found = index.issues.filter(issue => issueMatches(issue, query));
    const at = found.findIndex(issue => issue.id === exact);
    if (at > 0) found.unshift(...found.splice(at, 1));
    return found;
  });
  const actions = $derived(commands.filter(command => command.label !== title && command.label.toLowerCase().includes(text)));
  const epics = $derived(index?.epics.filter(epic => epic.name.includes(text) || epic.description.toLowerCase().includes(text)) ?? []);
  const views = $derived(index?.views.filter(view => view.toLowerCase().includes(text.replace(/^@/, ''))) ?? []);
  const localViews = $derived(browserViews.filter(view => view.name.toLowerCase().includes(text)));

  onMount(() => {
    dialog.showModal();
    input?.focus();
    return () => { if (dialog.open) dialog.close(); };
  });

  function move(event: KeyboardEvent) {
    if (!['ArrowDown', 'ArrowUp'].includes(event.key) || event.altKey || event.ctrlKey || event.metaKey) return;
    const items = Array.from(dialog.querySelectorAll<HTMLButtonElement>('.choice'));
    const current = items.findIndex(item => item === document.activeElement);
    if (document.activeElement !== input && current === -1) return;
    event.preventDefault();
    const next = current === -1 ? event.key === 'ArrowDown' ? items[0] : items.at(-1)
      : items[current + (event.key === 'ArrowDown' ? 1 : -1)];
    (next ?? input)?.focus();
    next?.scrollIntoView({ block: 'nearest' });
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    dialog.querySelector<HTMLButtonElement>('.choice')?.click();
  }

  function record(event: SubmitEvent) {
    event.preventDefault();
    const trimmed = name.trim();
    if (!save || !trimmed) return;
    message = save(trimmed);
    if (!message) name = '';
  }
</script>

<dialog class="navigator" bind:this={dialog} oncancel={event => { event.preventDefault(); close(); }} onkeydown={move} aria-labelledby="navigator-title">
  <div class="editor-title heading">
    <div class="actions heading-label">
      <h1 id="navigator-title">{title}</h1>
      {#if mode === 'views'}
        <Help label="About saved views" text="Configured trk queries. Issue filters and search narrow their results." />
      {/if}
    </div>
    <button class="secondary" onclick={close}>Close</button>
  </div>
  {#if mode !== 'shortcuts'}
    <form class="navigator-search" onsubmit={submit}>
      <input type="search" aria-label={mode === 'commands' ? 'Search issues and commands' : `Find ${title.toLowerCase()}`}
        placeholder={mode === 'commands' ? 'Title, #exact ID, or command' : `Find ${title.toLowerCase()}`}
        bind:this={input} bind:value={query} />
    </form>
  {/if}
  <div class="edit-scroll navigator-results">
    {#if mode === 'commands'}
      {#each matches.slice(0, 30) as issue (issue.id)}
        <button class="choice" onclick={() => pickIssue(issue.id)}><span><code>#{issue.id}</code> {issue.title}</span><small>{issue.close_reason ?? issue.state}</small></button>
      {/each}
      {#if matches.length > 30}<p class="hint">Showing 30 of {matches.length} issues. Refine your search.</p>{/if}
      {#each actions as action (action.label)}
        <button class="choice" onclick={action.run}>{action.label}{#if action.key}<kbd>{action.key}</kbd>{/if}</button>
      {/each}
      {#if index && !matches.length && !actions.length}<p>No matches.</p>{/if}
    {:else if mode === 'epics'}
      {#each epics as epic (epic.name)}
        <button class="choice" onclick={() => pickEpic(epic.name)}>
          <span><b>{epic.name}</b>{#if epic.description}<span class="hint epic-description">{epic.description}</span>{/if}</span>
          <small>{epic.issue_count} issues{epic.archived_at ? ' · archived' : ''}</small>
        </button>
      {:else}{#if index}<p>No matching epics.</p>{/if}{/each}
    {:else if mode === 'views'}
      {#each views as view (view)}
        <button class="choice" onclick={() => pickView(view)}>@{view}</button>
      {:else}{#if index}<p>{index.views.length ? 'No matching views.' : 'No saved views. Define [views.NAME] in your trk configuration.'}</p>{/if}{/each}
      {#if save}
        <h3>Browser views</h3>
        {#each localViews as view (view.name)}
          <div class="saved-filter">
            <button class="choice" onclick={() => use(view)}>{view.name}</button>
            <button class="inline" aria-label={'Remove browser view ' + view.name} onclick={() => message = remove(view.name)}>Remove</button>
          </div>
        {/each}
        <form class="actions saved-filter-form" onsubmit={record}>
          <input aria-label="Browser view name" placeholder="Name current filters" maxlength="64" bind:value={name} />
          <button aria-label="Save current filters" disabled={!name.trim()}>Save</button>
        </form>
        {#if message}<p role="alert">{message}</p>{/if}
      {/if}
    {:else}
      <dl class="shortcut-list">
        {#each commands.filter(command => command.key) as action (action.label)}
          <dt><kbd>{action.key}</kbd></dt><dd>{action.label}</dd>
        {/each}
        <dt><kbd>↑ ↓ / J K</kbd></dt><dd>Move through the work list</dd>
        <dt><kbd>Tab / Shift Tab</kbd></dt><dd>Move between controls and links</dd>
        <dt><kbd>Enter</kbd></dt><dd>Open the focused result or choose the first palette result</dd>
        <dt><kbd>Esc</kbd></dt><dd>Close the dialog, leave the graph or return to work</dd>
        <dt><kbd>Browser Back</kbd></dt><dd>Return through visited issues, graphs and filter changes</dd>
      </dl>
    {/if}
    {#if mode !== 'shortcuts' && (mode !== 'commands' || text) && !index}
      {#if error}<p role="alert">{error}</p><button class="secondary" onclick={retry}>Retry</button>
      {:else}<p role="status">Loading navigation…</p>{/if}
    {/if}
  </div>
</dialog>
