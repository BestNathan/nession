import type { PixelSize } from './grid';

/**
 * The business-neutral terminal emulator port (#2581).
 *
 * `platform/terminal-runtime/xterm/` owns the only production `@xterm/xterm`
 * `Terminal` instance and implements this port (`XtermEmulator`). Product/UI
 * code consumes this surface — buffer/mode read models, typed disposables,
 * bounded font configuration and link matching — and never imports xterm or
 * reads its private `_core`.
 *
 * The port deliberately has no "raw terminal" member. `write`/`resize` are
 * present because the ordered writer (`SerializedTerminalWriter`) implements
 * `TerminalWriteTarget` against this port; nothing else may call them outside
 * the writer's FIFO.
 */

/** A disposable owned by the emulator (xterm's own `IDisposable` shape). */
export interface TerminalDisposable {
  dispose(): void;
}

/**
 * Where one ordered write came from (#2598).
 *
 * `replay` is session history — a bootstrap capture or an explicit display
 * write — and must never produce side effects (clipboard writes, paste
 * announcements). `live` is current session output; `streamEpoch` lets the
 * clipboard protocol refuse frames from a superseded stream epoch.
 */
export interface TerminalWriteOrigin {
  readonly source: 'live' | 'replay';
  readonly streamEpoch?: number;
}

/**
 * The parser-level clipboard protocol host (#2598).
 *
 * The emulator owns the only xterm parser; it forwards parsed OSC 52/5522 data
 * and private-mode 5522 sequences here with the write's provenance. This port
 * keeps VT parsing in the engine and the protocol state machine in the
 * clipboard owner.
 */
export interface TerminalClipboardHost {
  handleOsc52(payload: string, origin: TerminalWriteOrigin): boolean;
  handleOsc5522(payload: string, origin: TerminalWriteOrigin): boolean;
  /** `CSI ? 5522 $ p`: reply with the truthful DECRPM. */
  reportModeQuery(): void;
  /** `CSI ? 5522 h/l`. */
  setPasteEventMode(enabled: boolean, origin: TerminalWriteOrigin): void;
}

/** The active buffer's stable read model at one moment. */
export interface TerminalBufferSnapshot {
  readonly type: 'normal' | 'alternate';
  readonly length: number;
  readonly viewportY: number;
  readonly cursorX: number;
  readonly cursorY: number;
}

export type TerminalMouseTrackingMode = 'none' | 'x10' | 'vt200' | 'drag' | 'any';

/** The terminal modes an interaction adapter must read from the emulator. */
export interface TerminalModeSnapshot {
  readonly applicationCursorKeysMode: boolean;
  readonly bracketedPasteMode: boolean;
  readonly mouseTrackingMode: TerminalMouseTrackingMode;
  readonly alternateBuffer: boolean;
}

export interface TerminalCellSize {
  readonly width: number;
  readonly height: number;
}

/** An OSC 8 hyperlink span projected onto UTF-16 half-open offsets of a logical line. */
export interface TerminalOsc8Span {
  readonly start: number;
  readonly end: number;
  readonly uri: string;
  readonly id?: string;
}

/** Viewport-relative rectangle for anchoring passive popovers without reading DOM text. */
export interface TerminalClientRect {
  readonly left: number;
  readonly top: number;
  readonly right: number;
  readonly bottom: number;
  readonly width: number;
  readonly height: number;
}

/** Business-neutral read model of one logical buffer line (#4877). */
export interface ObservedLogicalLine {
  readonly buffer: 'normal' | 'alternate';
  readonly generation: number;
  readonly logicalLineId: string;
  readonly revision: number;
  readonly startBufferLine: number;
  readonly endBufferLine: number;
  readonly text: string;
  readonly osc8Spans: readonly TerminalOsc8Span[];
  readonly visible: boolean;
  readonly cols?: number;
  readonly displayWidth?: number;
}

/** Passive hit-test answer for a viewport client coordinate (#4877). */
export interface TerminalPointHit {
  readonly line: ObservedLogicalLine;
  readonly offset: number;
  readonly anchorRect: TerminalClientRect;
  readonly osc8Span?: TerminalOsc8Span;
}

export type TerminalContentChangeKind =
  | 'lines'
  | 'scroll'
  | 'resize'
  | 'buffer-change'
  | 'clear'
  | 'reset';

export interface TerminalContentChange {
  readonly kind: TerminalContentChangeKind;
  readonly buffer: 'normal' | 'alternate';
  readonly generation: number;
  readonly origin: 'live' | 'replay';
  readonly visibleStartLine: number;
  readonly visibleEndLine: number;
  readonly changedLines: readonly ObservedLogicalLine[];
}

/**
 * One logical buffer line: a physical line plus its wrapped continuations,
 * with trailing empty cells trimmed. `text` is what a feature matcher reads.
 */
export interface TerminalLinkLine {
  readonly text: string;
}

/**
 * A match inside {@link TerminalLinkLine.text}, as UTF-16 offsets
 * `[startIndex, endIndex)`. The emulator maps these offsets to buffer cells,
 * so the feature never does cell arithmetic.
 */
