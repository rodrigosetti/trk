<script lang="ts">
  import { onMount, tick, type Snippet } from 'svelte';
  import { gates, Rejection, runPreview, sessionAction } from './api';
  import type { Gates, NamedGate, RunPreview, SessionAction, SessionNotice } from './model';
  import Meta from './Meta.svelte';

  let { action, token, actor, saved, cancel, expire, pairForm }: {
    action: SessionAction; token: string; actor: string; saved: (notice: SessionNotice) => void;
    cancel: () => void; expire: () => void; pairForm: Snippet;
  } = $props();
  const titles = { launch: 'Launch session', wait: 'Set wait', send: 'Send message', resume: 'Resume session' };
  // The modal holds the original target and revision, independent of live refreshes.
  const issue = $derived(action.issue);
  const kind = $derived(action.kind);
  let dialog: HTMLDialogElement;
  let scroller: HTMLDivElement;
  let busy = $state('');
  let error = $state('');
  let pending = $state.raw<{ body: string; key: string }>();
  let discarding = $state(false);
  let plan = $state.raw<RunPreview>();
  let profile = $state('');
  let trusted = $state(false);
  let launchMessage = $state('');
  const launchNote = $derived(launchMessage.trim() ? launchMessage : undefined);
  const choice = $derived(plan?.profiles.find(item => item.name === profile));
  const reviewed = $derived(plan?.destination && plan.approval);
  let catalog = $state.raw<Gates>();
  let reference = $state('');
  const gate = $derived(catalog?.gates.find(item => item.reference === reference));
  let message = $state('');
  let allowPassWake = $state(false);
  const needsLoad = $derived((kind === 'launch' && !plan) || (kind === 'wait' && !catalog));
  const unavailable = $derived(kind === 'launch'
    ? reviewed ? !trusted : !choice
    : !message.trim());

  onMount(() => {
    const modal = dialog;
    modal.showModal();
    if (needsLoad) void load();
    return () => modal.close();
  });

  function load() {
    return request('Loading…', async () => {
      if (kind === 'launch') plan = await runPreview(token, issue.id);
      else catalog = await gates(issue.id, token);
    });
  }

  function explain(code: string) {
    const reasons: Record<string, string> = {
      bad_args: 'Check the selected profile or wait inputs.',
      ambiguous_reference: 'Rex needs a unique project folder name and at most one session with that exact name. Rename the conflicting checkout or Rex session, or use a different launcher.',
      not_permitted: 'This action is not allowed for this session.',
      stale_issue: 'The issue, configuration or destination changed. Review a fresh preview before launching.',
      invalid_state: 'The issue or session is no longer eligible. Inspect the current attempt.',
      invalid_field: kind === 'launch'
        ? 'Check the destination and launch message. If the message is too large or contains unsupported characters, shorten or edit it and check again.'
        : 'Check the gate inputs against the current configuration.',
      config_invalid: 'Check the selected repository, harness and launcher configuration.',
      not_found: 'The requested issue, session or destination was not found.',
      blocked: 'Unfinished blockers prevent this action.',
      'HTTP 413': 'Request too large. Shorten your message or inputs.',
    };
    return `${reasons[code] ?? 'Request refused. Inspect the issue and recorded session before trying again.'} (${code})`;
  }

  async function request(status: string, work: () => Promise<void>) {
    if (busy) return;
    busy = status;
    error = '';
    try {
      await work();
    } catch (failure) {
      const refusal = failure instanceof Rejection ? failure : undefined;
      if (failure === 401 || refusal?.status === 401) return expire();
      if (pending && (!refusal || refusal.status >= 500 || refusal.message === 'outcome_unknown')) {
        error = 'Outcome unknown. The action may already have happened. Do not submit a new request. Check this same request or inspect the recorded attempt.';
      } else {
        pending = undefined;
        error = refusal ? explain(refusal.message) : 'Could not load session options. Check the local server and try again.';
        if (reviewed) changeDestination();
      }
    } finally {
      busy = '';
      await tick();
      if (dialog?.open && (error || reviewed)) {
        scroller.scrollTop = 0;
        dialog.querySelector<HTMLElement>('[role="alert"], .review')?.focus();
      }
    }
  }

  function changeDestination() {
    if (plan) plan = { ...plan, approval: undefined, destination: undefined, rex_session: undefined };
    trusted = false;
  }

  function disabled(gate: NamedGate) {
    return gate.disabled_reason || (Object.values(gate.parameters).some(p => p.type === 'script') ? 'Script inputs require the CLI.' : '');
  }

  function wait(form: HTMLFormElement) {
    const base = { issue: issue.id, revision: issue.revision, reason: message };
    if (!gate) return { wait: base };
    const { parameters, constraints } = gate;
    const fields = new FormData(form);
    const inputs: [string, string | number][] = [];
    for (const [key, spec] of Object.entries(parameters)) {
      const value = fields.get(`param:${key}`);
      if (!value || typeof value !== 'string') continue;
      if (spec.type === 'integer' && (!/^-?\d+$/.test(value) || !Number.isSafeInteger(Number(value)))) {
        error = `Enter an exact whole number for ${key}.`;
        return;
      }
      inputs.push([key, spec.type === 'integer' ? Number(value) : value]);
    }
    const params = Object.fromEntries(inputs);
    for (const group of constraints.exactly_one) {
      if (group.filter(key => Object.hasOwn(params, key) || parameters[key].default != null).length !== 1) {
        error = `Provide exactly one of ${group.join(', ')}.`;
        return;
      }
    }
    return { wait: { ...base, gate: gate.reference, params,
      on_pass: fields.get('on_pass') || undefined, every: fields.get('every') || undefined } };
  }

  function operation(form: HTMLFormElement) {
    const id = issue.id;
    if (!('current' in action)) {
      if (action.kind === 'wait') return wait(form);
      return { launch: { issue: id, destination: plan!.destination, approval: plan!.approval, note: launchNote } };
    }
    const { run_id, generation, wait_id } = action.current;
    const target = { issue: id, run_id, generation };
    if (action.kind === 'send') return { send: { ...target, message } };
    return { resume: { ...target, wait_id, message, allow_pass_wake: allowPassWake } };
  }

  function submit(event: SubmitEvent & { currentTarget: HTMLFormElement }) {
    event.preventDefault();
    if (busy || !token || discarding) return;
    if (!pending) {
      if (needsLoad) return void load();
      if (unavailable) return;
      if (kind === 'launch' && !reviewed) {
        const destination = { profile };
        return void request('Checking destination…', async () => {
          plan = await runPreview(token, issue.id, destination, launchNote);
        });
      }
      const body = operation(event.currentTarget);
      if (!body) {
        scroller.scrollTop = 0;
        return;
      }
      pending = { body: JSON.stringify(body), key: crypto.randomUUID() };
    }
    const intent = pending;
    void request('Submitting…', async () => saved({ issue: issue.id, receipt: await sessionAction(token, intent) }));
  }

  function dismiss() {
    if (busy) return;
    if (pending) discarding = true;
    else cancel();
  }
