<script lang="ts">
  let { kind, value, closeReason, title }: {
    kind: 'id' | 'gate' | 'type' | 'tag' | 'repo' | 'epic' | 'priority' | 'state' | 'blocker' | 'difficulty';
    value?: string | null; closeReason?: string | null; title?: string;
  } = $props();
  const state = $derived(value === 'closed' ? closeReason ?? value : value);
  const bars = $derived(value === 'small' ? 1 : value === 'standard' ? 2 : value === 'hard' ? 3 : 0);
</script>

{#if kind === 'id'}
  <span class="meta-id machine" {title}>{value}</span>
{:else if kind === 'gate'}
  {#if value}<span class="meta-gate machine" {title}>{value}</span>
  {:else}<span class="quiet">Manual wait</span>{/if}
{:else if kind === 'type' || kind === 'tag' || kind === 'priority'}
  <span class={'meta-' + kind} data-priority={kind === 'priority' ? value : undefined} {title}>{value}</span>
{:else}
  <span class={'meta-symbol meta-' + kind} data-state={kind === 'state' ? state : undefined} {title}>
    <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      {#if kind === 'state'}
        <circle cx="8" cy="8" r="5.8" />
        {#if state === 'claimed'}<path d="M8 2.2a5.8 5.8 0 0 0 0 11.6Z" fill="currentColor" stroke="none" />
        {:else if state === 'waiting'}<path d="M8 4.8V8l2 1.4" />
        {:else if state === 'done'}<path d="m5.3 8 1.8 1.8 3.7-3.6" />
        {:else if state === 'abandoned'}<path d="m6 6 4 4m0-4-4 4" />{/if}
      {:else if kind === 'blocker'}
        <circle cx="8" cy="8" r="5.8" /><path d="m4 4 8 8" />
      {:else if kind === 'epic'}
        <path d="m1.5 5 6.5-3.5L14.5 5 8 8.5 1.5 5Zm0 3.2L8 11.7l6.5-3.5m-13 3.2L8 15l6.5-3.6" />
      {:else if kind === 'repo'}
        <path d="M3 11.8V3.5A1.5 1.5 0 0 1 4.5 2H13v9H4.5a1.5 1.5 0 0 0 0 3H13M6 2v9" />
      {:else if bars}
        <path d="M2 10h2.5v4H2z" fill="currentColor" stroke="none" />
        <path d="M6.75 6h2.5v8h-2.5z" fill="currentColor" opacity={bars >= 2 ? 1 : 0.3} stroke="none" />
        <path d="M11.5 2H14v12h-2.5z" fill="currentColor" opacity={bars === 3 ? 1 : 0.3} stroke="none" />
      {/if}
    </svg>
    <span>{kind === 'state' && state ? state[0].toUpperCase() + state.slice(1) : value ?? (kind === 'blocker' ? 'Blocked by' : 'No repository')}</span>
  </span>
{/if}