export interface TerminalLinkRange {
  readonly startIndex: number;
  readonly endIndex: number;
  activate(): void;
}

export type TerminalLinkMatcher = (line: TerminalLinkLine) => readonly TerminalLinkRange[];

/**
 * The emulator contract. `mount`/`unmount` reparent without destroying the
 * buffer; `dispose` releases everything exactly once.
 */
export interface TerminalEmulator {
  readonly element: HTMLElement | null;
  readonly cols: number;
  readonly rows: number;

  mount(host: HTMLElement): void;
  unmount(): void;
  dispose(): void;

  /** Ordered writer target — callers must be the serialized writer. */
  write(data: string | Uint8Array, onParsed?: () => void, origin?: TerminalWriteOrigin): void;
  /** Ordered writer target — callers must be the serialized writer. */
  resize(cols: number, rows: number): void;

  readBuffer(): TerminalBufferSnapshot;
  readModes(): TerminalModeSnapshot;
  cellDimensions(): TerminalCellSize;

  onData(listener: (data: string) => void): TerminalDisposable;
  /** Bytes xterm received that are not valid UTF-8 text (`onBinary`). */
  onBinary(listener: (data: string) => void): TerminalDisposable;
  onCursorMove(listener: () => void): TerminalDisposable;
  onRender(listener: () => void): TerminalDisposable;
  onScroll(listener: () => void): TerminalDisposable;
  /**
   * The active buffer changed (normal ↔ alternate). The scroll-clearance owner
   * uses this to stop shifting the rendered screen as soon as an application
   * takes the alternate buffer (#2710 SC-09).
   */
  onBufferChange(listener: () => void): TerminalDisposable;
  /**
   * The application's interaction modes changed (mouse tracking or the
   * alternate buffer). Upper-panel clearance selects its policy from this fact
   * (#3492); a mode transition must not leave the previous policy's transform
   * or row reservation behind.
   */
  onModesChange(listener: () => void): TerminalDisposable;
  onResize(listener: () => void): TerminalDisposable;
  onTitleChange(listener: (title: string) => void): TerminalDisposable;
  onWriteParsed?(listener: (origin: TerminalWriteOrigin) => void): TerminalDisposable;
  onClear?(listener: () => void): TerminalDisposable;
  readLogicalLineAt?(bufferLineNumber: number): {
    readonly startBufferLine: number;
    readonly endBufferLine: number;
    readonly text: string;
    readonly osc8Spans: readonly TerminalOsc8Span[];
    readonly displayWidth?: number;
  } | null;
  bufferGeneration?(): number;
  hitTestPoint?(clientX: number, clientY: number): TerminalPointHit | null;
  spanClientRects?(
    startBufferLine: number,
    startOffset: number,
    endOffset: number,
  ): readonly TerminalClientRect[];
  scrollToBufferLine?(bufferLineNumber: number): void;

  /**
   * Register a link matcher. The emulator reads logical lines (joined across
   * wrapped continuations) and maps UTF-16 offsets to buffer cells; the
   * matcher owns recognition and activation only.
   */
  registerLinkMatcher(matcher: TerminalLinkMatcher): TerminalDisposable;

  /**
   * Install the OSC 52/5522 parser handlers. One host per emulator; disposing
   * the returned handle releases all of them exactly once.
   */
  registerClipboardHost(host: TerminalClipboardHost): TerminalDisposable;

  input(data: string, wasUserInput?: boolean): void;
  paste(text: string): void;
  /**
   * Install the single custom key-event guard. Returning `false` suppresses
   * xterm's encoding of that event, before it can allocate input or reach
   * `onData`. The interactive Ctrl+D policy is owned above this port (#4872).
   */
  attachKeyEventHandler(handler: (event: KeyboardEvent) => boolean): void;
  clear(): void;
  focus(): void;
  setInputEnabled(enabled: boolean): void;
  scrollToBottom(): void;
  scrollPages(pages: number): void;
  scrollLines(lines: number): void;
  /**
   * Atomically commit a buffer `viewportY` and fractional visual scroll offsets
   * (`subCellOffsetPx` + optional `clearanceOffsetPx`) in one synchronous
   * transaction (#4680).
   */
  applyVisualScroll(
    targetViewportY: number,
    subCellOffsetPx: number,
    clearanceOffsetPx?: number,
  ): void;
  /** Update the upper-panel visual clearance offset without touching `ydisp`. */
  setClearanceOffset(offsetPx: number): void;
  /** Current total vertical visual offset (`subCell + clearance`) in CSS px. */
  visualScrollOffsetPx(): number;
  attachCustomWheelHandler(handler: (event: WheelEvent) => boolean): void;

  /** Apply a fixed-column font fit and return the cell xterm measured. */
  setFontSize(size: number): TerminalCellSize;
  /** The cell xterm has measured at the current font, or null before layout. */
  measureCell(): PixelSize | null;
}
