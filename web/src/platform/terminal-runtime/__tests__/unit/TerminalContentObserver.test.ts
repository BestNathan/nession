import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type {
  TerminalBufferSnapshot,
  TerminalContentChange,
  TerminalDisposable,
  TerminalEmulator,
  TerminalOsc8Span,
  TerminalPointHit,
  TerminalWriteOrigin,
} from '../../emulator';
import { TerminalContentObserver } from '../../TerminalContentObserver';

interface FakeLine {
  startBufferLine: number;
  endBufferLine: number;
  text: string;
  osc8Spans: TerminalOsc8Span[];
}

function createFakeEmulator(initialLines: FakeLine[] = [], rows = 5) {
  let lines = [...initialLines];
  let bufferType: 'normal' | 'alternate' = 'normal';
  let generation = 1;
  let viewportY = 0;

  const writeListeners = new Set<(origin: TerminalWriteOrigin) => void>();
  const scrollListeners = new Set<() => void>();
  const resizeListeners = new Set<() => void>();
  const bufferListeners = new Set<() => void>();
  const clearListeners = new Set<() => void>();
  const scrolledTo: number[] = [];

  const sub = <T,>(set: Set<T>, fn: T): TerminalDisposable => {
    set.add(fn);
    return { dispose: () => set.delete(fn) };
  };

  const emulator = {
    element: null,
    cols: 80,
    rows,
    mount() {},
    unmount() {},
    dispose() {},
    write() {},
    resize() {},
    readBuffer(): TerminalBufferSnapshot {
      const length = lines.reduce((max, l) => Math.max(max, l.endBufferLine), 0);
      return { type: bufferType, length, viewportY, cursorX: 0, cursorY: 0 };
    },
    readModes() {
      return {
        applicationCursorKeysMode: false,
        bracketedPasteMode: false,
        mouseTrackingMode: 'none' as const,
        alternateBuffer: bufferType === 'alternate',
      };
    },
    cellDimensions: () => ({ width: 8, height: 16 }),
    onData: () => ({ dispose() {} }),
    onBinary: () => ({ dispose() {} }),
    onCursorMove: () => ({ dispose() {} }),
    onRender: () => ({ dispose() {} }),
    onScroll: (fn: () => void) => sub(scrollListeners, fn),
    onBufferChange: (fn: () => void) => sub(bufferListeners, fn),
    onModesChange: () => ({ dispose() {} }),
    onResize: (fn: () => void) => sub(resizeListeners, fn),
    onTitleChange: () => ({ dispose() {} }),
    onWriteParsed: (fn: (origin: TerminalWriteOrigin) => void) => sub(writeListeners, fn),
    onClear: (fn: () => void) => sub(clearListeners, fn),
    registerLinkMatcher: () => ({ dispose() {} }),
    registerClipboardHost: () => ({ dispose() {} }),
    input() {},
    paste() {},
    attachKeyEventHandler: () => {},
    clear() {
      lines = [];
      generation += 1;
      for (const fn of clearListeners) { fn(); }
    },
    focus() {},
    setInputEnabled() {},
    scrollToBottom() {},
    scrollPages() {},
    scrollLines() {},
    applyVisualScroll() {},
    setClearanceOffset() {},
    visualScrollOffsetPx: () => 0,
    attachCustomWheelHandler: () => {},
    setFontSize: () => ({ width: 8, height: 16 }),
    measureCell: () => ({ width: 8, height: 16 }),
    bufferGeneration: () => generation,
    readLogicalLineAt(lineNo: number) {
      const hit = lines.find((l) => lineNo >= l.startBufferLine && lineNo <= l.endBufferLine);
      return hit ? { ...hit } : null;
    },
    hitTestPoint(): TerminalPointHit | null {
      const hit = lines[0];
      if (!hit) { return null; }
      return {
        line: {
          buffer: bufferType,
          generation,
          logicalLineId: 'raw',
          revision: 1,
          ...hit,
          visible: true,
        },
        offset: 0,
        anchorRect: { left: 10, top: 20, right: 90, bottom: 36, width: 80, height: 16 },
      };
    },
    scrollToBufferLine(lineNo: number) {
      scrolledTo.push(lineNo);
    },
  } satisfies TerminalEmulator;

  return {
    emulator,
    scrolledTo,
    setLines(next: FakeLine[]) { lines = [...next]; },
    setViewportY(y: number) { viewportY = y; },
    emitWrite(origin: TerminalWriteOrigin = { source: 'live' }) {
      for (const fn of writeListeners) { fn(origin); }
    },
    emitResize() {
      for (const fn of resizeListeners) { fn(); }
    },
    switchBuffer(next: 'normal' | 'alternate') {
      bufferType = next;
      generation += 1;
      for (const fn of bufferListeners) { fn(); }
    },
  };
}

