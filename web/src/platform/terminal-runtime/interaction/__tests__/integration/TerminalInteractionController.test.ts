import { describe, it, expect, afterEach } from 'vitest';
import { Terminal } from '@xterm/xterm';
import {
  TERMINAL_CHORD_LETTERS,
  encodeTerminalChord,
  TerminalInteractionController,
} from '@/platform/terminal-runtime/interaction/TerminalInteractionController';

// xterm.open() needs matchMedia in jsdom.
Object.defineProperty(window, 'matchMedia', {
  writable: true,
  value: () => ({
    matches: false,
    media: '',
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  }),
});

const open: Terminal[] = [];

afterEach(() => {
  while (open.length > 0) {
    open.pop()?.dispose();
  }
});

/**
 * A real xterm over a real DOM, with the same wiring production uses: the
 * interaction layer is bound to onData, which is what carries bytes to the PTY.
 */
function setup(): {
  terminal: Terminal;
  controller: TerminalInteractionController;
  sent: string[];
  pressKey: (event: KeyboardEvent) => boolean;
  unbind: () => void;
} {
  const el = document.createElement('div');
  document.body.appendChild(el);
  const terminal = new Terminal({ allowProposedApi: true });
  terminal.open(el);
  open.push(terminal);

  const sent: string[] = [];
  let keyHandler: ((event: KeyboardEvent) => boolean) | null = null;
  // The interaction owner consumes the emulator port, not xterm (#2581). A
  // real Terminal is wired behind it here so the onData/input/paste/mode
  // behaviour under test is still xterm's.
  const port = {
    input: (data: string, wasUserInput?: boolean) => terminal.input(data, wasUserInput),
    paste: (text: string) => terminal.paste(text),
    readModes: () => ({ applicationCursorKeysMode: terminal.modes.applicationCursorKeysMode }),
    onData: (listener: (data: string) => void) => terminal.onData(listener),
    attachKeyEventHandler: (handler: (event: KeyboardEvent) => boolean) => {
      keyHandler = handler;
    },
  };
  const controller = new TerminalInteractionController(port, (data) => {
    sent.push(data);
  });
  const unbind = controller.bindXtermOnData();
  const pressKey = (event: KeyboardEvent) => {
    if (!keyHandler) {
      throw new Error('the interaction layer installed no key guard');
    }
    return keyHandler(event);
  };
  return { terminal, controller, sent, pressKey, unbind };
}

/** Resolve once xterm has parsed the write, so mode changes are in effect. */
function write(terminal: Terminal, data: string): Promise<void> {
  return new Promise((resolve) => {
    terminal.write(data, () => resolve());
  });
}

describe('TerminalInteractionController — semantic keys', () => {
  it('delivers a semantic key to the PTY at all (#1096)', () => {
    // The regression: sendSemanticKey used to dispatch a constructed
    // KeyboardEvent, which carries keyCode 0. xterm's key evaluator is
    // keyCode-driven, so it recognised nothing and sent nothing — silently. The
    // capsule's arrows, Home/End/PgUp/PgDn and Del are all semantic keys, so
    // they produced no bytes at all.
    const { controller, sent, unbind } = setup();

    controller.sendSemanticKey('ArrowUp');

    expect(sent).toEqual(['\x1b[A']);
    unbind();
  });

  it('follows application cursor mode (#1096)', async () => {
    // Same call, different terminal mode — this pair is the point. A constant
    // encoder passes one of these and fails the other.
    const { terminal, controller, sent, unbind } = setup();

    await write(terminal, '\x1b[?1h'); // DECSET 1 — application cursor keys
    const modes = terminal.modes as unknown as { applicationCursorKeysMode: boolean };
    expect(modes.applicationCursorKeysMode).toBe(true);

    controller.sendSemanticKey('ArrowUp');

    expect(sent).toEqual(['\x1bOA']);
    unbind();
  });

  it('encodes every cursor key for the active cursor mode (#1096)', async () => {
    const normal = setup();
    for (const key of ['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'] as const) {
      normal.controller.sendSemanticKey(key);
    }
    expect(normal.sent).toEqual(['\x1b[A', '\x1b[B', '\x1b[D', '\x1b[C']);
    normal.unbind();

    const application = setup();
    await write(application.terminal, '\x1b[?1h');
    for (const key of ['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'] as const) {
      application.controller.sendSemanticKey(key);
    }
    expect(application.sent).toEqual(['\x1bOA', '\x1bOB', '\x1bOD', '\x1bOC']);
    application.unbind();
  });

  it('encodes Home/End for the active cursor mode (#1096)', async () => {
    const normal = setup();
    normal.controller.sendSemanticKey('Home');
    normal.controller.sendSemanticKey('End');
    expect(normal.sent).toEqual(['\x1b[H', '\x1b[F']);
    normal.unbind();

    const application = setup();
    await write(application.terminal, '\x1b[?1h');
    application.controller.sendSemanticKey('Home');
    application.controller.sendSemanticKey('End');
    expect(application.sent).toEqual(['\x1bOH', '\x1bOF']);
    application.unbind();
  });

  it('encodes the remaining semantic keys as a physical keyboard would (#1096)', () => {
    const { controller, sent, unbind } = setup();

    controller.sendSemanticKey('PageUp');
    controller.sendSemanticKey('PageDown');
    controller.sendSemanticKey('Delete');
    controller.sendSemanticKey('Escape');
    controller.sendSemanticKey('Tab');
    controller.sendSemanticKey('Enter');
    controller.sendSemanticKey('Backspace');
    controller.sendSemanticKey('Space');

    expect(sent).toEqual([
      '\x1b[5~',
      '\x1b[6~',
      '\x1b[3~',
      '\x1b',
      '\t',
      '\r',
      '\x7f',
      ' ',
    ]);
    unbind();
  });

  it('does not send when an observer client has stdin disabled (#1095)', () => {
    const { terminal, controller, sent, unbind } = setup();
    terminal.options.disableStdin = true;

    controller.sendSemanticKey('ArrowUp');

    expect(sent).toEqual([]);
    unbind();
  });
});

