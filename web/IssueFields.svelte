<script lang="ts">
  import Help from './Help.svelte';
  import type { Catalog, Detail, Snapshot } from './model';
  import { incompatible, list, needsConversion, type Draft } from './operations';

  let { issue, draft = $bindable(), repositories, choices, load, invalidate }: {
    issue?: Detail; draft: Draft; repositories: Snapshot['repositories']; choices?: Catalog;
    load: () => void; invalidate: () => void;
  } = $props();
  const blockerModeId = $props.id();
  const type = $derived(choices?.types.find(item => item.name === draft.type));
  const legacy = $derived(issue?.content.kind === 'legacy_description');
  const selected = $derived(list(draft.tags));

  function toggle(tag: string) {
    draft.tags = (selected.includes(tag) ? selected.filter(name => name !== tag) : [...selected, tag]).join(', ');
  }
</script>

<label>Title<input required bind:value={draft.title} /></label>
<div class="context">
  <label>Checkout path
    <input list="checkouts" placeholder="No repository" spellcheck="false" bind:value={draft.checkout} oninput={invalidate} />
  </label>
  <datalist id="checkouts">
    {#each repositories as repo}<option value={repo.primary_root}></option>{/each}
  </datalist>
  {#if draft.checkout}
    <p class="hint">Use an absolute path. Loading trusts the primary checkout’s <code>.trk/config.toml</code>, even if ignored. It can set executable instructions for future runs, checks and automation.</p>
    {#if choices}
      <div class="hint">Primary checkout · <strong>{choices.checkout}</strong></div>
    {:else}
      <button type="button" onclick={load}>Trust and load</button>
    {/if}
  {:else}
    <p class="hint">{issue?.repository ? 'Detach this issue from its checkout.' : 'No repository · independent of dashboard filters.'} Enter a path to use a checkout.</p>
    {#if !choices}<button type="button" class="secondary" onclick={load}>Load independent</button>{/if}
  {/if}
</div>
{#if choices}
  {@const catalog = choices}
  {#if legacy || (type && needsConversion(issue, type))}
    <div class="context">
      {#if legacy}
        <strong>Legacy description</strong>
        <p>{issue?.description}</p>
      {:else}
        <strong>Saved fields differ from this catalog</strong>
        {#each issue?.content.fields ?? [] as name}<p>{name}: {issue?.content.answers?.[name]}</p>{/each}
      {/if}
      <label class="check"><input type="checkbox" bind:checked={draft.convert}
        onchange={event => { if (!event.currentTarget.checked && issue) draft.type = issue.type; }} />
        {legacy ? 'Convert to named fields' : 'Replace saved fields'}
      </label>
      <div class="hint">{draft.convert ? 'Saving replaces the original content with the complete answers below.' : 'The original content will be preserved.'}</div>
    </div>
  {/if}
  <label>Type
    <select aria-label="Type" bind:value={draft.type} disabled={legacy && !draft.convert} required>
      {#if !type}<option value={draft.type} disabled>{draft.type} · unavailable</option>{/if}
      {#each catalog.types as entry}
        {@const disabled = incompatible(entry, catalog)}
        <option value={entry.name} {disabled}>{entry.name}{disabled ? (entry.repository === 'required' ? ' · checkout required' : ' · independent only') : ''}</option>
      {/each}
    </select>
  </label>
  {#if !type || incompatible(type, catalog)}
    <div class="reason">Choose a type available in this context or change the checkout.</div>
  {:else if draft.convert || !needsConversion(issue, type)}
    {#if issue && issue.type !== type.name}
      <div class="hint">Changing type replaces the complete answer set. Only the fields below will be saved.</div>
    {/if}
    {#each type.fields as field (field)}
      <label class="answer">{field}<textarea required rows="3" bind:value={draft.answers[field]}></textarea></label>
    {/each}
  {/if}
  <div class="form-grid">
    <label>Priority<select aria-label="Priority" bind:value={draft.priority}>
      {#each ['P0', 'P1', 'P2', 'P3'] as priority}<option>{priority}</option>{/each}
    </select></label>
    <label>Difficulty<select aria-label="Difficulty" bind:value={draft.difficulty}>
      <option value="">Unset</option>
      {#each ['small', 'standard', 'hard'] as difficulty}<option>{difficulty}</option>{/each}
    </select></label>
    <label>Epic<select aria-label="Epic" bind:value={draft.epic}>
      <option value="">No epic</option>
      {#if draft.epic && !catalog.epics.includes(draft.epic)}
        <option value={draft.epic}>{draft.epic} · inactive</option>
      {/if}
      {#each catalog.epics as epic}<option value={epic}>{epic}</option>{/each}
    </select></label>
  </div>
  <div>
    <label>Tags<input placeholder="Comma-separated names" bind:value={draft.tags} /></label>
    {#if catalog.tags.length}
      <div class="actions tag-list">
        {#each catalog.tags as tag}
          <button type="button" aria-pressed={selected.includes(tag)} onclick={() => toggle(tag)}>{tag}</button>
        {/each}
      </div>
    {/if}
  </div>
  <div class="blocker-mode">
    <label for={blockerModeId}>Blocker mode</label>
    <Help text={`${draft.blocker_mode === 'all' ? 'Every blocker must finish as done.' : 'One blocker finishing as done is enough.'} Abandoned blockers never count. No blockers satisfies either mode.`}>
      {#snippet children(description, trigger)}
        <select {@attach trigger} id={blockerModeId} aria-describedby={description} bind:value={draft.blocker_mode}>
          <option value="all">all</option><option value="any">any</option>
        </select>
      {/snippet}
    </Help>
  </div>
  {#if !issue}
    <div class="form-grid">
      <label>Blocked by<input placeholder="ID, ID" spellcheck="false" bind:value={draft.blocked_by} /></label>
      <label>Blocks<input placeholder="ID, ID" spellcheck="false" bind:value={draft.blocks} /></label>
    </div>
  {/if}
{/if}
