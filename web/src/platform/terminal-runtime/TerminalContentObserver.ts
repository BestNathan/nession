import type {
  ObservedLogicalLine,
  TerminalClientRect,
  TerminalContentChange,
  TerminalContentChangeKind,
  TerminalDisposable,
  TerminalEmulator,
  TerminalOsc8Span,
  TerminalPointHit,
  TerminalWriteOrigin,
} from './emulator';

export interface TerminalContentObserverOptions {
  /** Batch coalescing delay in ms (default 100ms). */
  batchMs?: number;
  /** Cooperative main-thread scan slice budget in ms (default 4ms). */
  sliceBudgetMs?: number;
  /** Max characters scanned per logical line (default 16 KiB). */
  maxLineChars?: number;
}

export interface TerminalContentObserverMetrics {
  batchesProcessed: number;
  linesObserved: number;
  visibleLinesObserved: number;
  yieldCount: number;
  maxBatchDurationMs: number;
  lastBatchDurationMs: number;
  truncatedLines: number;
}

type ChangeListener = (change: TerminalContentChange) => void;

const DEFAULT_BATCH_MS = 100;
const DEFAULT_SLICE_BUDGET_MS = 4;
const DEFAULT_MAX_LINE_CHARS = 16 * 1024;

interface LineMeta {
  logicalLineId: string;
  revision: number;
  signature: string;
}

function spanSignature(spans: readonly TerminalOsc8Span[]): string {
  if (spans.length === 0) { return ''; }
  return spans.map((s) => `${s.start}:${s.end}:${s.uri}:${s.id ?? ''}`).join('|');
}

function nowMs(): number {
  return typeof performance !== 'undefined' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now();
}

function capLine(
  text: string,
  osc8Spans: readonly TerminalOsc8Span[],
  maxLineChars: number,
): { text: string; osc8Spans: readonly TerminalOsc8Span[]; truncated: boolean } {
  if (text.length <= maxLineChars) {
    return { text, osc8Spans, truncated: false };
  }
  const clipped = text.slice(0, maxLineChars);
  const clippedSpans = osc8Spans
    .filter((span) => span.start < maxLineChars)
    .map((span) => (span.end > maxLineChars ? { ...span, end: maxLineChars } : span));
  return { text: clipped, osc8Spans: clippedSpans, truncated: true };
}

/**
 * React-free, business-neutral observer over applied logical lines (#4877).
 *
 * Consumes emulator lifecycle events (parsed writes, scroll, resize, buffer
 * switches, clear, renderer rebuild), assigns stable `logicalLineId` +
 * `revision` per buffer generation, batches updates with a cooperative scan
 * slice budget, and always prioritizes currently visible viewport rows so
 * high-frequency output never drops visible lines.
 */
export class TerminalContentObserver {
  private readonly batchMs: number;
  private readonly sliceBudgetMs: number;
  private readonly maxLineChars: number;
  private readonly listeners = new Set<ChangeListener>();
  private emulator: TerminalEmulator | null = null;
  private disposables: TerminalDisposable[] = [];
  private timer: ReturnType<typeof setTimeout> | null = null;
  private pendingKind: TerminalContentChangeKind | null = null;
  private pendingOrigin: 'live' | 'replay' | null = null;
  private pendingQueue: number[] = [];
  private lineMeta = new Map<string, LineMeta>();
  private generation = 0;
  private lastBufferType: 'normal' | 'alternate' = 'normal';
  private idCounter = 0;
  private disposed = false;

  readonly metrics: TerminalContentObserverMetrics = {
    batchesProcessed: 0,
    linesObserved: 0,
    visibleLinesObserved: 0,
    yieldCount: 0,
    maxBatchDurationMs: 0,
    lastBatchDurationMs: 0,
    truncatedLines: 0,
  };

  constructor(options: TerminalContentObserverOptions = {}) {
    this.batchMs = options.batchMs ?? DEFAULT_BATCH_MS;
    this.sliceBudgetMs = options.sliceBudgetMs ?? DEFAULT_SLICE_BUDGET_MS;
    this.maxLineChars = options.maxLineChars ?? DEFAULT_MAX_LINE_CHARS;
  }