describe('TerminalContentObserver (#4877)', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it('batches rapid parsed writes and assigns stable logicalLineId + incrementing revision', () => {
    const fake = createFakeEmulator([
      { startBufferLine: 1, endBufferLine: 1, text: 'open src/main.ts:10:2', osc8Spans: [] },
    ]);
    const observer = new TerminalContentObserver({ batchMs: 100 });
    const changes: TerminalContentChange[] = [];
    observer.attach(fake.emulator);
    observer.subscribe((c) => changes.push(c));

    fake.emitWrite({ source: 'live' });
    fake.emitWrite({ source: 'live' });
    expect(changes).toHaveLength(0);

    vi.advanceTimersByTime(100);
    expect(changes).toHaveLength(1);
    const first = changes[0]!.changedLines[0]!;
    expect(first.revision).toBe(1);
    expect(first.visible).toBe(true);

    // Mutate same line content -> same logicalLineId, revision incremented.
    fake.setLines([
      { startBufferLine: 1, endBufferLine: 1, text: 'open src/main.ts:12:4', osc8Spans: [] },
    ]);
    fake.emitWrite({ source: 'live' });
    vi.advanceTimersByTime(100);
    expect(changes).toHaveLength(2);
    const second = changes[1]!.changedLines[0]!;
    expect(second.logicalLineId).toBe(first.logicalLineId);
    expect(second.revision).toBe(2);
    observer.dispose();
  });

  it('caps logical line length at maxLineChars and preserves truncated OSC 8 bounds', () => {
    const longText = 'https://example.com/' + 'a'.repeat(20_000);
    const fake = createFakeEmulator([
      {
        startBufferLine: 1,
        endBufferLine: 1,
        text: longText,
        osc8Spans: [{ start: 0, end: 19_000, uri: 'https://example.com' }],
      },
    ]);
    const observer = new TerminalContentObserver({ maxLineChars: 16_384 });
    observer.attach(fake.emulator);
    const snap = observer.snapshotVisibleLines();
    expect(snap).toHaveLength(1);
    expect(snap[0]!.text.length).toBe(16_384);
    expect(snap[0]!.osc8Spans[0]!.end).toBe(16_384);
    expect(observer.getMetrics().truncatedLines).toBeGreaterThanOrEqual(1);
    observer.dispose();
  });

  it('advances generation and emits buffer-change/clear/reset invalidations', () => {
    const fake = createFakeEmulator([
      { startBufferLine: 1, endBufferLine: 1, text: 'hello world', osc8Spans: [] },
    ]);
    const observer = new TerminalContentObserver();
    const events: TerminalContentChange[] = [];
    observer.attach(fake.emulator);
    observer.subscribe((c) => events.push(c));

    fake.switchBuffer('alternate');
    expect(events[0]!.kind).toBe('buffer-change');
    expect(events[0]!.buffer).toBe('alternate');
    expect(events[0]!.generation).toBe(2);

    fake.emulator.clear();
    expect(events[1]!.kind).toBe('clear');
    expect(events[1]!.generation).toBe(3);

    expect(observer.locateOccurrence('alternate', 2, 1)).toBe(false);
    expect(observer.locateOccurrence('alternate', 3, 1)).toBe(false);
    observer.dispose();
  });

  it('escalates pending replay origin when live output arrives in same batch', () => {
    const fake = createFakeEmulator([
      { startBufferLine: 1, endBufferLine: 1, text: '#4899', osc8Spans: [] },
    ]);
    const observer = new TerminalContentObserver({ batchMs: 100 });
    const events: TerminalContentChange[] = [];
    observer.attach(fake.emulator);
    observer.subscribe((c) => events.push(c));

    fake.emitWrite({ source: 'replay' });
    vi.advanceTimersByTime(100);
    expect(events[0]!.origin).toBe('replay');

    fake.emitWrite({ source: 'replay' });
    fake.emitWrite({ source: 'live' });
    vi.advanceTimersByTime(100);
    expect(events[1]!.origin).toBe('live');
    observer.dispose();
  });
});
