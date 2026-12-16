const $ = selector => document.querySelector(selector);
const grid = $('pre');
const state = $('#state');
const module = await WebAssembly.compileStreaming(fetch('/vt.wasm'));

function check(code) {
  if (code !== 0) throw Error(`libghostty-vt: ${code}`);
}

// One instance per attachment. Drop the entire heap on disconnect. Selectors
// and wasm32 struct layouts below are from vt-1.1.0 render.h / terminal.h.
function terminal() {
  const vt = new WebAssembly.Instance(module).exports;
  function alloc(n) {
    const ptr = vt.ghostty_wasm_alloc(n);
    if (!ptr) throw Error('WASM allocation failed');
    return ptr;
  }
  const temp = alloc(128);
  const memory = () => new DataView(vt.memory.buffer);
  function create(fn, ...args) {
    check(fn(0, temp, ...args));
    return memory().getUint32(temp, true);
  }
  const render = create(vt.ghostty_render_state_new);
  const row = create(vt.ghostty_render_state_row_iterator_new);
  const cells = create(vt.ghostty_render_state_row_cells_new);
  const get = vt.ghostty_render_state_get;
  const cell = vt.ghostty_render_state_row_cells_get;
  let term;

  function write(data) {
    const p = alloc(data.byteLength);
    new Uint8Array(vt.memory.buffer, p, data.byteLength).set(new Uint8Array(data));
    if (!term) {
      const decoder = create(vt.ghostty_snapshot_decoder_new_buf, p, data.byteLength);
      check(vt.ghostty_snapshot_decoder_decode(decoder, temp));
      term = memory().getUint32(temp, true);
      vt.ghostty_snapshot_decoder_free(decoder);
      state.textContent = `Snapshot ${data.byteLength} B`;
    } else {
      vt.ghostty_terminal_vt_write(term, p, data.byteLength);
    }
    vt.ghostty_wasm_free(p, data.byteLength);
    draw();
  }

  function scalar(key) {
    memory().setUint32(temp, 0, true);
    check(get(render, key, temp));
    return memory().getUint16(temp, true);
  }
  function color(fn, handle, key) {
    const result = fn(handle, key, temp);
    if (result === -4) return ''; // GHOSTTY_NO_VALUE: inherit terminal default
    check(result);
    const bytes = new Uint8Array(vt.memory.buffer, temp, 3);
    return `rgb(${bytes.join(',')})`;
  }
  function populate(fn, handle, key, iterator) {
    memory().setUint32(temp, iterator, true);
    check(fn(handle, key, temp));
  }
  function draw() {
    check(vt.ghostty_render_state_update(render, term));
    $('#size').textContent = `${scalar(1)}×${scalar(2)}`;
    grid.style.backgroundColor = color(get, render, 5);
    grid.style.color = color(get, render, 6);
    const visible = scalar(11) && scalar(14);
    const cx = visible ? scalar(15) : -1, cy = visible ? scalar(16) : -1;
    const screen = document.createDocumentFragment();
    populate(get, render, 4, row);
    let y = 0;
    while (vt.ghostty_render_state_row_iterator_next(row)) {
      populate(vt.ghostty_render_state_row_get, row, 3, cells);
      let x = 0, run, previous, text = '';
      while (vt.ghostty_render_state_row_cells_next(cells)) {
        const fg = color(cell, cells, 6), bg = color(cell, cells, 5);
        const cursor = x === cx && y === cy;
        const style = cursor ? 'cursor' : `${fg}/${bg}`;
        if (style !== previous) {
          if (run) run.textContent = text;
          text = '';
          run = document.createElement('span');
          if (cursor) run.id = 'cursor';
          else { run.style.color = fg; run.style.backgroundColor = bg; }
          screen.append(run);
          previous = style;
        }
        // GhosttyCodepointBuffer { ptr, cap, len }; fixture uses single-width cells.
        const buf = memory();
        buf.setUint32(temp, temp + 16, true);
        buf.setUint32(temp + 4, 16, true);
        check(cell(cells, 4, temp));
        const length = buf.getUint32(temp + 8, true);
        text += length ? String.fromCodePoint(...new Uint32Array(vt.memory.buffer, temp + 16, length)) : ' ';
        x++;
      }
      run.textContent = text;
      screen.append('\n');
      y++;
    }
    grid.replaceChildren(screen);
  }
  function scroll(delta) {
    if (!term) return;
    memory().setUint32(temp, 2, true); // DELTA; union is 8-byte aligned
    memory().setInt32(temp + 8, delta, true);
    check(vt.ghostty_terminal_scroll_viewport(term, temp));
    draw();
  }
  return { write, scroll, resize(size) { check(vt.ghostty_terminal_resize(term, ...size)); draw(); } };
}

let socket, view;
function send(message) {
  if (socket?.readyState === WebSocket.OPEN && grid.firstChild) socket.send(JSON.stringify(message));
}
$('#attach').onclick = () => {
  if (socket) return;
  grid.replaceChildren();
  $('#owner').textContent = '';
  state.textContent = 'Connecting';
  view = terminal();
  socket = new WebSocket(`ws://${location.host}/terminal`);
  socket.binaryType = 'arraybuffer';
  socket.onopen = () => {
    socket.send($('input').value);
    $('input').value = '';
    grid.focus();
  };
  socket.onmessage = ({data}) => {
    if (typeof data !== 'string') return view.write(data);
    const msg = JSON.parse(data);
    if (msg.size) view.resize(msg.size);
    else $('#owner').textContent = `${msg.mine ? 'owner' : 'observer'}: ${msg.resize}`;
  };
  socket.onclose = () => {
    socket = view = null;
    state.textContent = 'Disconnected';
  };
};
$('#detach').onclick = () => socket?.send('"detach"');
function resize(cols, rows, take) {
  send({resize: {cols, rows, take}});
  grid.focus();
}
$('#take').onclick = () => resize(96, 32, true);
$('#small').onclick = () => resize(80, 24, true);
$('#request').onclick = () => resize(80, 24, false);
grid.onwheel = event => {
  event.preventDefault();
  view?.scroll(Math.sign(event.deltaY) * 32);
};
grid.onkeydown = event => {
  if (event.metaKey || event.altKey || event.shiftKey || event.key === 'Control') return;
  event.preventDefault();
  const char = event.key.length === 1 ? event.key : '';
  send({key: {
    action: 'press', composing: false, consumed_mods: '', mods: event.ctrlKey ? 'ctrl' : '',
    key: event.code.replace(/([a-z])([A-Z0-9])/g, '$1_$2').toLowerCase(),
    text: event.ctrlKey ? '' : char, unshifted_codepoint: char.codePointAt(0) ?? 0,
  }});
};
grid.onpaste = event => {
  event.preventDefault();
  send({paste: event.clipboardData.getData('text/plain')});
};
