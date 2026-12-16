type Key = { key: string; text: string; unshifted_codepoint: number;
  ctrl?: boolean; shift?: boolean; alt?: boolean; action?: 'press' | 'repeat' | 'release' };
export type Input = { key: Key } | { paste: string };
const encoder = new TextEncoder();
const special = /^(Arrow(Up|Down|Left|Right)|Backspace|Enter|Escape|Tab|Delete|End|Home|Insert|Page(Down|Up)|F([1-9]|1\d|2[0-5]))$/;
const printable = /^(Key[A-Z]|Digit\d|Space|Backquote|Backslash|BracketLeft|BracketRight|Comma|Equal|Minus|Period|Quote|Semicolon|Slash)$/;
const name = (code: string) => code.replace(/([a-z])([A-Z0-9])/g, '$1_$2').toLowerCase();

export function specialKey(code: string): Input {
  return { key: { key: name(code), text: '', unshifted_codepoint: 0 } };
}

export function keyboard(input: HTMLTextAreaElement, send: (message: Input) => void,
  warn: (message: string) => void, controls: () => void, scroll: (delta: number | 'top' | 'bottom') => void) {
  const held = new Map<string, Key>();
  let composing = false;
  let preedit = '';
  function committed(text: string) {
    if (/\p{Cc}/u.test(text)) return warn('Control characters require paste.');
    // Split long IME commits on scalar boundaries, not UTF-16 code units.
    let part = '', bytes = 0;
    for (const c of text) {
      const size = encoder.encode(c).length;
      if (bytes + size > 64) {
        send({ key: { key: 'unidentified', text: part, unshifted_codepoint: 0 } });
        part = ''; bytes = 0;
      }
      part += c; bytes += size;
    }
    if (part) send({ key: { key: 'unidentified', text: part, unshifted_codepoint: 0 } });
  }
  input.onkeydown = event => {
    event.stopPropagation();
    if (!event.isTrusted || event.isComposing || composing || event.keyCode === 229 || event.metaKey) return;
    const { key, code, ctrlKey: ctrl, altKey: alt, shiftKey: shift } = event;
    if (ctrl && shift && key.toLowerCase() === 'v' || shift && key === 'Insert') return;
    if (ctrl && shift && key === ' ') {
      event.preventDefault();
      return controls();
    }
    if (shift && !ctrl && !alt && ['PageUp', 'PageDown', 'Home', 'End'].includes(key)) {
      event.preventDefault();
      return scroll(key === 'Home' ? 'top' : key === 'End' ? 'bottom' : key === 'PageUp' ? -1 : 1);
    }
    const fn = special.test(key);
    if (!fn && (Array.from(key).length !== 1 || event.getModifierState('AltGraph'))) return;
    event.preventDefault();
    const letter = key.toLowerCase();
    const unshifted = /^Digit\d$/.test(code) ? code.slice(-1) : letter;
    const mod = alt && !ctrl && (key.codePointAt(0)! > 127 || key === ' ');
    const message: Key = {
      key: fn ? name(key) : printable.test(code) ? name(code) : 'unidentified',
      text: fn || ctrl || (alt && !mod) ? '' : key,
      unshifted_codepoint: fn ? 0 : unshifted.codePointAt(0)!,
      ctrl, shift, alt: alt && !mod, action: event.repeat ? 'repeat' : 'press',
    };
    held.set(code, message);
    send({ key: message });
  };
  input.onkeyup = event => {
    const key = held.get(event.code);
    if (!key || !event.isTrusted) return;
    held.delete(event.code);
    send({ key: { ...key, text: '', action: 'release' } });
  };
  input.addEventListener('compositionstart', event => {
    if (event.isTrusted) { composing = true; preedit = ''; }
  });
  input.addEventListener('compositionend', event => {
    // Chromium can mark the final compositionend untrusted even after
    // trusted native edits. Only commit the text from that same IME cycle.
    if (!composing || (!event.isTrusted && event.data !== preedit)) return;
    composing = false;
    input.value = '';
    committed(event.data);
  });
  input.onbeforeinput = event => {
    if (!event.isTrusted || composing || event.isComposing) return;
    // Native soft keyboards may send only beforeinput/input, with no key code.
    const key = ({ insertLineBreak: 'Enter', insertParagraph: 'Enter', deleteContentBackward: 'Backspace',
      deleteContentForward: 'Delete' } as Record<string, string>)[event.inputType];
    if (key) {
      event.preventDefault();
      send(specialKey(key));
    }
  };
  input.oninput = event => {
    if (!(event instanceof InputEvent) || !event.isTrusted) return;
    if (event.isComposing || composing) {
      preedit = event.data ?? '';
      return;
    }
    input.value = '';
    if (event.inputType === 'insertText' || event.inputType === 'insertReplacementText') {
      committed(event.data ?? '');
    }
  };
  input.onpaste = event => {
    event.preventDefault();
    const paste = event.clipboardData?.getData('text/plain');
    if (!event.isTrusted || !paste) return;
    if (paste.includes('\0') || encoder.encode(paste).length > 16384 || encoder.encode(JSON.stringify({ paste })).length > 32768) {
      return warn('Paste not sent. Use smaller pieces (up to 16 KiB) without NUL.');
    }
    send({ paste });
  };
  input.addEventListener('blur', () => held.clear());
}