  attach(emulator: TerminalEmulator, reason: 'attach' | 'reset' = 'attach'): void {
    this.detachEmulator();
    this.emulator = emulator;
    const buffer = emulator.readBuffer();
    this.lastBufferType = buffer.type;
    this.generation = emulator.bufferGeneration?.() ?? this.generation + 1;
    this.lineMeta.clear();

    const bind = (d: TerminalDisposable | undefined) => {
      if (d) { this.disposables.push(d); }
    };
    bind(emulator.onWriteParsed?.((origin) => this.handleWriteParsed(origin)));
    bind(emulator.onScroll(() => this.schedule('scroll', this.pendingOrigin ?? 'live')));
    bind(emulator.onResize(() => this.schedule('resize', this.pendingOrigin ?? 'live')));
    bind(emulator.onBufferChange(() => this.handleBufferChange()));
    bind(emulator.onClear?.(() => this.handleClear()));

    if (reason === 'reset') {
      this.emitImmediate('reset', 'replay');
    }
  }

  dispose(): void {
    if (this.disposed) { return; }
    this.disposed = true;
    this.clearTimer();
    this.detachEmulator();
    this.listeners.clear();
    this.lineMeta.clear();
    this.pendingQueue = [];
  }

  subscribe(listener: ChangeListener): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  snapshotVisibleLines(): readonly ObservedLogicalLine[] {
    if (!this.emulator || !this.emulator.readLogicalLineAt) {
      return [];
    }
    const { start, end } = this.visibleRange();
    return this.collectRange(start, end, true);
  }

  readLogicalWindow(centerBufferLine: number, radius = 7): readonly ObservedLogicalLine[] {
    return this.readLogicalRange(centerBufferLine - radius, centerBufferLine + radius);
  }

  readLogicalRange(startBufferLine: number, endBufferLine: number): readonly ObservedLogicalLine[] {
    if (!this.emulator || !this.emulator.readLogicalLineAt) {
      return [];
    }
    const buf = this.emulator.readBuffer();
    const start = Math.max(1, startBufferLine);
    const end = Math.min(buf.length, endBufferLine);
    if (end < start) {
      return [];
    }
    const vis = this.visibleRange();
    const result: ObservedLogicalLine[] = [];
    const seenStarts = new Set<number>();
    for (let row = start; row <= end; row += 1) {
      const visible = row >= vis.start && row <= vis.end;
      const observed = this.readAndRegister(row, visible);
      if (observed && !seenStarts.has(observed.startBufferLine)) {
        seenStarts.add(observed.startBufferLine);
        result.push(observed);
      }
    }
    return result;
  }

  spanClientRects(span: {
    buffer: 'normal' | 'alternate';
    generation: number;
    startBufferLine: number;
    start: number;
    end: number;
    segments?: readonly { startBufferLine: number; start: number; end: number }[];
  }): readonly TerminalClientRect[] {
    if (
      !this.emulator?.spanClientRects ||
      span.buffer !== this.currentBuffer ||
      span.generation !== this.currentGeneration
    ) {
      return [];
    }
    if (span.segments && span.segments.length > 0) {
      const rects: TerminalClientRect[] = [];
      for (const seg of span.segments) {
        rects.push(...this.emulator.spanClientRects(seg.startBufferLine, seg.start, seg.end));
      }
      return rects;
    }
    return this.emulator.spanClientRects(span.startBufferLine, span.start, span.end);
  }

  hitTestPoint(clientX: number, clientY: number): TerminalPointHit | null {
    if (!this.emulator?.hitTestPoint) {
      return null;
    }
    const hit = this.emulator.hitTestPoint(clientX, clientY);
    if (!hit) { return null; }
    const enriched = this.registerLineSnapshot({
      startBufferLine: hit.line.startBufferLine,
      endBufferLine: hit.line.endBufferLine,
      rawText: hit.line.text,
      rawSpans: hit.line.osc8Spans,
      visible: hit.line.visible,
    });
    return {
      ...hit,
      line: enriched,
    };
  }

  locateOccurrence(buffer: 'normal' | 'alternate', generation: number, startBufferLine: number): boolean {
    if (!this.emulator) { return false; }
    const snap = this.emulator.readBuffer();
    const currentGen = this.emulator.bufferGeneration?.() ?? this.generation;
    if (snap.type !== buffer || currentGen !== generation) {
      return false;
    }
    if (startBufferLine < 1 || startBufferLine > snap.length) {
      return false;
    }
    this.emulator.scrollToBufferLine?.(startBufferLine);
    return true;
  }

