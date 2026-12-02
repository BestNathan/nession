import type {
  TerminalBufferSnapshot,
  TerminalCellSize,
  TerminalDisposable,
} from '../emulator';
import {
  KEYBOARD_AVOIDANCE_TARGET_ATTRIBUTE,
  KEYBOARD_AVOIDANCE_TARGET_MOVED_EVENT,
} from '@/platform/viewport/appViewport';

/** Max finger movement (px) still counted as a tap rather than a scroll. */
const TAP_MOVE_THRESHOLD = 10;

/**
 * The terminal surface the mobile IME anchor needs, as a structural subset of
 * {@link import('../emulator').TerminalEmulator} (#2581). It reads the cursor
 * cell and the measured cell size; it never writes to the buffer.
 */
export interface MobileImeTerminalPort {
  readonly cols: number;
  readonly element: HTMLElement | null;
  cellDimensions(): TerminalCellSize;
  readBuffer(): TerminalBufferSnapshot;
  visualScrollOffsetPx?(): number;
  onCursorMove(listener: () => void): TerminalDisposable;
  onRender(listener: () => void): TerminalDisposable;
}

export interface MobileImeInputCallbacks {
  onCommitText: (text: string) => void;
  onPaste: (text: string) => void;
  onSemanticKey: (key: string) => void;
  onFocusChange?: (focused: boolean) => void;
}

/** Special keys from mobile soft keyboards — semantic names only (#1096). */
const SEMANTIC_KEYS = new Set([
  'Enter',
  'Backspace',
  'Escape',
  'Tab',
  'ArrowUp',
  'ArrowDown',
  'ArrowLeft',
  'ArrowRight',
]);

/**
 * MobileImeInput — a real, focusable textarea that replaces xterm's hidden one
 * on touch devices.
 *
 * xterm.js is built for physical keyboards: it parks `.xterm-helper-textarea`
 * out of the way and drives composition through its own CompositionHelper.
 * Mobile IMEs (especially Chinese/Japanese) need a genuine, in-viewport,
 * cursor-anchored editable element or they commit text to nowhere — which is
 * why IME input "sometimes works, sometimes doesn't" without this class.
 *
 * This textarea is anchored at xterm's cursor cell and kept there as the cursor
 * moves, so the IME candidate window follows the caret. All keyboard, IME
 * composition, and paste events are handled natively here; committed text is
 * sent straight to the PTY via `onSend`. xterm is left to render only.
 *
 * Only instantiated for the mobile device profile — a touch-capable laptop
 * keeps the desktop path, because this textarea deliberately does not
 * translate Ctrl/Alt chords (xterm does that far better).
 */
export class MobileImeInput {
  readonly element: HTMLTextAreaElement;

  private disposed = false;
  private isComposing = false;
  /**
   * Text just delivered by `compositionend`. Some browsers follow the commit
   * with a redundant `insertText` input event carrying the same string; this
   * marker lets the input handler drop that duplicate.
   */
  private justCommitted: string | null = null;
  private tapStart = { x: 0, y: 0 };
  private cleanups: Array<() => void> = [];

  constructor(
    private terminal: MobileImeTerminalPort,
    parent: HTMLElement,
    private callbacks: MobileImeInputCallbacks,
  ) {
    this.element = this.createTextarea();
    parent.appendChild(this.element);
    this.cleanups.push(() => this.element.remove());

    this.bindInputEvents();
    this.bindCursorTracking();
    this.bindFocusRedirect();
    this.bindTapToFocus(parent);
    this.syncPosition();
  }

