import type { Screen, Span } from './terminal-worker';

function paint({ text, width, fg, bg, flags, underline, cursor }: Span, screen: Screen) {
  const span = document.createElement('span');
  const style = span.style;
  span.textContent = text;
  style.width = `${width}ch`;
  if (flags & 16) [fg, bg] = [bg || screen.bg, fg || screen.fg];
  if (bg) style.backgroundColor = bg;
  if (fg) style.color = fg;
  if (flags & 1) style.fontWeight = 'bold';
  if (flags & 2) style.fontStyle = 'italic';
  if (flags & 4) style.color = `color-mix(in srgb, ${fg || screen.fg} 55%, ${bg || screen.bg})`;
  if (flags & 8) span.classList.add('blink');
  if (flags & 32) span.textContent = ' ';
  const kind = (flags >> 8) & 7;
  const lines = [kind && 'underline', flags & 64 && 'line-through', flags & 128 && 'overline'].filter(Boolean);
  if (lines.length) {
    style.textDecorationLine = lines.join(' ');
    style.textDecorationStyle = ['', 'solid', 'double', 'wavy', 'dotted', 'dashed'][kind] ?? 'solid';
    if (underline) style.textDecorationColor = underline;
  }
  if (cursor >= 0) {
    span.classList.add('cursor', ['bar-cursor', 'block-cursor', 'underline-cursor', 'outline-cursor'][cursor]);
    if (screen.blink) span.classList.add('blinking-cursor');
    if (cursor === 1) span.dataset.glyph = span.textContent;
  }
  return span;
}

export function draw(grid: HTMLElement, input: HTMLTextAreaElement, screen: Screen) {
  const viewport = grid.parentElement!;
  viewport.style.backgroundColor = screen.bg;
  grid.style.color = screen.fg;
  grid.style.setProperty('--cursor', screen.cursor || screen.fg);
  grid.style.setProperty('--cursor-text', screen.bg);
  grid.style.width = `${screen.cols}ch`;
  while (grid.childElementCount > screen.rows) grid.lastElementChild!.remove();
  while (grid.childElementCount < screen.rows) grid.append(document.createElement('div'));
  for (const [index, spans] of screen.lines) {
    grid.children[index].replaceChildren(...spans.map(span => paint(span, screen)));
  }
  // Anchor the native candidate window at the cursor, not the page origin.
  input.style.left = `${Math.max(0, screen.x) / screen.cols * 100}%`;
  input.style.top = `${Math.max(0, screen.y) / screen.rows * 100}%`;
}