  flushNow(): void {
    if (!this.pendingKind && this.pendingQueue.length === 0) {
      return;
    }
    this.clearTimer();
    this.processBatch();
  }

  getMetrics(): TerminalContentObserverMetrics {
    return { ...this.metrics };
  }

  get currentGeneration(): number {
    return this.emulator?.bufferGeneration?.() ?? this.generation;
  }

  get currentBuffer(): 'normal' | 'alternate' {
    return this.emulator?.readBuffer().type ?? this.lastBufferType;
  }

  private detachEmulator(): void {
    for (const d of this.disposables) {
      d.dispose();
    }
    this.disposables = [];
    this.emulator = null;
  }

  private clearTimer(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private handleWriteParsed(origin: TerminalWriteOrigin): void {
    this.schedule('lines', origin.source);
  }

  private handleBufferChange(): void {
    const buffer = this.emulator?.readBuffer().type ?? this.lastBufferType;
    if (buffer !== this.lastBufferType) {
      this.lastBufferType = buffer;
      this.generation = this.emulator?.bufferGeneration?.() ?? this.generation + 1;
      this.lineMeta.clear();
      this.pendingQueue = [];
      this.clearTimer();
      this.emitImmediate('buffer-change', 'live');
    }
  }

  private handleClear(): void {
    this.generation = this.emulator?.bufferGeneration?.() ?? this.generation + 1;
    this.lineMeta.clear();
    this.pendingQueue = [];
    this.clearTimer();
    this.emitImmediate('clear', 'live');
  }

  private schedule(kind: TerminalContentChangeKind, origin: 'live' | 'replay'): void {
    if (this.disposed || this.listeners.size === 0) {
      return;
    }
    if (!this.pendingKind || kind === 'resize' || kind === 'buffer-change' || kind === 'clear' || kind === 'reset') {
      this.pendingKind = kind;
    }
    if (this.pendingOrigin === null) {
      this.pendingOrigin = origin;
    } else if (origin === 'live') {
      this.pendingOrigin = 'live';
    }
    if (this.timer !== null) {
      return;
    }
    this.timer = setTimeout(() => {
      this.timer = null;
      this.processBatch();
    }, this.batchMs);
  }

  private emitImmediate(kind: TerminalContentChangeKind, origin: 'live' | 'replay'): void {
    if (this.disposed || this.listeners.size === 0 || !this.emulator) {
      return;
    }
    const { start, end } = this.visibleRange();
    const lines = this.collectRange(start, end, true);
    this.notify({
      kind,
      buffer: this.currentBuffer,
      generation: this.currentGeneration,
      origin,
      visibleStartLine: start,
      visibleEndLine: end,
      changedLines: lines,
    });
  }

  private visibleRange(): { start: number; end: number } {
    if (!this.emulator) {
      return { start: 1, end: 0 };
    }
    const buf = this.emulator.readBuffer();
    const start = Math.max(1, buf.viewportY + 1);
    const end = Math.min(buf.length, buf.viewportY + this.emulator.rows);
    return { start, end };
  }

  private processBatch(): void {
    if (this.disposed || !this.emulator || this.listeners.size === 0) {
      this.pendingKind = null;
      this.pendingQueue = [];
      return;
    }
    const startMs = nowMs();
    const kind = this.pendingKind ?? 'lines';
    const origin = this.pendingOrigin ?? 'live';
    this.pendingKind = null;
    this.pendingOrigin = null;

    const buf = this.emulator.readBuffer();
    this.generation = this.emulator.bufferGeneration?.() ?? this.generation;
    this.lastBufferType = buf.type;

    const { start, end } = this.visibleRange();
    const changed: ObservedLogicalLine[] = [];
    const seenStarts = new Set<number>();

    // Always scan visible viewport lines first so they are never dropped.
    const visibleLines = this.collectRange(start, end, true);
    for (const line of visibleLines) {
      if (seenStarts.has(line.startBufferLine)) { continue; }
      seenStarts.add(line.startBufferLine);
      changed.push(line);
      this.metrics.visibleLinesObserved += 1;
    }

    // Cooperatively process any queued background lines within the slice budget.
    while (this.pendingQueue.length > 0) {
      if (nowMs() - startMs >= this.sliceBudgetMs) {
        this.metrics.yieldCount += 1;
        this.schedule('lines', origin);
        break;
      }
      const lineNo = this.pendingQueue.shift()!;
      if (lineNo >= start && lineNo <= end) { continue; }
      const observed = this.readAndRegister(lineNo, false);
      if (observed && !seenStarts.has(observed.startBufferLine)) {
        seenStarts.add(observed.startBufferLine);
        changed.push(observed);
      }
    }

    const duration = nowMs() - startMs;
    this.metrics.batchesProcessed += 1;
    this.metrics.linesObserved += changed.length;
    this.metrics.lastBatchDurationMs = duration;
    if (duration > this.metrics.maxBatchDurationMs) {
      this.metrics.maxBatchDurationMs = duration;
    }

    this.notify({
      kind,
      buffer: buf.type,
      generation: this.generation,
      origin,
      visibleStartLine: start,
      visibleEndLine: end,
      changedLines: changed,
    });
  }

  private collectRange(start: number, end: number, visible: boolean): ObservedLogicalLine[] {
    if (!this.emulator?.readLogicalLineAt || end < start) {
      return [];
    }
    const result: ObservedLogicalLine[] = [];
    const seenStarts = new Set<number>();
    for (let row = start; row <= end; row += 1) {
      const observed = this.readAndRegister(row, visible);
      if (observed && !seenStarts.has(observed.startBufferLine)) {
        seenStarts.add(observed.startBufferLine);
        result.push(observed);
      }
    }
    return result;
  }

  private readAndRegister(bufferLineNumber: number, visible: boolean): ObservedLogicalLine | null {
    const raw = this.emulator?.readLogicalLineAt?.(bufferLineNumber);
    if (!raw || raw.text.length === 0) {
      return null;
    }
    return this.registerLineSnapshot({
      startBufferLine: raw.startBufferLine,
      endBufferLine: raw.endBufferLine,
      rawText: raw.text,
      rawSpans: raw.osc8Spans,
      visible,
      displayWidth: raw.displayWidth,
    });
  }

  private registerLineSnapshot(params: {
    startBufferLine: number;
    endBufferLine: number;
    rawText: string;
    rawSpans: readonly TerminalOsc8Span[];
    visible: boolean;
    displayWidth?: number;
  }): ObservedLogicalLine {
    const { startBufferLine, endBufferLine, rawText, rawSpans, visible, displayWidth } = params;
    const capped = capLine(rawText, rawSpans, this.maxLineChars);
    if (capped.truncated) {
      this.metrics.truncatedLines += 1;
    }
    const buffer = this.currentBuffer;
    const gen = this.currentGeneration;
    const key = `${buffer}:${gen}:${startBufferLine}`;
    const signature = `${capped.text}\u0000${spanSignature(capped.osc8Spans)}`;
    const existing = this.lineMeta.get(key);
    let logicalLineId: string;
    let revision: number;
    if (!existing) {
      this.idCounter += 1;
      logicalLineId = `${buffer}-${gen}-L${this.idCounter}`;
      revision = 1;
      this.lineMeta.set(key, { logicalLineId, revision, signature });
    } else if (existing.signature !== signature) {
      logicalLineId = existing.logicalLineId;
      revision = existing.revision + 1;
      this.lineMeta.set(key, { logicalLineId, revision, signature });
    } else {
      logicalLineId = existing.logicalLineId;
      revision = existing.revision;
    }
    // Bound metadata map to avoid unbounded growth on long sessions.
    if (this.lineMeta.size > 4000) {
      const dropCount = this.lineMeta.size - 2000;
      let dropped = 0;
      for (const mapKey of this.lineMeta.keys()) {
        this.lineMeta.delete(mapKey);
        dropped += 1;
        if (dropped >= dropCount) { break; }
      }
    }
    return {
      buffer,
      generation: gen,
      logicalLineId,
      revision,
      startBufferLine,
      endBufferLine,
      text: capped.text,
      osc8Spans: capped.osc8Spans,
      visible,
      ...(this.emulator?.cols ? { cols: this.emulator.cols } : {}),
      ...(displayWidth !== undefined ? { displayWidth } : {}),
    };
  }

  private notify(change: TerminalContentChange): void {
    for (const listener of this.listeners) {
      listener(change);
    }
  }
}