/** The mode a TUI just asked for, read the way production reads it. */
function mouseTrackingMode(terminal: Terminal): string {
  // Read `modes` fresh every time. It is a new object per access, and
  // `mouseTrackingMode` is computed as the object is built — so a captured
  // reference answers `none` for ever, however many DECSETs arrive afterwards.
  // The fields that read through to `decPrivateModes` (application cursor keys,
  // bracketed paste) survive capture; this one does not. Production reads it
  // fresh (`occlusionScroll`), and so must a test.
  return (terminal.modes as unknown as { mouseTrackingMode: string }).mouseTrackingMode;
}

/**
 * Mode transitions, driven the way an application drives them — by writing the
 * DECSET/DECRST the TUI would emit, into the same xterm the bytes come back
 * from (#1096 criterion 13).
 *
 * This is the encoder-and-decision half of the mode matrix. It is deterministic
 * and needs no shell, no TUI and no account: the terminal state is established
 * by the escape sequence itself rather than by a stub, which is what makes the
 * assertions about *reachability* and not only about branch selection.
 */
describe('TerminalInteractionController — terminal mode transitions', () => {
  it('wraps a paste only while the application has asked for bracketed paste (#1096)', async () => {
    // Criterion 6. Previously asserted as "terminal.paste was called with the
    // text", which is not the property: the property is what the PTY receives,
    // and it is xterm's mode — not our call — that decides.
    const { terminal, controller, sent, unbind } = setup();

    controller.paste('a\nb');
    expect(sent).toEqual(['a\rb']);

    await write(terminal, '\x1b[?2004h'); // DECSET 2004 — bracketed paste
    sent.length = 0;
    controller.paste('a\nb');
    expect(sent).toEqual(['\x1b[200~a\rb\x1b[201~']);

    await write(terminal, '\x1b[?2004l');
    sent.length = 0;
    controller.paste('a\nb');
    expect(sent).toEqual(['a\rb']);

    unbind();
  });

  it('reaches the mouse-tracking mode the scroll policy branches on (#1096)', async () => {
    // `occlusionScroll` decides whether a wheel event belongs to the TUI or to
    // local scrollback by reading exactly this. Its unit test hands the branch a
    // hand-written `modes` literal, so nothing until now established that the
    // mode a real TUI asks for is reachable at all.
    const { terminal, unbind } = setup();

    expect(mouseTrackingMode(terminal)).toBe('none');

    await write(terminal, '\x1b[?1000h'); // VT200 — click reporting
    expect(mouseTrackingMode(terminal)).toBe('vt200');

    await write(terminal, '\x1b[?1002h'); // DRAG — button-event tracking
    expect(mouseTrackingMode(terminal)).toBe('drag');

    // SGR is an encoding of the reports, not a different tracking mode, so the
    // protocol must not move when only the encoding does.
    await write(terminal, '\x1b[?1006h');
    expect(mouseTrackingMode(terminal)).toBe('drag');

    await write(terminal, '\x1b[?1000l\x1b[?1002l\x1b[?1006l');
    expect(mouseTrackingMode(terminal)).toBe('none');

    unbind();
  });

  it('keeps cursor-key encoding tied to the cursor mode, not to the screen buffer (#1096)', async () => {
    // Two different modes that a TUI flips at nearly the same moment, and the
    // requirement warns against treating either as a proxy for the other. An
    // alternate screen on its own changes nothing about how a key is encoded.
    const { terminal, controller, sent, unbind } = setup();

    await write(terminal, '\x1b[?1049h'); // DECSET 1049 — alternate screen
    expect(terminal.buffer.active.type).toBe('alternate');

    controller.sendSemanticKey('ArrowUp');
    expect(sent).toEqual(['\x1b[A']);

    await write(terminal, '\x1b[?1049l');
    expect(terminal.buffer.active.type).toBe('normal');

    sent.length = 0;
    await write(terminal, '\x1b[?1h'); // the mode that *does* decide
    controller.sendSemanticKey('ArrowUp');
    expect(sent).toEqual(['\x1bOA']);

    unbind();
  });

  it('passes committed CJK text through unchanged and in one piece (#1096)', () => {
    // What the IME hands over once composition commits. Byte-for-byte, and not
    // split per code point — the PTY is UTF-8 and the application decides how to
    // measure it.
    const { controller, sent, unbind } = setup();

    controller.sendText('日本語');

    expect(sent).toEqual(['日本語']);
    unbind();
  });

  it('passes raw control bytes to the PTY without interpreting them (#1096)', () => {
    // Criterion 1's other half: Nession does not read meaning into a byte the
    // terminal produced. Ctrl+D in particular used to be intercepted as a
    // Nession disconnect.
    const { controller, sent, unbind } = setup();

    controller.sendPtyBytes('\x03');
    controller.sendPtyBytes('\x04');

    expect(sent).toEqual(['\x03', '\x04']);
    unbind();
  });
});

