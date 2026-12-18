<script lang="ts">
  import { untrack, type Snippet } from 'svelte';
  import type { Attachment } from 'svelte/attachments';

  let { text, children }: { text: string; children: Snippet<[string, Attachment<HTMLElement>]> } = $props();
  const id = $props.id();
  let anchor = $state<HTMLElement>();
  let tooltip: HTMLSpanElement;
  let hovered = $state(false);
  let focused = $state(false);
  let dismissed = $state(false);
  const open = $derived(!dismissed && (hovered || focused));

  function place(anchor: HTMLElement) {
    const { left, top, bottom, width } = anchor.getBoundingClientRect();
    const { offsetWidth, offsetHeight } = tooltip;
    tooltip.style.left = `${Math.max(8, Math.min(left + (width - offsetWidth) / 2, window.innerWidth - offsetWidth - 8))}px`;
    tooltip.style.top = `${Math.max(8, bottom + offsetHeight + 8 <= window.innerHeight ? bottom : top - offsetHeight)}px`;
  }

  function enter(event: PointerEvent) {
    if (event.pointerType === 'touch') return;
    hovered = true;
    if (event.relatedTarget !== tooltip) dismissed = false;
  }

  function leave(event: PointerEvent) {
    const next = event.relatedTarget;
    if (next instanceof Node && (anchor?.contains(next) || tooltip.contains(next))) return;
    hovered = false;
  }

  const trigger: Attachment<HTMLElement> = node => {
    anchor = node;
    const events = new AbortController();
    const options = { signal: events.signal };
    node.addEventListener('pointerenter', enter, options);
    node.addEventListener('pointerleave', leave, options);
    // Removing a focused control can dispatch focusout synchronously during rendering.
    node.addEventListener('focusin', event => untrack(() => {
      focused = event.target instanceof HTMLElement && event.target.matches(':focus-visible');
      if (focused) dismissed = false;
    }), options);
    node.addEventListener('focusout', () => untrack(() => focused = false), options);
    return () => events.abort();
  };

  $effect(() => {
    const node = anchor;
    if (!open || !node) return;
    const reposition = () => place(node);
    tooltip.showPopover();
    reposition();
    const events = new AbortController();
    const options = { capture: true, signal: events.signal };
    window.addEventListener('resize', reposition, options);
    window.addEventListener('scroll', reposition, options);
    window.addEventListener('pointerdown', event => {
      const path = event.composedPath();
      if (!path.includes(node) && !path.includes(tooltip)) dismissed = true;
    }, options);
    window.addEventListener('keydown', event => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      dismissed = true;
    }, options);
    return () => {
      events.abort();
      tooltip.hidePopover();
    };
  });
</script>

{@render children(id, trigger)}
<span class="help-tooltip" role="tooltip" {id} popover="manual" bind:this={tooltip}
  onpointerenter={event => { if (event.pointerType !== 'touch') hovered = true; }}
  onpointerleave={leave}>{text}</span>
