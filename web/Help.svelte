<script lang="ts">
  import type { Snippet } from 'svelte';

  let { text, label, children }: {
    text: string; label: string; children?: Snippet<[string]>;
  } = $props();
  const id = $props.id();
  let anchor: HTMLSpanElement;
  let tooltip: HTMLSpanElement;
  let hovered = $state(false);
  let focused = $state(false);
  let pinned = $state(false);
  let dismissed = $state(false);
  const open = $derived(!dismissed && (hovered || focused || pinned));

  function place() {
    const { left, top, bottom, width } = anchor.getBoundingClientRect();
    const { offsetWidth, offsetHeight } = tooltip;
    tooltip.style.left = `${Math.max(8, Math.min(left + (width - offsetWidth) / 2, window.innerWidth - offsetWidth - 8))}px`;
    tooltip.style.top = `${Math.max(8, bottom + offsetHeight + 8 <= window.innerHeight ? bottom : top - offsetHeight)}px`;
  }

  function dismiss() {
    pinned = false;
    dismissed = true;
  }

  $effect(() => {
    if (!open) return;
    tooltip.showPopover();
    place();
    const events = new AbortController();
    const options = { capture: true, signal: events.signal };
    window.addEventListener('resize', place, options);
    window.addEventListener('scroll', place, options);
    window.addEventListener('pointerdown', event => {
      if (!event.composedPath().includes(anchor)) dismiss();
    }, options);
    window.addEventListener('keydown', event => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      dismiss();
    }, options);
    return () => {
      events.abort();
      tooltip.hidePopover();
    };
  });
</script>

<span class="help" role="presentation" bind:this={anchor}
  onpointerenter={event => {
    if (event.pointerType === 'touch') return;
    hovered = true;
    dismissed = false;
  }}
  onpointerleave={() => hovered = false}
  onfocusin={event => {
    focused = event.target instanceof HTMLElement && event.target.matches(':focus-visible');
    if (focused) dismissed = false;
  }}
  onfocusout={event => {
    if (event.relatedTarget instanceof Node && anchor.contains(event.relatedTarget)) return;
    focused = pinned = false;
  }}>
  {@render children?.(id)}
  <button class="secondary help-trigger" type="button" aria-label={label} aria-describedby={id} onclick={() => {
    if (pinned) dismiss();
    else { pinned = true; dismissed = false; }
  }}>?</button>
  <span class="help-tooltip" role="tooltip" {id} popover="manual" bind:this={tooltip}>{text}</span>
</span>