  /**
   * Nearly-invisible but genuinely rendered: `opacity: 0.01` keeps it a valid
   * IME anchor (a `display:none` / `visibility:hidden` element is skipped by
   * IMEs), while `font-size: 16px` stops iOS Safari from auto-zooming on focus.
   */
  private createTextarea(): HTMLTextAreaElement {
    const ta = document.createElement('textarea');
    ta.setAttribute('autocorrect', 'off');
    ta.setAttribute('autocapitalize', 'off');
    ta.setAttribute('autocomplete', 'off');
    ta.setAttribute('spellcheck', 'false');
    ta.setAttribute('aria-label', 'Terminal input');
    // The Experience scroll owner may reveal this caret target while a soft
    // keyboard is open (#3523); the attribute makes that contract observable.
    ta.setAttribute(KEYBOARD_AVOIDANCE_TARGET_ATTRIBUTE, '');
    ta.className = 'nession-mobile-ime-input';
    ta.style.cssText = [
      'position:absolute',
      'z-index:10',
      'opacity:0.01',
      'background:transparent',
      'color:transparent',
      'caret-color:transparent',
      'border:none',
      'padding:0',
      'margin:0',
      'font-family:monospace',
      'font-size:16px',
      'line-height:1',
      'resize:none',
      'overflow:hidden',
      'outline:none',
      'width:1px',
      'height:1px',
      'left:0',
      'top:0',
    ].join(';');
    return ta;
  }

  /** Committed text, special keys, IME composition and paste. */
  private bindInputEvents(): void {
    const ta = this.element;

    this.on(ta, 'input', (ev) => this.handleInputEvent(ev as InputEvent));

    this.on(ta, 'keydown', (ev) => {
      const ke = ev as KeyboardEvent;
      // keyCode 229 is the Android "processing key" placeholder emitted while
      // an IME is mid-composition; treating it as a real key would double-send.
      if (this.isComposing || ke.isComposing || ke.keyCode === 229) { return; }
      if (!SEMANTIC_KEYS.has(ke.key)) { return; }
      ke.preventDefault();
      this.callbacks.onSemanticKey(ke.key);
      if (ke.key === 'Enter') { ta.value = ''; }
    });

    this.on(ta, 'compositionstart', () => { this.isComposing = true; });
    this.on(ta, 'compositionend', (ev) => {
      this.handleCompositionEnd(ev as CompositionEvent);
    });

    this.on(ta, 'paste', (ev) => {
      const text = (ev as ClipboardEvent).clipboardData?.getData('text/plain');
      if (text) {
        ev.preventDefault();
        this.callbacks.onPaste(text);
      }
    });

    this.on(ta, 'focus', () => this.callbacks.onFocusChange?.(true));
    this.on(ta, 'blur', () => this.callbacks.onFocusChange?.(false));
  }

  /**
   * Ordinary (non-composed) typing. IME commits are NOT handled here: the only
   * input events a composition produces are `insertCompositionText` with
   * `isComposing === true`, and no trailing `insertText` follows the commit —
   * so composed text would be dropped. See {@link handleCompositionEnd}.
   */
  private handleInputEvent(ev: InputEvent): void {
    if (ev.isComposing || this.isComposing) { return; }
    if (ev.inputType !== 'insertText' || !ev.data) { return; }

    // A browser that re-delivers the just-committed composition as insertText
    // must not send it twice.
    if (this.justCommitted === ev.data) {
      this.justCommitted = null;
      this.element.value = '';
      return;
    }

    this.callbacks.onCommitText(ev.data);
    this.element.value = '';
  }

  /**
   * The commit point for IME input: `event.data` holds the finished string
   * (e.g. '你好'). Sending here is what makes Chinese/Japanese/Korean input
   * work at all — the composition's own input events are all pre-edit updates.
   */
  private handleCompositionEnd(ev: CompositionEvent): void {
    this.isComposing = false;

    if (ev.data) {
      this.callbacks.onCommitText(ev.data);
      this.justCommitted = ev.data;
    }

    // Deferred so a trailing duplicate input event (dispatched in this same
    // task) still sees justCommitted, and so the textarea is emptied only
    // after the browser has finished with it.
    setTimeout(() => {
      if (this.disposed) { return; }
      this.justCommitted = null;
      this.element.value = '';
    }, 0);
  }

  /** Follow the caret so the IME candidate window renders at the right cell. */
  private bindCursorTracking(): void {
    const onCursorMove = this.terminal.onCursorMove(() => this.syncPosition());
    const onRender = this.terminal.onRender(() => this.syncPosition());
    this.cleanups.push(() => { onCursorMove.dispose(); onRender.dispose(); });
  }

