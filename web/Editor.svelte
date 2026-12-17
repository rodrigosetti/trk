<script lang="ts">
  import { onMount, tick, untrack, type Snippet } from 'svelte';
  import { catalog, detail, preview, Rejection, submit } from './api';
  import type { Catalog, Detail, Preview, Receipt, Snapshot } from './model';
  import { begin, differences, incompatible, issueOperation, reconcile, summary, titles, type Action } from './operations';
  import IssueFields from './IssueFields.svelte';
  import Meta from './Meta.svelte';

  let { action, token, actor, repositories, saved, cancel, expire, reloadEpics, pairForm }: {
    action: Action; token: string; actor: string; repositories: Snapshot['repositories'];
    saved: (receipt: Receipt) => void; cancel: () => void; expire: () => void; pairForm: Snippet;
    reloadEpics: () => void;
  } = $props();

  // This snapshot belongs to the draft, not to the live detail pane. Only an
  // explicit reconciliation can advance its revision, never an SSE refresh.
  const original = untrack(() => action.issue);
  const epic = untrack(() => action.epic);
  let issue = $state.raw(original);
  let draft = $state(begin(original));
  const kind = $derived(action.kind);
  const editing = $derived(kind === 'create' || kind === 'edit');
  const epicFields = $derived(kind === 'create_epic' || kind === 'edit_epic');
  const direct = $derived(epicFields || kind === 'archive_epic' || kind === 'note');
  let choices = $state.raw<Catalog>();
  const type = $derived(choices?.types.find(item => item.name === draft.type));
  const unavailable = $derived(editing && (!choices || !type || incompatible(type, choices)));
  let name = $state(epic?.name ?? '');
  let description = $state(epic?.description ?? '');
  const renaming = $derived(kind === 'edit_epic' && name !== epic?.name);
  const unchanged = $derived(kind === 'edit_epic' && !renaming && description === epic?.description);
  let note = $state('');
  let url = $state('');
  let label = $state('');
  let blocker = $state('');
  let message = $state('');
  let abandoned = $state(false);

  let dialog: HTMLDialogElement;
  let scroller: HTMLDivElement;
  let busy = $state('');
  let error = $state('');
  let latest = $state.raw<Detail>();
  let staleCatalog = $state(false);
  let staleEpic = $state(false);
  let review = $state.raw<{ body: string; result: Preview; items: [string, string][] }>();
  let pending = $state.raw<{ body: string; key: string }>();
  let discarding = $state(false);

  onMount(() => {
    const modal = dialog;
    modal.showModal();
    if (editing && !draft.checkout) void load();
    return () => modal.close();
  });

  function invalidate() {
    choices = undefined;
    staleCatalog = false;
    error = '';
  }

  function load() {
    return request('Reading catalog…', async () => {
      choices = await catalog(token, draft.checkout);
      if (!issue && !staleCatalog) draft.type = choices.default_type;
      staleCatalog = false;
    });
  }

  function useLatest() {
    if (!latest || !issue) return;
    if (editing) {
      const merged = reconcile(draft, issue, latest);
      if (merged.checkout !== draft.checkout) invalidate();
      draft = merged;
    }
    issue = latest;
    latest = undefined;
    error = '';
    scroller.scrollTop = 0;
  }

  function operation() {
    if (kind === 'create_epic') return { create_epic: { name, description } };
    if (epic) {
      const target = { name: epic.name, revision: epic.revision };
      if (kind === 'archive_epic') return { archive_epic: target };
      return { edit_epic: { ...target, new_name: name, description } };
    }
    if (kind === 'create' || kind === 'edit') return issueOperation(draft, issue, choices!);
    const target = { issue: issue!.id, revision: issue!.revision };
    const reason = message || undefined;
    switch (kind) {
      case 'note': return { note: { issue: target.issue, body: note } };
      case 'link': return { link: { ...target, url, label: label || undefined } };
      case 'unlink': return { unlink: { ...target, url: action.target } };
      case 'add_blocker': return { dependency: { ...target, blocker: blocker.trim(), remove: false } };
      case 'remove_blocker': return { dependency: { ...target, blocker: action.target, remove: true } };
      case 'claim': return { claim: target };
      case 'release': return { release: { ...target, message: reason } };
      case 'close': return { close: { ...target, message: reason, abandoned } };
      case 'reopen': return { reopen: { ...target, message: reason } };
    }
  }

  async function request(status: string, work: () => Promise<void>) {
    if (busy) return;
    busy = status;
    error = '';
    try {
      await work();
    } catch (failure) {
      const refusal = failure instanceof Rejection ? failure : undefined;
      if (refusal?.status === 401) return expire();
      if (pending && (!refusal || refusal.status >= 500)) {
        // A missing response is not a failed write. Keep the exact bytes and
        // UUID frozen until the server can return its recorded outcome.
        error = 'Outcome unknown. The change may already be saved. Retry this request here, not through the CLI.';
        return;
      }
      pending = undefined;
      review = undefined;
      error = refusal ? explain(refusal) : 'Could not reach the dashboard server. Try again.';
      if (refusal?.message === 'stale_catalog') staleCatalog = true;
      if (refusal?.message === 'stale_epic') {
        staleEpic = true;
        reloadEpics();
      }
      if (refusal?.message === 'stale_issue' && issue) {
        try {
          latest = await detail(issue.id, token, AbortSignal.timeout(15000));
        } catch (status) {
          if (status === 401) return expire();
          error += ' Could not read the latest version. Preview again to retry.';
        }
      }
    } finally {
      busy = '';
      await tick();
      if (dialog?.open && (error || review)) {
        scroller.scrollTop = 0;
        dialog.querySelector<HTMLElement>('[role="alert"], .review')?.focus();
      }
    }
  }

  function explain(failure: Rejection) {
    const code = failure.message;
    const reasons: Record<string, string> = {
      stale_issue: 'This issue changed. Compare the latest values with your draft below.',
      stale_catalog: 'The catalog changed. Reload it and review the fields before previewing again.',
      stale_epic: 'This epic changed. Cancel and reopen the current epic to review it before trying again.',
      not_claimant: 'Only the current claimant can do this. No claim was overridden.',
      not_permitted: 'Your session is not allowed to make this change.',
      cycle: 'This dependency would create a cycle. Choose another blocker.',
      blocked: 'Unfinished blockers prevent this action.',
      invalid_state: 'The issue is not in a state that permits this action.',
      invalid_field: epicFields
        ? 'Use a unique epic name starting with a lowercase letter, followed by lowercase letters, digits or hyphens.'
        : 'Check the selected type, required fields, tags and epic.',
      'HTTP 413': 'Request too large. Keep the entire change under 64 KiB.',
    };
    return `${reasons[code] ?? 'The server rejected this request.'} (${code})`;
  }

  function send(event: SubmitEvent) {
    event.preventDefault();
    if (busy || unavailable || latest || staleCatalog || staleEpic || unchanged || discarding) return;
    if (review || direct || pending) {
      pending ??= { body: review?.body ?? JSON.stringify(operation()), key: crypto.randomUUID() };
      const intent = pending;
      void request('Saving…', async () => saved(await submit(token, intent)));
    } else {
      const op = operation();
      if (!op) {
        error = 'Make a change before previewing.';
        scroller.scrollTop = 0;
        return;
      }
      const body = JSON.stringify(op);
      void request('Previewing…', async () => {
        const result = await preview(token, body);
        review = { body, result, items: summary(Object.values(op)[0]!) };
      });
    }
  }

  function dismiss() {
    if (busy) return;
    if (pending) discarding = true;
    else cancel();
  }
