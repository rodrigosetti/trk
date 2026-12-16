// libghostty-vt 1.1.0 wasm32 ABI: include/ghostty/vt/{terminal,render,screen,style}.h.
// One worker/heap per connection. No imports, PTY callbacks, clipboard or URL handlers.
declare const VT_INTEGRITY: string;
type Fn = (...args: number[]) => number;
type VT = Record<string, Fn> & { memory: WebAssembly.Memory; ghostty_cell_get: (cell: bigint, key: number, out: number) => number };
type Theme = { foreground: string | null; background: string | null; cursor: string | null;
  palette: string[] | null; scheme: 'light' | 'dark' | null };
type Update = ArrayBuffer | { size: number[] } | { theme: Theme } | { scroll: number | 'bottom' | 'top' };
export type Span = { text: string; width: number; fg: string; bg: string; flags: number; underline: string; cursor: number };
export type Screen = { cols: number; rows: number; bg: string; fg: string; cursor: string; blink: boolean;
  x: number; y: number; history: boolean; lines: [number, Span[]][] };

function check(code: number) {
  if (code !== 0) throw Error('Unsupported VT state');
}

function decoder(vt: VT) {
  function alloc(n: number) {
    const ptr = vt.ghostty_wasm_alloc(n);
    if (!ptr) throw Error('VT allocation failed');
    return ptr;
  }
  // Refresh views after calls which can grow linear memory.
  let mem = new DataView(vt.memory.buffer);
  function memory() {
    if (mem.buffer !== vt.memory.buffer) mem = new DataView(vt.memory.buffer);
    return mem;
  }
  const out = alloc(32), palette = alloc(256 * 3);
  let capacity = 16, points = alloc(capacity * 4);
  function create(fn: Fn, ...args: number[]) {
    check(fn(0, out, ...args));
    return memory().getUint32(out, true);
  }
  const state = create(vt.ghostty_render_state_new);
  const row = create(vt.ghostty_render_state_row_iterator_new);
  const cells = create(vt.ghostty_render_state_row_cells_new);
  const get = vt.ghostty_render_state_get, cell = vt.ghostty_render_state_row_cells_get;
  const rowGet = vt.ghostty_render_state_row_get;
  let term = 0, full = true, lastCursor = -1;

  function write(data: ArrayBuffer) {
    const n = data.byteLength, ptr = alloc(n);
    new Uint8Array(vt.memory.buffer, ptr, n).set(new Uint8Array(data));
    if (!term) {
      const snapshot = create(vt.ghostty_snapshot_decoder_new_buf, ptr, n);
      check(vt.ghostty_snapshot_decoder_decode(snapshot, out));
      term = memory().getUint32(out, true);
      vt.ghostty_snapshot_decoder_free(snapshot);
    } else vt.ghostty_terminal_vt_write(term, ptr, n);
    vt.ghostty_wasm_free(ptr, n);
  }

  function setColor(ptr: number, value: string) {
    if (!/^#?[\da-f]{6}$/i.test(value)) throw Error('Invalid theme color');
    const rgb = parseInt(value.replace('#', ''), 16);
    memory().setUint8(ptr, rgb >> 16);
    mem.setUint8(ptr + 1, rgb >> 8);
    mem.setUint8(ptr + 2, rgb);
  }
  function theme(t: Theme) {
    const light = t.scheme === 'light';
    setColor(out, t.foreground ?? (light ? '202020' : 'eeeeee'));
    check(vt.ghostty_terminal_set(term, 12, out));
    setColor(out, t.background ?? (light ? 'ffffff' : '16181c'));
    check(vt.ghostty_terminal_set(term, 13, out));
    if (t.cursor) setColor(out, t.cursor);
    check(vt.ghostty_terminal_set(term, 14, t.cursor ? out : 0));
    vt.ghostty_color_palette_default(palette);
    for (const entry of t.palette ?? []) {
      const match = /^(\d{1,3})=(.+)$/.exec(entry);
      if (!match || +match[1] > 255) throw Error('Invalid palette');
      setColor(palette + 3 * +match[1], match[2]);
    }
    check(vt.ghostty_terminal_set(term, 15, palette));
  }

  function update(data: Update) {
    if (data instanceof ArrayBuffer) return write(data);
    if (!term) throw Error('Missing snapshot');
    if ('size' in data) check(vt.ghostty_terminal_resize(term, ...data.size));
    else if ('theme' in data) theme(data.theme);
    else if ('scroll' in data) {
      const delta = data.scroll;
      // GhosttyTerminalScrollViewport: tag, then an 8-byte-aligned union.
      memory().setUint32(out, delta === 'top' ? 0 : delta === 'bottom' ? 1 : 2, true);
      if (typeof delta === 'number') mem.setInt32(out + 8, delta, true);
      check(vt.ghostty_terminal_scroll_viewport(term, out));
    } else throw Error('Unknown stream event');
    full = true;
  }
  function scalar(key: number, fn = get, handle = state) {
    memory().setUint32(out, 0, true);
    check(fn(handle, key, out));
    return mem.getUint16(out, true);
  }
  function rgb(p: number) {
    return `rgb(${mem.getUint8(p)},${mem.getUint8(p + 1)},${mem.getUint8(p + 2)})`;
  }
  function color(fn: Fn, handle: number, key: number) {
    const result = fn(handle, key, out);
    if (result === -4) return ''; // GHOSTTY_NO_VALUE: inherit default
    check(result);
    return rgb(out);
  }
  function populate(fn: Fn, handle: number, key: number, iterator: number) {
    memory().setUint32(out, iterator, true);
    check(fn(handle, key, out));
  }
  function grapheme() {
    // GhosttyCodepointBuffer { ptr, cap, len }. Grow for long clusters.
    mem.setUint32(out, points, true);
    mem.setUint32(out + 4, capacity, true);
    const result = cell(cells, 4, out);
    const count = mem.getUint32(out + 8, true);
    if (count > capacity) {
      vt.ghostty_wasm_free(points, capacity * 4);
      capacity = count;
      points = alloc(capacity * 4);
      memory().setUint32(out, points, true);
      mem.setUint32(out + 4, capacity, true);
      check(cell(cells, 4, out));
    } else check(result);
    if (!count) return ' ';
    let text = '';
    for (let i = 0; i < count; i++) text += String.fromCodePoint(mem.getUint32(points + 4 * i, true));
    return text;
  }
  function line(cx: number, shape: number) {
    populate(rowGet, row, 3, cells);
    const spans: Span[] = [];
    let previous: Span | undefined, x = -1;
    while (vt.ghostty_render_state_row_cells_next(cells)) {
      x++;
      check(cell(cells, 1, out));
      check(vt.ghostty_cell_get(mem.getBigUint64(out, true), 3, out));
      const wide = mem.getUint8(out);
      if (wide === 2) continue; // tail already covered by the leading cell
      const width = wide === 1 ? 2 : 1;
      const fg = color(cell, cells, 6), bg = color(cell, cells, 5);
      check(cell(cells, 2, out)); // GhosttyStyle: three tagged colors + flags
      const flags = mem.getUint16(out + 12, true);
      const tag = mem.getUint8(out + 8);
      const underline = tag === 2 ? rgb(out + 9) : tag === 1 ? rgb(palette + 3 * mem.getUint8(out + 9)) : '';
      const text = grapheme(), cursor = x === cx ? shape : -1;
      // Batch ASCII only. Isolate fallback fonts, combining clusters and wide
      // glyphs so browser advance widths cannot shift subsequent columns.
      const simple = cursor < 0 && width === 1 && text.length === 1 && text.charCodeAt(0) < 128;
      if (simple && previous && previous.fg === fg && previous.bg === bg && previous.flags === flags && previous.underline === underline) {
        previous.text += text;
        previous.width++;
      } else {
        const span = { text, width, fg, bg, flags, underline, cursor };
        spans.push(span);
        previous = simple ? span : undefined;
      }
    }
    return spans;
  }
  function draw() {
    check(vt.ghostty_render_state_update(state, term));
    check(get(state, 9, palette));
    const shape = scalar(10);
    const visible = scalar(11) && scalar(14);
    const x = visible ? scalar(15) - scalar(17) : 0, y = visible ? scalar(16) : -1;
    const screen: Screen = { cols: scalar(1), rows: scalar(2), x, y, blink: !!scalar(12),
      bg: color(get, state, 5), fg: color(get, state, 6), cursor: scalar(8) ? color(get, state, 7) : '',
      history: !scalar(32, vt.ghostty_terminal_get, term), lines: [] };
    const redraw = full || scalar(3) === 2;
    populate(get, state, 4, row);
    let i = -1;
    while (vt.ghostty_render_state_row_iterator_next(row)) {
      i++;
      if (redraw || i === lastCursor || i === y || scalar(1, rowGet, row)) {
        screen.lines.push([i, line(i === y ? x : -1, shape)]);
      }
    }
    lastCursor = y;
    full = false;
    postMessage(screen);
  }
  let pending = false;
  return (data: Update) => {
    update(data); // coalesce paints, never VT bytes or ordered resizes
    if (!pending) {
      pending = true;
      requestAnimationFrame(() => { pending = false; draw(); });
    }
  };
}

const module = await WebAssembly.compileStreaming(fetch('/ghostty-vt.wasm', {
  mode: 'same-origin', credentials: 'omit', redirect: 'error', integrity: VT_INTEGRITY,
}));
const apply = decoder(new WebAssembly.Instance(module).exports as VT);
onmessage = ({ data }) => apply(data);
postMessage('ready');