  /**
   * xterm still focuses its own helper textarea on click/programmatic focus().
   * Bounce that to ours so the IME always talks to the element we control.
   */
  private bindFocusRedirect(): void {
    const helper = this.terminal.element?.querySelector<HTMLTextAreaElement>(
      '.xterm-helper-textarea',
    );
    if (!helper) { return; }
    this.on(helper, 'focus', () => {
      if (document.activeElement === this.element) { return; }
      // Deferred: focusing synchronously inside a focus handler is ignored by
      // some browsers.
      setTimeout(() => { if (!this.disposed) { this.element.focus(); } }, 0);
    });
  }

  /**
   * Tap the terminal → open the soft keyboard. Discriminates taps from scrolls
   * and swipes by movement distance so the keyboard does not pop up mid-scroll.
   */
  private bindTapToFocus(parent: HTMLElement): void {
    this.on(parent, 'touchstart', (ev) => {
      const touch = (ev as TouchEvent).touches[0];
      if (touch) { this.tapStart = { x: touch.clientX, y: touch.clientY }; }
    }, { passive: true });

    this.on(parent, 'touchend', (ev) => {
      const touch = (ev as TouchEvent).changedTouches[0];
      if (!touch) { return; }
      const movedX = Math.abs(touch.clientX - this.tapStart.x);
      const movedY = Math.abs(touch.clientY - this.tapStart.y);
      if (movedX >= TAP_MOVE_THRESHOLD || movedY >= TAP_MOVE_THRESHOLD) { return; }
      // Never steal focus from a real form field (input panel, file rename…).
      const active = document.activeElement;
      if (active && active !== this.element
        && (active.tagName === 'INPUT' || active.tagName === 'TEXTAREA')) {
        return;
      }
      this.focus();
    }, { passive: true });
  }

  /** Register a listener and remember how to remove it. */
  private on(
    target: EventTarget,
    type: string,
    handler: (ev: Event) => void,
    options?: AddEventListenerOptions,
  ): void {
    const guarded = (ev: Event) => { if (!this.disposed) { handler(ev); } };
    target.addEventListener(type, guarded, options);
    this.cleanups.push(() => target.removeEventListener(type, guarded, options));
  }

  /** Move the textarea onto xterm's current cursor cell. */
  syncPosition(): void {
    if (this.disposed) { return; }
    try {
      const buffer = this.terminal.readBuffer();
      const cursorX = Math.min(buffer.cursorX, Math.max(this.terminal.cols - 1, 0));
      const cursorY = buffer.cursorY;
      const cell = this.cellDimensions;
      if (cell.width < 1 || cell.height < 1) { return; }

      const visualOffsetPx = this.terminal.visualScrollOffsetPx?.() ?? 0;
      this.element.style.left = `${cursorX * cell.width}px`;
      this.element.style.top = `${cursorY * cell.height - visualOffsetPx}px`;
      this.element.style.width = `${cell.width}px`;
      this.element.style.height = `${cell.height}px`;
      // The caret moved while the user is typing. Announce the target instead
      // of scrolling anything here: keyboard avoidance belongs to the active
      // Experience layer, and a terminal-local scroll would compete with it.
      if (document.activeElement === this.element && typeof CustomEvent === 'function') {
        this.element.dispatchEvent(new CustomEvent(KEYBOARD_AVOIDANCE_TARGET_MOVED_EVENT, {
          bubbles: true,
        }));
      }
    } catch {
      // Terminal not fully initialised yet — the next onRender will retry.
    }
  }

  /** Cell pixel size from the emulator's measured read model. */
  private get cellDimensions(): { width: number; height: number } {
    return this.terminal.cellDimensions();
  }

  focus(): void {
    if (this.disposed) { return; }
    this.syncPosition();
    this.element.focus();
  }

  /** Send text as if typed here (toolbar / quick-command path). */
  sendText(text: string): void {
    if (this.disposed) { return; }
    this.callbacks.onCommitText(text);
  }

  setEnabled(enabled: boolean): void {
    if (this.disposed) {
      return;
    }
    this.element.readOnly = !enabled;
    this.element.tabIndex = enabled ? 0 : -1;
  }

  dispose(): void {
    if (this.disposed) { return; }
    this.disposed = true;
    for (const cleanup of this.cleanups) {
      try { cleanup(); } catch { /* best-effort teardown */ }
    }
    this.cleanups = [];
  }
}
