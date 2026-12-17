<script lang="ts">
  import { flushSync, onMount } from 'svelte';
  import { draw } from './terminal-grid';
  import { keyboard, specialKey, type Input } from './terminal-input';
  import type { Screen } from './terminal-worker';

  let { target, token, expire, close }: {
    target: { issue: string; run_id: string; generation: number }; token: string;
    expire: () => void; close: () => void;
  } = $props();
  let panel: HTMLDivElement, viewport: HTMLDivElement, grid: HTMLDivElement, sample: HTMLDivElement;
  let input: HTMLTextAreaElement, closeButton: HTMLButtonElement;
  let worker: Worker | undefined, socket: WebSocket | undefined;
  let status = $state('Connecting…'), error = $state(''), warning = $state('');
  let fullscreen = $state(false), live = $state(false), history = $state(false);
  let exit = $state<number>();
  let rows = 0, initial = true, active = true, mine = false, requested = '';
  const endings: Record<number, string> = {
    1000: 'Terminal disconnected.', 4400: 'Terminal input rejected.', 4403: 'Terminal access denied.',
    4406: 'Incompatible Rex terminal protocol.', 4408: 'Terminal connection timed out.',
    4409: 'Terminal unavailable for this attempt. Refresh the session.',
  };
  const keys = [['Esc', 'Escape'], ['Tab', 'Tab'], ['↑', 'ArrowUp'], ['↓', 'ArrowDown'],
    ['←', 'ArrowLeft'], ['→', 'ArrowRight'], ['Ctrl+C', 'KeyC']];

  function finish(reason: string) {
    worker?.terminate();
    worker = undefined;
    if (socket?.readyState === WebSocket.OPEN && live) socket.send('"detach"');
    socket?.close();
    socket = undefined;
    live = mine = active = history = false;
    exit = undefined;
    requested = warning = '';
    error = reason;
    input.value = '';
    grid.replaceChildren();
  }

  // A resize is a take, not a hint. Never echo server geometry, steal on
  // focus/visibility restoration, or resize an observing browser on reflow.
  function fit() {
    if (!active || !live || document.hidden || socket?.readyState !== WebSocket.OPEN) return;
    const cell = sample.getBoundingClientRect();
    const cols = Math.max(2, Math.min(500, Math.floor(viewport.clientWidth / cell.width)));
    const lines = Math.max(2, Math.min(250, Math.floor(viewport.clientHeight / cell.height)));
    const size = `${cols}:${lines}`;
    if (size === requested) return;
    requested = size;
    socket.send(JSON.stringify({ resize: { cols, rows: lines } }));
  }
  function release() {
    if (requested && socket?.readyState === WebSocket.OPEN) socket.send('"release"');
    active = mine = false;
    requested = '';
  }
  function activate() {
    input.focus({ preventScroll: true });
    active = true;
    fit();
  }
  function scroll(delta: number | 'top' | 'bottom') {
    if (live) worker?.postMessage({ scroll: delta });
  }
  function send(message: Input) {
    if (!live || socket?.readyState !== WebSocket.OPEN) {
      warning = 'Not connected. Input not sent.';
      return;
    }
    if (socket.bufferedAmount > 65536) return finish('Connection stalled. Last input may not have arrived.');
    warning = '';
    if (!('key' in message && message.key.action === 'release')) {
      active = true;
      if (!requested) fit();
      if (history) scroll('bottom');
    }
    socket.send(JSON.stringify(message));
  }
  function connect() {
    status = 'Connecting…';
    // Reveal the textarea before focusing, within the reconnect gesture.
    if (error) flushSync(() => { error = ''; });
    initial = active = true;
    input.focus({ preventScroll: true });
    const decoder = worker = new Worker('/terminal-worker.js', { type: 'module' });
    decoder.onerror = () => {
      if (worker === decoder) finish(socket ? 'Incompatible terminal stream.' : 'Terminal decoder unavailable. Reload the dashboard.');
    };
    decoder.onmessage = ({ data }: MessageEvent<'ready' | Screen>) => {
      if (worker !== decoder) return;
      if (data !== 'ready') {
        draw(grid, input, data);
        history = data.history;
        rows = data.rows;
        status = `${data.cols} × ${data.rows}`;
        live = true;
        if (initial) {
          initial = false;
          fit();
        }
        return;
      }
      const url = new URL('/api/v1/terminal', location.href);
      url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:';
      const ws = socket = new WebSocket(url, 'trk.terminal.v1');
      ws.binaryType = 'arraybuffer';
      ws.onopen = () => {
        if (socket === ws) ws.send(JSON.stringify({ ...target, token }));
      };
      ws.onmessage = ({ data }) => {
        if (socket !== ws) return;
        if (data instanceof ArrayBuffer) return decoder.postMessage(data, [data]);
        const notice = JSON.parse(data);
        if ('exit' in notice) {
          // The last VT bytes may still be waiting for the worker's next
          // paint. Keep its screen and local history, never a writable socket.
          socket = undefined;
          ws.close();
          exit = notice.exit;
          warning = '';
          return;
        }
        if (notice.size) {
          mine = notice.mine;
          if (!mine && !initial) {
            requested = '';
            active = false;
          }
        }
        decoder.postMessage(notice);
      };
      ws.onclose = ({ code }) => {
        if (socket !== ws) return;
        finish(endings[code] ?? 'Connection lost. Last input may not have arrived.');
        if (code === 4401) expire();
      };
    };
  }

  function expand() {
    // Keep the live panel in place but paint it above the scrolling detail
    // pane. A fixed descendant with a higher z-index can still be clipped.
    if (fullscreen) panel.hidePopover();
    flushSync(() => { fullscreen = !fullscreen; });
    if (fullscreen) panel.showPopover();
    activate();
    if (!fullscreen) panel.scrollIntoView({ block: 'nearest' });
  }
  onMount(() => {
    const events = new AbortController();
    const { signal } = events;
    const observer = new ResizeObserver(() => { if (mine) fit(); });
    observer.observe(viewport);
    const visual = window.visualViewport;
    function layout() {
      panel.style.setProperty('--available', `${visual?.height ?? innerHeight}px`);
      panel.style.setProperty('--offset', `${visual?.offsetTop ?? 0}px`);
    }
    layout();
    visual?.addEventListener('resize', layout, { signal });
    visual?.addEventListener('scroll', layout, { signal });
    window.addEventListener('blur', release, { signal });
    window.addEventListener('pagehide', () => finish('Terminal disconnected.'), { signal });
    document.addEventListener('visibilitychange', () => { if (document.hidden) release(); }, { signal });
    input.addEventListener('blur', release, { signal });
    keyboard(input, send, message => warning = message, () => closeButton.focus(),
      delta => scroll(typeof delta === 'number' ? delta * (rows - 1) : delta));
    let pixels = 0, start = 0;
    function move(delta: number) {
      // An observing client can be smaller than the owner's actual grid.
      // Pan through those rows before moving Ghostty's history viewport.
      if (viewport.scrollHeight > viewport.clientHeight) {
        const before = viewport.scrollTop;
        viewport.scrollTop += delta;
        delta -= viewport.scrollTop - before;
      }
      pixels += delta;
      const lines = Math.trunc(pixels / sample.offsetHeight);
      if (lines) { scroll(lines); pixels -= lines * sample.offsetHeight; }
    }
    viewport.addEventListener('wheel', event => {
      if (event.ctrlKey || !event.deltaY) return;
      event.preventDefault();
      move(event.deltaY * [1, sample.offsetHeight, viewport.clientHeight][event.deltaMode]);
    }, { signal, passive: false });
    viewport.addEventListener('touchstart', e => { start = e.touches[0].clientY; }, { signal });
    viewport.addEventListener('touchmove', e => {
      const y = e.touches[0].clientY;
      move(start - y);
      start = y;
    }, { signal });
    viewport.addEventListener('mousedown', event => {
      if (event.button === 0 && document.activeElement === input) event.preventDefault();
    }, { signal });
    viewport.addEventListener('click', event => { if (event.isTrusted && !error) activate(); }, { signal });
    panel.scrollIntoView({ block: 'nearest' });
    connect();
    return () => {
      events.abort();
      observer.disconnect();
      finish('');
    };
  });