</script>

<dialog bind:this={dialog} aria-labelledby="action-title" oncancel={event => { event.preventDefault(); dismiss(); }}>
  <div class="editor-title">
    <div class="quiet">{actor}{#if issue} · <Meta kind="id" value={issue.id} />{/if}</div>
    <h1 id="action-title">{titles[kind]}</h1>
    {#if epic}<Meta kind="epic" value={epic.name} />{/if}
    {#if issue}<div class="hint">{issue.title}</div>{/if}
  </div>
  {#if !token}
    {@render pairForm()}
  {/if}
  <form class="editor" autocomplete="off" onsubmit={send}>
    <div class="edit-scroll" bind:this={scroller} hidden={!token}>
      {#if error}<p role="alert" tabindex="-1">{error}</p>{/if}
      {#if latest && issue}
        <div class="context conflict">
          <strong>Latest · {latest.title} · <Meta kind="state" value={latest.state} closeReason={latest.close_reason} /></strong>
          <dl>
            {#each differences(issue, latest) as change}
              <dt>{change.key}</dt><dd><del>{change.before || 'None'}</del> → {change.after || 'None'}</dd>
            {/each}
          </dl>
          <p>Keep your edits on top of the latest revision. Unedited values will follow the server. Review any conflicts before confirming.</p>
          <button type="button" onclick={useLatest}>Use latest revision</button>
        </div>
      {/if}
      {#if staleCatalog}
        <button type="button" disabled={!!busy} onclick={load}>Reload catalog</button>
      {/if}
      {#if review}
        <div class="review" tabindex="-1">
          <div class="eyebrow">{pending ? 'Submitted · awaiting outcome' : 'Preview · not yet submitted'}</div>
          <h2>{review.result.title}</h2>
          <div class="outcome">
            {#if issue}<Meta kind="state" value={issue.state} closeReason={issue.close_reason} /> → {/if}
            <Meta kind="state" value={review.result.state} /> · <strong>{review.result.ready ? 'Ready' : 'Not ready'}</strong>
          </div>
          {#if choices}<Meta kind="repo" value={choices.checkout} />{/if}
          {#if issue?.content.kind === 'legacy_description' && editing}
            <p>{draft.convert ? 'Replaces the legacy description with named fields.' : 'Preserves the legacy description.'}</p>
          {/if}
          <dl>
            {#each review.items as [key, value]}<dt>{key}</dt><dd>{value}</dd>{/each}
          </dl>
        </div>
      {/if}
      <fieldset hidden={!!review} disabled={!!busy || !!pending || !!latest || staleCatalog || staleEpic}>
        {#if editing}
          <IssueFields {issue} bind:draft {repositories} {choices} {load} {invalidate} />
        {:else if epicFields}
          {#if kind === 'create_epic'}<p>Epics are shared across all checkouts and independent work.</p>{/if}
          <label>Name<input required spellcheck="false" bind:value={name} /></label>
          <label>Description<textarea rows="4" bind:value={description}></textarea></label>
          {#if renaming}<p class="reason">Saved filters and bookmarks using “{epic?.name}” will not be rewritten.</p>{/if}
        {:else if kind === 'archive_epic'}
          <p>Existing issues stay in this epic, but new issues cannot be assigned to it. Use Show archived on the Epics tab to find it and browse its members.</p>
        {:else if kind === 'note'}
          <label>Note<textarea rows="6" required bind:value={note}></textarea></label>
        {:else if kind === 'link'}
          <label>URL<input required type="url" placeholder="https://" bind:value={url} /></label>
          <label>Label<input bind:value={label} /></label>
          <div class="hint">Submitting an existing URL updates its label.</div>
        {:else if kind === 'unlink'}
          <p>Remove {action.target} from this issue?</p>
        {:else if kind === 'add_blocker'}
          <label>Blocker ID<input required spellcheck="false" bind:value={blocker} /></label>
        {:else if kind === 'remove_blocker'}
          <p>Remove <Meta kind="id" value={action.target} /> as a blocker of <Meta kind="id" value={issue?.id} />?</p>
        {:else if kind === 'claim'}
          <p>Claim this work as {actor}. This does not launch a session.</p>
        {:else}
          {#if kind === 'close'}<label class="check"><input type="checkbox" bind:checked={abandoned} />Abandoned</label>{/if}
          <label>Message<textarea rows="4" bind:value={message}></textarea></label>
        {/if}
      </fieldset>
      {#if issue && (kind === 'add_blocker' || kind === 'remove_blocker')}
        <p><Meta kind="id" value={issue.id} /> requires {issue.blocker_mode === 'all' ? 'all blockers' : 'one blocker'} to finish as done. Abandoned blockers never count. No blockers satisfies either mode.</p>
      {:else if issue && (kind === 'close' || kind === 'reopen')}
        <p>{kind === 'reopen' ? 'Clears closure or waiting details and returns this issue to open.' : abandoned ? 'Abandoned work does not satisfy downstream dependencies.' : 'Closing as done counts toward downstream dependencies.'}</p>
        {#if issue.deps.blocks.length}
          <div class="hint">May change readiness for {#each issue.deps.blocks as edge, i (edge.id)}{#if i}, {/if}<Meta kind="id" value={edge.id} />{/each}.</div>
        {/if}
      {:else if kind === 'release'}
        <p>Return this issue to open and end the claim. This does not stop a running session.</p>
      {/if}
    </div>
    <div class="actions editor-bar">
      {#if discarding}
        <div class="reason">Discarding loses this request’s retry key. Check the {epicFields || epic ? 'Epics tab' : 'issue history'} before doing anything else.</div>
        <button type="button" class="secondary" onclick={cancel}>Discard retry</button>
        <button type="button" onclick={() => discarding = false}>Keep request</button>
      {:else}
        <button type="button" class="secondary" disabled={!!busy} onclick={dismiss}>Cancel</button>
        {#if token}
          {#if busy}
            <span role="status">{busy}</span>
          {:else}
            {#if review && !pending}<button type="button" class="secondary" onclick={() => review = undefined}>Back</button>{/if}
            <button type="submit" aria-label={!pending && kind === 'edit_epic' ? 'Save changes' : undefined}
              disabled={unavailable || !!latest || staleCatalog || staleEpic || unchanged}>
              {pending ? 'Retry same request' : kind === 'edit_epic' ? 'Save' : kind === 'archive_epic' ? 'Archive' : review || direct ? 'Confirm' : 'Preview'}
            </button>
          {/if}
        {/if}
      {/if}
    </div>
  </form>
</dialog>