</script>

<dialog bind:this={dialog} aria-labelledby="session-title" oncancel={event => { event.preventDefault(); dismiss(); }}>
  <div class="editor-title">
    <div class="eyebrow"><span class="quiet">{actor}</span> · <Meta kind="id" value={issue.id} /></div>
    <h1 id="session-title">{kind === 'wait' && issue.waiting ? 'Replace wait' : titles[kind]}</h1>
    <div class="hint">{issue.title}</div>
  </div>
  {#if !token}{@render pairForm()}{/if}
  <form class="editor" autocomplete="off" onsubmit={submit}>
    <div class="edit-scroll" bind:this={scroller} hidden={!token}>
      {#if error}<p role="alert" tabindex="-1">{error}</p>{/if}
      <fieldset disabled={!!busy || !!pending}>
        {#if kind === 'launch' && plan}
          {#if reviewed && plan.destination}
            <div class="review context" tabindex="-1">
              <div class="eyebrow">Destination · {pending ? 'Submitted' : 'Review before launch'}</div>
              <strong class="machine">{plan.destination.profile}</strong>
              {#if plan.rex_session}
                · {plan.rex_session.decision === 'create' ? 'Create' : 'Reuse'} Rex session <code>{plan.rex_session.name}</code>
              {/if}
            </div>
          {:else}
            <label>Launcher profile
              <select required bind:value={profile}>
                <option value="" disabled>Choose a destination…</option>
                {#each plan.profiles as item}<option value={item.name}>{item.name}{item.rex ? ' · Rex' : ''}</option>{/each}
              </select>
            </label>
            {#if !plan.profiles.length}<div class="reason">No launcher profiles configured for this issue.</div>{/if}
            {#if choice?.rex}
              <div class="hint">Rex opens a new tab in the session named after this project’s folder. Independent issues use <code>trk-independent</code>.</div>
            {/if}
          {/if}
          <div class="review">
            <h2>Launch preview</h2>
            <dl class="launch-plan">
              <dt>Agent</dt><dd class="machine">{plan.agent} · {plan.harness}{plan.model ? ` · ${plan.model}` : ''}{plan.reasoning ? ` · ${plan.reasoning}` : ''}</dd>
              <dt>Workflow</dt><dd class="machine">{plan.routing.workflow}</dd>
              <dt>Repository</dt><dd>{#if plan.repository}<Meta kind="repo" value={plan.repository.primary_root} />{:else}None{/if}</dd>
              <dt>Workspace</dt><dd>{plan.workspace.kind} · <code>{plan.workspace.cwd}</code></dd>
              {#if plan.workspace.worktree}<dt>Worktree</dt><dd><code>{plan.workspace.worktree}</code></dd>{/if}
              {#if plan.workspace.configuration}<dt>Target configuration</dt><dd><code>{plan.workspace.configuration}</code></dd>{/if}
              <dt>Landing</dt><dd>{#if plan.routing.landing}<span class="machine">{plan.routing.landing}</span>{:else}None{/if}{#if plan.base} · Base: <span class="machine">{plan.base}</span>{/if}</dd>
              <dt>Trusted manifests</dt>
              {#each plan.manifests as source}
                <dd><code>{'File' in source ? source.File : `${source.Builtin.identifier}@${source.Builtin.version} · ${source.Builtin.manifest}`}</code></dd>
              {/each}
            </dl>
          </div>
          {#each plan.warnings as warning}<div class="reason">{warning}</div>{/each}
          <div class="context">
            Launching claims this issue and trusts executable launcher, verification and gate settings.
            {#if plan.repository} This includes the primary checkout’s <code>.trk/config.toml</code>, even if ignored by Git.{/if}
          </div>
          <div>
            <label>Launch message (optional)
              <textarea rows="3" bind:value={launchMessage} readonly={!!reviewed} aria-describedby="launch-message-hint"></textarea>
            </label>
            <div id="launch-message-hint" class="hint">
              Appended to the initial prompt for this run only.
              {#if reviewed}Choose Change destination to edit it.{/if}
            </div>
          </div>
          {#if reviewed}<label class="check"><input type="checkbox" required bind:checked={trusted} />I trust these settings and this destination.</label>{/if}
        {:else if kind === 'wait' && catalog}
          {#if issue.waiting}
            <div class="context conflict">Replace the accepted wait “{issue.waiting.pending_work}” (<Meta kind="gate" value={issue.waiting.gate ?? undefined} />) with a new wait identity. Earlier evidence remains historical.</div>
          {:else}
            <div class="context">Waiting ends your claim. It does not complete this issue or stop its terminal.</div>
          {/if}
          <label>Pending work<textarea rows="3" required bind:value={message}></textarea></label>
          <label>Condition
            <select bind:value={reference}>
              <option value="" disabled={!catalog.manual.available}>Manual · human decision</option>
              {#each catalog.gates as item}
                <option value={item.reference} disabled={!!disabled(item)}>{item.reference}{disabled(item) ? ' · unavailable' : ''}</option>
              {/each}
            </select>
          </label>
          {#if catalog.disabled_reason}<div class="hint">{catalog.disabled_reason}</div>{/if}
          {#each catalog.gates as item}
            {#if disabled(item)}<div class="hint"><Meta kind="gate" value={item.reference} /> · {disabled(item)}</div>{/if}
          {/each}
          {#if gate}
            {#key gate.reference}
              <div class="context"><Meta kind="gate" value={gate.reference} /> · {gate.description}
                <div class="hint">{gate.purpose} · Permissions: {#if gate.permissions.length}<span class="machine">{gate.permissions.join(', ')}</span>{:else}None{/if} · Availability checked on submission</div>
              </div>
              {#each gate.constraints.exactly_one as group}<strong>Provide exactly one of <span class="machine">{group.join(', ')}</span>.</strong>{/each}
              {#each Object.entries(gate.parameters) as [name, param]}
                <label><span class="machine">{name}</span> · {param.type}{param.required ? ' · required' : ''}
                  <input name={'param:' + name} required={param.required && param.default == null}
                    placeholder={param.default != null ? `Default: ${param.default}` : param.type === 'duration' ? '20m' : param.type === 'instant' ? 'RFC3339 with offset' : ''} />
                  <span class="hint">{param.description}{param.min != null ? ` · Min ${param.min}` : ''}{param.max != null ? ` · Max ${param.max}` : ''}{param.max_bytes ? ` · Max ${param.max_bytes} bytes` : ''}</span>
                </label>
              {/each}
              {#if gate.purpose === 'completion'}
                <label>On pass<select name="on_pass" value={gate.default_on_pass}>
                  <option value="close">Close with completion evidence</option><option value="wake">Wake for pending work</option>
                </select></label>
              {:else}<div>On pass: Wake for pending work</div>{/if}
              {#if gate.schedule?.repeat !== false}
                <label>Check interval (optional)<input name="every" placeholder={gate.interval ? `Default: ${gate.interval}` : 'e.g. 5m'} /></label>
              {/if}
            {/key}
          {:else}<div class="hint">No handler or scheduled check. A human decision is needed to continue.</div>{/if}
        {:else if 'current' in action}
          <div class="context">Run <code>{action.current.run_id}</code> · Generation {action.current.generation}
            {#if action.current.wait_id}<div class="hint">Wait <code>{action.current.wait_id}</code></div>{/if}
          </div>
          {#if kind === 'resume'}
            <div>Authorize the original live session to continue with a fresh claim. If worker capacity is full, the request stays queued without restoring the claim. No replacement will be started.</div>
            <label class="check"><input type="checkbox" bind:checked={allowPassWake} />Allow one additional successful pass-wake</label>
          {:else}
            <div>This sends marked text only. It cannot authorize chat resume or restore a claim.</div>
          {/if}
          <label>{kind === 'resume' ? 'Decision or instructions' : 'Message'}<textarea rows="5" required bind:value={message}></textarea></label>
          <div class="hint">Launcher delivery does not confirm harness acknowledgement or completion.</div>
        {/if}
      </fieldset>
    </div>
    <div class="actions editor-bar">
      {#if discarding}
        <div class="reason">Closing loses this request’s retry key. Inspect the session before taking another action.</div>
        <button type="button" class="secondary" onclick={cancel}>Discard retry</button>
        <button type="button" onclick={() => discarding = false}>Keep request</button>
      {:else}
        <button type="button" class="secondary" disabled={!!busy} onclick={dismiss}>Cancel</button>
        {#if token}
          {#if busy}<span role="status">{busy}</span>
          {:else}
            {#if reviewed && !pending}<button type="button" class="secondary" onclick={changeDestination}>Change destination</button>{/if}
            <button type="submit" disabled={!pending && !needsLoad && unavailable}>
              {pending ? 'Retry same request' : needsLoad ? 'Retry' : kind === 'launch' && !reviewed ? 'Check destination' : kind === 'wait' && issue.waiting ? 'Replace wait' : titles[kind]}
            </button>
          {/if}
        {/if}
      {/if}
    </div>
  </form>
</dialog>