describe('TerminalInteractionController — interactive Ctrl+D policy (#4872)', () => {
  type KeyEventInit = KeyboardEventInit & { keyCode?: number };

  function keyEvent(init: KeyEventInit): KeyboardEvent {
    const { keyCode = 0, ...rest } = init;
    const event = new KeyboardEvent('keydown', {
      bubbles: true,
      cancelable: true,
      ...rest,
    });
    // KeyboardEventInit has no keyCode, and xterm's encoder is keyCode-driven.
    Object.defineProperty(event, 'keyCode', { value: keyCode });
    return event;
  }

  function ctrlD(init: KeyEventInit = {}): KeyboardEvent {
    return keyEvent({ key: 'd', keyCode: 68, ctrlKey: true, ...init });
  }

  it('consumes a physical Ctrl+D before encoding, including repeats', () => {
    const { pressKey, sent, unbind } = setup();

    const first = ctrlD();
    expect(pressKey(first)).toBe(false);
    expect(first.defaultPrevented).toBe(true);

    const repeat = ctrlD({ repeat: true });
    expect(pressKey(repeat)).toBe(false);
    expect(repeat.defaultPrevented).toBe(true);

    expect(pressKey(ctrlD())).toBe(false);

    // Shift+Ctrl+D is the same physical shortcut. xterm would not encode it as
    // 0x04, but the guard still consumes it so it cannot fall through to the
    // browser's own handler.
    const shifted = ctrlD({ shiftKey: true });
    expect(pressKey(shifted)).toBe(false);
    expect(shifted.defaultPrevented).toBe(true);

    expect(sent).toEqual([]);
    unbind();
  });

  it('matches the keyCode xterm encodes, not the layout character', () => {
    // xterm encodes Ctrl+letter from keyCode 65..90, so keyCode 68 yields 0x04
    // on every keyboard layout. On a non-Latin layout the D key reports a
    // different `key`; the guard must still consume it or the accidental-EOF
    // path stays open for those users.
    const { pressKey, sent, unbind } = setup();

    const cyrillic = keyEvent({ key: 'в', keyCode: 68, ctrlKey: true });
    expect(pressKey(cyrillic)).toBe(false);
    expect(cyrillic.defaultPrevented).toBe(true);

    // Conversely, a layout that produces 'd' from a key whose keyCode is not
    // 68 does not encode 0x04 (keyCode 72 encodes 0x08); consuming it would
    // change another control's bytes, so the guard must leave it alone.
    const otherKeyCode = keyEvent({ key: 'd', keyCode: 72, ctrlKey: true });
    expect(pressKey(otherKeyCode)).toBe(true);
    expect(otherKeyCode.defaultPrevented).toBe(false);

    expect(sent).toEqual([]);
    unbind();
  });

  it('consumes the capsule Ctrl+D chord, including repeated taps', () => {
    const { controller, sent, unbind } = setup();

    controller.sendChord('ctrl', 'D');
    controller.sendChord('ctrl', 'D');
    controller.sendChord('ctrl', 'D');
    expect(sent).toEqual([]);

    // The same encoder still sends every other chord.
    controller.sendChord('ctrl', 'C');
    controller.sendChord('ctrl', 'L');
    expect(sent).toEqual(['\x03', '\x0c']);
    unbind();
  });

  it('leaves Ctrl+C, Ctrl+L, Alt+D, Meta+D and plain D untouched', () => {
    const { pressKey, unbind } = setup();

    for (const event of [
      keyEvent({ key: 'c', ctrlKey: true }),
      keyEvent({ key: 'l', ctrlKey: true }),
      keyEvent({ key: 'd', altKey: true }),
      keyEvent({ key: 'd', metaKey: true }),
      keyEvent({ key: 'd' }),
      keyEvent({ key: 'D', shiftKey: true }),
    ]) {
      expect(pressKey(event)).toBe(true);
      expect(event.defaultPrevented).toBe(false);
    }
    unbind();
  });

  it('keeps literal 0x04 on paste, committed text and raw byte paths', () => {
    const { controller, sent, unbind } = setup();

    controller.paste('\x04');
    controller.sendText('\x04');
    controller.sendPtyBytes('\x04');

    expect(sent).toEqual(['\x04', '\x04', '\x04']);
    unbind();
  });

  it('keeps the Ctrl+D byte encoder for callers that own raw semantics', () => {
    expect(encodeTerminalChord('ctrl', 'D')).toBe('\x04');
  });
});