</script>

<div class="terminal" class:fullscreen popover={fullscreen ? 'manual' : undefined}
  bind:this={panel} role="region" aria-label="Rex terminal">
  <div class="terminal-tools">
    <strong>#{target.issue}</strong>
    <span role="status">{error ? 'Offline' : exit !== undefined ? `Process exited (${exit}).` : history ? 'History' : status}</span>
    {#if history}<button onmousedown={e => e.preventDefault()} onclick={() => { scroll('bottom'); activate(); }}>Latest</button>{/if}
    <button onmousedown={e => e.preventDefault()} onclick={expand}>{fullscreen ? 'Restore' : 'Fullscreen'}</button>
    <button bind:this={closeButton} onclick={close} aria-label="Close terminal">Close</button>
  </div>
  {#if error}
    <div class="terminal-error" role="alert">{error} <button onclick={connect}>Reconnect</button></div>
  {/if}
  {#if warning}<div role="alert">{warning}</div>{/if}
  <div class="terminal-viewport" bind:this={viewport} hidden={!!error}>
    <div class="terminal-sample" bind:this={sample}>0</div>
    <div class="terminal-grid" bind:this={grid}></div>
    <textarea aria-label="Terminal input" title="Ctrl+Shift+Space moves focus to Close terminal."
      bind:this={input} disabled={exit !== undefined} autocapitalize="off" autocomplete="off" autocorrect="off" spellcheck="false" rows="1"></textarea>
  </div>
  {#if !error && exit === undefined}
    <div class="terminal-keys">
      {#each keys as [label, code]}
        <button onmousedown={e => e.preventDefault()} onclick={event => {
          if (!event.isTrusted) return;
          activate();
          send(code === 'KeyC' ? { key: { key: 'key_c', ctrl: true, text: '', unshifted_codepoint: 99 } } : specialKey(code));
        }}>{label}</button>
      {/each}
    </div>
  {/if}
</div>