describe('TerminalInteractionController — one-shot chords (#2710)', () => {
  it('encodes Ctrl + a letter as the C0 control byte', () => {
    expect(encodeTerminalChord('ctrl', 'C')).toBe('\x03');
    expect(encodeTerminalChord('ctrl', 'L')).toBe('\x0c');
    expect(encodeTerminalChord('ctrl', 'R')).toBe('\x12');
    for (const letter of TERMINAL_CHORD_LETTERS) {
      expect(encodeTerminalChord('ctrl', letter)).toBe(
        String.fromCharCode(letter.charCodeAt(0) - 64),
      );
    }
  });

  it('encodes Alt as the ESC-prefixed meta form', () => {
    expect(encodeTerminalChord('alt', 'X')).toBe('\x1bx');
    expect(encodeTerminalChord('alt', 'Space')).toBe('\x1b ');
    expect(encodeTerminalChord('alt', 'Escape')).toBe('\x1b\x1b');
    expect(encodeTerminalChord('alt', 'Enter')).toBe('\x1b\r');
  });

  it('encodes Shift the way a physical keyboard does', () => {
    expect(encodeTerminalChord('shift', 'A')).toBe('A');
    expect(encodeTerminalChord('shift', 'Tab')).toBe('\x1b[Z');
    expect(encodeTerminalChord('shift', 'Space')).toBe(' ');
  });

  it('encodes modified cursor keys mode-independently', () => {
    expect(encodeTerminalChord('ctrl', 'ArrowUp')).toBe('\x1b[1;5A');
    expect(encodeTerminalChord('alt', 'ArrowLeft')).toBe('\x1b[1;3D');
    expect(encodeTerminalChord('shift', 'ArrowRight')).toBe('\x1b[1;2C');
    expect(encodeTerminalChord('ctrl', 'Delete')).toBe('\x1b[3;5~');
  });

  it('delivers a chord as one atomic write, not a sequence of key sends', () => {
    const { controller, sent, unbind } = setup();

    controller.sendChord('ctrl', 'C');

    expect(sent).toEqual(['\x03']);
    unbind();
  });

  it('keeps the chord encoding independent of the cursor mode', async () => {
    const { terminal, controller, sent, unbind } = setup();

    await write(terminal, '\x1b[?1h'); // DECCKM — plain arrows change spelling
    controller.sendChord('ctrl', 'ArrowUp');

    // A modified arrow uses CSI 1;5A in both modes; only the unmodified arrow
    // switches to SS3. This is xterm's own rule, mirrored here.
    expect(sent).toEqual(['\x1b[1;5A']);
    unbind();
  });
});
