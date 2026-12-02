// @vitest-environment jsdom
// web/src/terminal/controller/__tests__/TerminalController.test.ts
import { describe, it, expect, vi, afterEach } from 'vitest';
import { TerminalController } from '@/platform/terminal-runtime/controller/TerminalController';
import { PendingInputQueue } from '@/platform/terminal-runtime/inputQueue';
import type { TerminalSession } from '@/product/terminal/state/session';
import type { TerminalTransport } from '@/platform/terminal-runtime/transport/TerminalTransport';
import { CapsuleOcclusionScroll } from '@/platform/terminal-runtime/capsule/occlusionScroll';
import { DEFAULT_TERMINAL_COLS } from '@/platform/terminal-runtime/terminalConfig';

// xterm.open() requires window.matchMedia in jsdom (same stub as TerminalView.test.ts).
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

interface MockTransport extends TerminalTransport {
  send: ReturnType<typeof vi.fn<(data: string) => void>>;
  sendResize: ReturnType<typeof vi.fn<(cols: number, rows: number) => void>>;
  flushInputBuffer: ReturnType<typeof vi.fn<() => void>>;
  flushPendingResize: ReturnType<typeof vi.fn<() => void>>;
  flushAllOutbound: ReturnType<typeof vi.fn<() => void>>;
  dispose: ReturnType<typeof vi.fn<() => void>>;
}

function makeTransport(): MockTransport {
  return {
    mode: 'p2p',
    send: vi.fn<(data: string) => void>(),
    sendResize: vi.fn<(cols: number, rows: number) => void>(),
    flushInputBuffer: vi.fn<() => void>(),
    flushPendingResize: vi.fn<() => void>(),
    flushAllOutbound: vi.fn<() => void>(),
    onOutput: null,
    onResize: null,
    onError: null,
    dispose: vi.fn<() => void>(),
  };
}

/**
 * A transport whose outbound bytes are taken by the real sequenced-input queue
 * (#1307). This is what "allocate an Input Sequence" means concretely: the
 * first call gives the chunk position `seqStart = seqEnd = appliedThrough + 1`.
 */
function sequencedTransport(): { transport: MockTransport; queue: PendingInputQueue } {
  const transport = makeTransport();
  const queue = new PendingInputQueue({ maxChunks: 64, maxBytes: 4096, maxAgeMs: 60_000 });
  queue.reconcile({ sessionName: 'sess', inputEpoch: 1 }, 0);
  transport.send.mockImplementation((data: string) => {
    queue.accept(data);
  });
  return { transport, queue };
}

function makeSession(overrides: Partial<TerminalSession> = {}): TerminalSession {
  return {
    id: 'agent1:sess',
    name: 'sess',
    status: 'connected',
    mode: 'p2p',
    startedAt: 1,
    ...overrides,
  };
}

/** Let attach()'s requestAnimationFrame fire and xterm's async write flush. */
function flush(): Promise<void> {
  return new Promise((resolve) => { setTimeout(resolve, 50); });
}

// ── ResizeObserver capture ──────────────────────────────────────────────────

let capturedCallback: ResizeObserverCallback | null = null;
let capturedObserver: ResizeObserver | null = null;
let observedElement: Element | null = null;

class CapturingResizeObserver {
  callback: ResizeObserverCallback;
  constructor(callback: ResizeObserverCallback) {
    this.callback = callback;
    capturedCallback = callback;
    capturedObserver = this as unknown as ResizeObserver;
  }
  observe(target: Element): void {
    observedElement = target;
  }
  unobserve(_target: Element): void {
    void _target;
  }
  disconnect(): void {}
}

function installCapturingResizeObserver(): () => void {
  const original = globalThis.ResizeObserver;
  capturedCallback = null;
  capturedObserver = null;
  observedElement = null;
  globalThis.ResizeObserver = CapturingResizeObserver;
  return () => {
    globalThis.ResizeObserver = original;
  };
}

/** Manually complete xterm parser callbacks instead of assuming write() is synchronous. */
function delayedParser(controller: TerminalController) {
  const callbacks: Array<() => void> = [];
  const spy = vi.spyOn(controller.terminal!, 'write').mockImplementation(
    ((_data: unknown, callback?: () => void) => {
      if (callback) { callbacks.push(callback); }
    }) as never,
  );
  const finish = () => {
    const callback = callbacks.shift();
    expect(callback).toBeDefined();
    callback!();
  };
  return { callbacks, spy, finish };
}

/**
 * The link providers xterm holds right now (#2879 SC-03).
 *
 * xterm registers its OSC 8 provider at construction, so the baseline is one;
 * each emulator registration adds exactly one entry.
 */
function linkProviderCount(terminal: unknown): number {
  const core = (terminal as {
    _core: { _linkProviderService: { linkProviders: unknown[] } };
  })._core;
  return core._linkProviderService.linkProviders.length;
}

// ── Tests ───────────────────────────────────────────────────────────────────

describe('TerminalController', () => {
  const hosts: HTMLDivElement[] = [];

  afterEach(() => {
    for (const el of hosts) {
      document.body.removeChild(el);
    }
    hosts.length = 0;
  });

  function host(): HTMLDivElement {
    const el = document.createElement('div');
    document.body.appendChild(el);
    hosts.push(el);
    return el;
  }

  it('stores the session and exposes its id', () => {
    const controller = new TerminalController(makeSession(), () => makeTransport());
    expect(controller.sessionId).toBe('agent1:sess');
    expect(controller.session.name).toBe('sess');
    expect(controller.session.mode).toBe('p2p');
  });

  it('defaults to terminal input mode', () => {
    const controller = new TerminalController(makeSession(), () => makeTransport());
    expect(controller.getInputMode()).toEqual({ type: 'terminal' });
  });

  it('setInputMode/getInputMode round-trip', () => {
    const controller = new TerminalController(makeSession(), () => makeTransport());
    controller.setInputMode({ type: 'search' });
    expect(controller.getInputMode()).toEqual({ type: 'search' });
  });

  it('send delegates to the transport', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.send('hello');

    expect(transport.send).toHaveBeenCalledWith('hello');
  });

  it('routes xterm keyboard input through the input router to the transport', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.terminal!.input('ls -la');

    expect(transport.send).toHaveBeenCalledWith('ls -la');
  });

  it('forwards programmatic Ctrl+D bytes to the PTY (#4872 keeps raw semantics)', () => {
    // The interactive chord is consumed before encoding (#4872); an explicit
    // programmatic input still carries a literal byte to the PTY.
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.terminal!.input('\x04');

    expect(transport.send).toHaveBeenCalledWith('\x04');
  });

  it('consumes a physical Ctrl+D before transport input and sequence allocation (#4872)', () => {
    const { transport, queue } = sequencedTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    transport.send.mockClear();

    const textarea = controller.terminal!.element?.querySelector('.xterm-helper-textarea');
    expect(textarea).not.toBeNull();
    // jsdom reports keyCode 0 unless it is supplied; xterm's keyboard evaluator
    // is keyCode-driven, so without 68 a pre-fix build would encode nothing and
    // these no-send/queue assertions could pass vacuously.
    const ctrlDInit = {
      key: 'd',
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
      keyCode: 68,
      which: 68,
    } as KeyboardEventInit & { keyCode: number; which: number };
    const event = new KeyboardEvent('keydown', ctrlDInit);
    textarea!.dispatchEvent(event);
    textarea!.dispatchEvent(new KeyboardEvent('keydown', {
      ...ctrlDInit,
      repeat: true,
    }));

    expect(event.defaultPrevented).toBe(true);
    expect(transport.send).not.toHaveBeenCalled();
    // No Input Sequence was allocated and no ACK/replay state moved: the
    // queue is the owner of `seqStart`/`seqEnd` (#1307).
    expect(queue.size).toBe(0);
    expect(queue.appliedThrough).toBe(0);
    expect(queue.lastDrop).toBeNull();
    expect(queue.outboundFrame()).toBeNull();

    // Positive control: the same queue does number the next real input.
    controller.terminal!.input('x');
    expect(queue.outboundFrame()).toEqual({ data: 'x', seqStart: 1, seqEnd: 1 });
    controller.dispose();
  });

  it('does not allocate transport input for the capsule Ctrl+D chord (#4872)', () => {
    const { transport, queue } = sequencedTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.sendChord('ctrl', 'D');
    controller.sendChord('ctrl', 'D');
    controller.sendChord('ctrl', 'D');
    expect(transport.send).not.toHaveBeenCalled();
    expect(queue.size).toBe(0);
    expect(queue.appliedThrough).toBe(0);
    expect(queue.outboundFrame()).toBeNull();

    // Every other chord still takes the single atomic, sequenced input path.
    controller.sendChord('ctrl', 'C');
    expect(transport.send).toHaveBeenCalledWith('\x03');
    expect(queue.outboundFrame()).toEqual({ data: '\x03', seqStart: 1, seqEnd: 1 });
    controller.dispose();
  });

  it('sends one keystroke exactly once after a detach and re-attach (#1096)', () => {
    // `detach()` used `setMode({ type: 'terminal' })` to mean "deactivate", but
    // setMode deactivates and then re-activates the handler for the requested
    // mode — and the requested mode is the active one. So it deactivated and
    // immediately re-activated, leaving a live `onData` subscription on a
    // router that was dropped straight after, with nothing left holding a
    // reference to release it. Each keystroke then reached the PTY once per
    // leaked subscription: `x` arrived as `xx`.
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    const el = host();

    controller.attach(el);
    controller.detach();
    controller.attach(el);
    controller.terminal!.input('x');

    expect(transport.send).toHaveBeenCalledTimes(1);
    expect(transport.send).toHaveBeenCalledWith('x');
    controller.dispose();
  });

  it('sends one keystroke exactly once after five attach/detach cycles (#1096)', () => {
    // The leak is cumulative, not capped at 2x.
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    const el = host();

    for (let cycle = 0; cycle < 5; cycle += 1) {
      controller.attach(el);
      controller.detach();
    }
    controller.attach(el);
    controller.terminal!.input('x');

    expect(transport.send).toHaveBeenCalledTimes(1);
    controller.dispose();
  });

  it('sends one keystroke exactly once after a viewport reparent (#1096)', () => {
    // The reparent branch tore down a different subset than `detach()` — the
    // transport and the capsule scroll, but not the input handler, the IME,
    // the resize observer or the title subscription. A React remount therefore
    // leaked a subscription the next wiring doubled.
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);

    controller.attach(host());
    controller.attach(host());
    controller.terminal!.input('x');

    expect(transport.send).toHaveBeenCalledTimes(1);
    controller.dispose();
  });

  it('forwards raw programmatic Ctrl+D (send("\\x04")) to the PTY (#4872 keeps raw semantics)', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.send('\x04');

    expect(transport.send).toHaveBeenCalledWith('\x04');
  });

  it('flushInputBuffer delegates to the transport', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.flushInputBuffer();

    expect(transport.flushInputBuffer).toHaveBeenCalledTimes(1);
  });

  it('flushAllOutbound delegates to the transport', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.flushAllOutbound();

    expect(transport.flushAllOutbound).toHaveBeenCalledTimes(1);
  });

  it('write writes to the xterm display', () => {
    const controller = new TerminalController(makeSession(), () => makeTransport());
    controller.attach(host());

    const writeSpy = vi.spyOn(controller.terminal!, 'write');
    controller.write('abc');
    expect(writeSpy).toHaveBeenCalledWith('abc', expect.any(Function));
  });

  it('paste delegates to xterm.paste', () => {
    const controller = new TerminalController(makeSession(), () => makeTransport());
    controller.attach(host());

    const pasteSpy = vi.spyOn(controller.terminal!, 'paste');
    controller.paste('pasted');
    expect(pasteSpy).toHaveBeenCalledWith('pasted');
  });

  it('clear delegates to xterm.clear', () => {
    const controller = new TerminalController(makeSession(), () => makeTransport());
    controller.attach(host());

    const clearSpy = vi.spyOn(controller.terminal!, 'clear');
    controller.clear();
    expect(clearSpy).toHaveBeenCalled();
  });

  it('focus delegates to xterm.focus', () => {
    const controller = new TerminalController(makeSession(), () => makeTransport());
    controller.attach(host());

    const focusSpy = vi.spyOn(controller.terminal!, 'focus');
    controller.focus();
    expect(focusSpy).toHaveBeenCalled();
  });

  it('attach creates xterm, mounts it, and wires transport.onOutput', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    const el = host();

    controller.attach(el);

    expect(controller.terminal).not.toBeNull();
    expect(controller.terminal!.element).toBeDefined();
    expect(el.contains(controller.terminal!.element!)).toBe(true);

    // Output from the transport lands in the xterm display.
    const writeSpy = vi.spyOn(controller.terminal!, 'write');
    transport.onOutput!(new Uint8Array([104, 105]));
    expect(writeSpy).toHaveBeenCalledWith(new Uint8Array([104, 105]), expect.any(Function));
  });

  it('writes transport output to the terminal in parser order', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([1]));
    transport.onOutput!(new Uint8Array([2]));
    expect(h.spy).toHaveBeenCalledTimes(1);
    expect(h.spy).toHaveBeenNthCalledWith(1, new Uint8Array([1]), expect.any(Function));
    h.finish();
    expect(h.spy).toHaveBeenCalledTimes(2);
    expect(h.spy).toHaveBeenNthCalledWith(2, new Uint8Array([2]), expect.any(Function));
    h.finish();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('replaces a halted renderer and resumes writing after a writer overflow (#2196)', async () => {
    const transports: MockTransport[] = [];
    const events = {
      onStreamTruncated: vi.fn(),
      onRendererReplaced: vi.fn(),
      onTransportReady: vi.fn(),
    };
    const controller = new TerminalController(makeSession(), () => {
      const transport = makeTransport();
      transports.push(transport);
      return transport;
    }, {
      rendererType: 'canvas',
      events,
      // The production bound is 4 096 events; the smallest useful bound makes
      // the halt deterministic without writing megabytes in jsdom.
      writerLimits: { maxEvents: 2 },
    });
    const el = host();
    controller.attach(el);

    const first = controller.terminal!;
    const h = delayedParser(controller);
    const transport = transports[0]!;
    transport.onOutput!(new Uint8Array([1]));
    transport.onOutput!(new Uint8Array([2]));
    // One parse still pending plus two queued operations exceeds the bound.
    transport.onOutput!(new Uint8Array([3]));
    h.spy.mockRestore();

    expect(events.onStreamTruncated).toHaveBeenCalledTimes(1);
    // The replacement is deferred out of the writer's own call stack.
    await flush();

    expect(events.onRendererReplaced).toHaveBeenCalledTimes(1);
    const replacement = controller.terminal!;
    expect(replacement).not.toBe(first);
    expect(el.contains(replacement.element!)).toBe(true);
    expect(el.contains(first.element!)).toBe(false);
    // The old transport was retired with the renderer it delivered into, and
    // a fresh one is bound to the replacement.
    expect(transport.dispose).toHaveBeenCalled();
    expect(transports.length).toBeGreaterThanOrEqual(2);

    // The replacement accepts output: a halted writer would drop this.
    transports[transports.length - 1]!.onOutput!(new TextEncoder().encode('AFTER-OVERFLOW'));
    await flush();
    const buffer = replacement.buffer.active;
    const lines: string[] = [];
    for (let i = 0; i < buffer.length; i += 1) {
      lines.push(buffer.getLine(i)?.translateToString(true) ?? '');
    }
    expect(lines.join('\n')).toContain('AFTER-OVERFLOW');
    controller.dispose();
  });

  it('keeps one link registration across renderer replacement and disposes its latest provider (#2879 SC-03)', async () => {
    const transports: MockTransport[] = [];
    const events = {
      onStreamTruncated: vi.fn(),
      onRendererReplaced: vi.fn(),
    };
    const controller = new TerminalController(makeSession(), () => {
      const transport = makeTransport();
      transports.push(transport);
      return transport;
    }, {
      rendererType: 'canvas',
      events,
      writerLimits: { maxEvents: 2 },
    });
    const el = host();
    controller.attach(el);

    const baseline = linkProviderCount(controller.terminal);
    const activation = vi.fn();
    const disposable = controller.registerLinkMatcher((line) => (
      line.text.includes('LINK')
        ? [{ startIndex: 0, endIndex: 4, activate: activation }]
        : []
    ));
    expect(disposable).not.toBeNull();
    expect(linkProviderCount(controller.terminal)).toBe(baseline + 1);

    // Halt the writer and replace the xterm instance. The matcher must follow
    // the replacement as one registration, not accumulate a second provider.
    const first = controller.terminal!;
    const h = delayedParser(controller);
    const transport = transports[0]!;
    transport.onOutput!(new Uint8Array([1]));
    transport.onOutput!(new Uint8Array([2]));
    transport.onOutput!(new Uint8Array([3]));
    h.spy.mockRestore();
    await flush();

    expect(events.onRendererReplaced).toHaveBeenCalledTimes(1);
    expect(controller.terminal).not.toBe(first);
    expect(linkProviderCount(controller.terminal)).toBe(baseline + 1);

    // The public disposal must release the provider on the live replacement —
    // the stale provider captured at registration time is long gone.
    disposable!.dispose();
    expect(linkProviderCount(controller.terminal)).toBe(baseline);
    // Idempotent: disposing once must not remove a provider registered later.
    const second = controller.registerLinkMatcher(() => []);
    expect(linkProviderCount(controller.terminal)).toBe(baseline + 1);
    disposable!.dispose();
    expect(linkProviderCount(controller.terminal)).toBe(baseline + 1);
    second!.dispose();
    expect(linkProviderCount(controller.terminal)).toBe(baseline);
    controller.dispose();
  });

  it('does not duplicate a matcher registered before attach (#2879 SC-03)', () => {
    const controller = new TerminalController(makeSession(), () => makeTransport(), {
      rendererType: 'canvas',
    });
    const disposable = controller.registerLinkMatcher(() => []);
    const el = host();
    controller.attach(el);

    // attach() rewires the registration onto the mounted instance; the
    // pre-attach provider is disposed, so exactly one remains.
    expect(linkProviderCount(controller.terminal)).toBe(1 + 1);

    disposable!.dispose();
    expect(linkProviderCount(controller.terminal)).toBe(1);
    controller.dispose();
  });

  it('reports sequenced Agent events after FIFO xterm parse, not when delivered (#1950)', () => {    const transport = makeTransport();
    const onStreamEventParsed = vi.fn();
    const controller = new TerminalController(makeSession(), () => transport, {
      rendererType: 'canvas', events: { onStreamEventParsed },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    // jsdom has no xterm render dimensions. The real resize schedules a
    // viewport timer that can fire after teardown and throw asynchronously.
    // Assert FIFO resize completion with a synchronous spy, not that timer.
    const resizeSpy = vi.spyOn(controller.terminal!, 'resize').mockImplementation(() => {});
    const first = { streamEpoch: 7, streamSeq: 10 };
    const resized = { streamEpoch: 7, streamSeq: 11 };
    const last = { streamEpoch: 7, streamSeq: 12 };
    transport.onOutput!(new Uint8Array([65]), undefined, first);
    transport.onResize!(120, 30, resized);
    transport.onOutput!(new Uint8Array([66]), undefined, last);
    expect(onStreamEventParsed).not.toHaveBeenCalled();
    expect(h.spy).toHaveBeenCalledTimes(1);
    h.finish();
    expect(onStreamEventParsed.mock.calls.map((call) => call[0])).toEqual([first, resized]);
    expect(h.spy).toHaveBeenCalledTimes(2);
    h.finish();
    expect(onStreamEventParsed.mock.calls.map((call) => call[0])).toEqual([first, resized, last]);
    expect(onStreamEventParsed.mock.calls.map((call) => call[1])).toEqual([1, 0, 1]);

    // Legacy frames and local display bytes are not Agent timeline events.
    transport.onOutput!(new Uint8Array([67]));
    transport.onResize!(80, 25);
    controller.write('local');
    h.finish();
    h.finish();
    expect(onStreamEventParsed).toHaveBeenCalledTimes(3);
    expect(resizeSpy).toHaveBeenCalledWith(120, 30);
    resizeSpy.mockRestore();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('does not report bootstrap parsing or late transport callbacks as current Agent events (#1950)', () => {
    const first = makeTransport();
    const second = makeTransport();
    const transports = [first, second];
    const onStreamEventParsed = vi.fn();
    const controller = new TerminalController(makeSession(), () => transports.shift()!, {
      rendererType: 'canvas', events: { onStreamEventParsed },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    first.onOutput!(new Uint8Array([49]), { requestedLines: 5000, truncated: false });
    h.finish(); // snapshot reset
    h.finish(); // snapshot bytes
    expect(onStreamEventParsed).not.toHaveBeenCalled();

    first.onOutput!(new Uint8Array([50]), undefined, { streamEpoch: 7, streamSeq: 2 });
    controller.attach(host()); // old subscriber no longer owns current delivery
    h.finish(); // old frame parsed but callback cannot certify the new subscription
    expect(onStreamEventParsed).not.toHaveBeenCalled();
    second.onOutput!(new Uint8Array([51]), undefined, { streamEpoch: 7, streamSeq: 3 });
    h.finish();
    expect(onStreamEventParsed).toHaveBeenCalledOnce();
    expect(onStreamEventParsed).toHaveBeenCalledWith({ streamEpoch: 7, streamSeq: 3 }, 1);
    second.onOutput!(new Uint8Array([52]), undefined, { streamEpoch: 7, streamSeq: 4 });
    controller.dispose();
    h.finish(); // disposed instance ignores even a previously queued callback
    expect(onStreamEventParsed).toHaveBeenCalledOnce();
    h.spy.mockRestore();
  });

  it('returns a retained renderer to the pane buffer and caret named by the bootstrap (#2464)', async () => {
    const first = makeTransport();
    const second = makeTransport();
    const transports = [first, second];
    const controller = new TerminalController(makeSession(), () => transports.shift()!);
    controller.attach(host());
    await flush();

    // A TUI puts the retained xterm on the alternate screen.
    first.onOutput!(new TextEncoder().encode('\x1b[?1049h'), undefined);
    await flush();
    expect(controller.terminal!.buffer.active.type).toBe('alternate');

    // The transport is replaced while the pane has gone back to its normal
    // screen. The second attach keeps the renderer, and the bootstrap states
    // the buffer, clears it and places the caret — the Agent started emitting
    // both in #2464. Neither the client's reset (which ran on the alternate
    // buffer) nor the text alone can do this.
    controller.attach(host());
    await flush();
    second.onOutput!(
      new TextEncoder().encode('\x1b[?1049l\x1b[2J\x1b[Hshell\r\n\x1b[2;3H'),
      {
        requestedLines: 5000, truncated: false,
        cutConsistency: 'unverified', fidelity: 'screen-only',
      },
    );
    await flush();

    expect(controller.terminal!.buffer.active.type).toBe('normal');
    expect(controller.terminal!.buffer.active.getLine(0)?.translateToString(true))
      .toContain('shell');
    expect(controller.terminal!.buffer.active.cursorX).toBe(2);
    expect(controller.terminal!.buffer.active.cursorY).toBe(1);
    controller.dispose();
  });

  it('adopts the capture screen before parsing it, so the shrink that follows keeps the tail (#2483)', async () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    await flush();

    // A reloaded page's renderer before its first measurement: a **taller**
    // placeholder than the pane the capture came from. The snapshot's trailing
    // absolute caret addresses a row on the pane's screen, so written here it
    // would land above the end of the buffer and the shrink below would reflow
    // away every line after it.
    controller.terminal!.resize(80, 24);
    await flush();

    const lines = [
      "runner:~$ printf '%s' 'x' | base64 -d > inline-repaint.sh",
      'runner:~$ bash inline-repaint.sh',
      ...Array.from(
        { length: 20 },
        (_, i) => `REPAINT-initial-${String(i + 1).padStart(4, '0')}`,
      ),
    ];
    transport.onOutput!(
      new TextEncoder().encode(`\x1b[2J\x1b[H${lines.join('\r\n')}\x1b[16;1H`),
      {
        requestedLines: 5000, truncated: false,
        cutConsistency: 'atomic', fidelity: 'screen-only', streamEpoch: 3, throughSeq: 0,
        paneCols: 80, paneRows: 16,
      },
    );
    // The browser's own layout settles to the pane's size afterwards.
    transport.onResize!(80, 16);
    await flush();

    expect(controller.terminal!.rows).toBe(16);
    const buffer = controller.terminal!.buffer.active;
    const text: string[] = [];
    for (let i = 0; i < buffer.length; i += 1) {
      const line = buffer.getLine(i);
      if (line) { text.push(line.translateToString(true)); }
    }
    expect(text.join('\n').match(/REPAINT-initial-0020/g) ?? []).toHaveLength(1);
    expect(text.join('\n')).toContain('REPAINT-initial-0001');
    controller.dispose();
  });

  it('replaces scrollback only for an atomic full-VT complete checkpoint (#2008)', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    const h = delayedParser(controller);
    const resetSpy = vi.spyOn(controller.terminal!, 'reset');
    transport.onOutput!(new Uint8Array([104, 105]), {
      requestedLines: 5000, truncated: false,
      cutConsistency: 'atomic', fidelity: 'full-vt', streamEpoch: 9, throughSeq: 7,
    });
    expect(h.spy).toHaveBeenNthCalledWith(1, '\x1b[2J\x1b[3J\x1b[H', expect.any(Function));
    expect(h.spy).toHaveBeenCalledTimes(1);
    h.finish();
    expect(h.spy).toHaveBeenNthCalledWith(2, new Uint8Array([104, 105]), expect.any(Function));
    expect(resetSpy).not.toHaveBeenCalled();
    h.finish();
    h.spy.mockRestore();
    resetSpy.mockRestore();
    controller.dispose();
  });

  it('establishes a parser baseline only after an atomic stream prefix parses (#2120)', () => {
    const transport = makeTransport();
    const onStreamBaseline = vi.fn();
    const onBootstrapApplied = vi.fn();
    const controller = new TerminalController(makeSession(), () => transport, {
      rendererType: 'canvas', events: { onStreamBaseline, onBootstrapApplied },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([104, 105]), {
      requestedLines: 5000, truncated: false,
      cutConsistency: 'atomic', fidelity: 'partial', streamEpoch: 9, throughSeq: 7,
    });
    // A complete replay of the Agent event log requires an empty renderer,
    // so the scrollback goes too — unlike a screen-only capture.
    expect(h.spy).toHaveBeenNthCalledWith(1, '\x1b[2J\x1b[3J\x1b[H', expect.any(Function));
    // Handing the prefix to xterm is not proof that it parsed.
    expect(onStreamBaseline).not.toHaveBeenCalled();
    h.finish(); // reset parsed
    expect(onStreamBaseline).not.toHaveBeenCalled();
    h.finish(); // prefix parsed
    expect(onStreamBaseline).toHaveBeenCalledOnce();
    expect(onStreamBaseline).toHaveBeenCalledWith({
      kind: 'verified', streamEpoch: 9, appliedThrough: 7,
    });
    // Partial fidelity is a stream position, never a history repair.
    expect(onBootstrapApplied).not.toHaveBeenCalled();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('establishes an epoch-start baseline without wiping scrollback (#2124)', () => {
    const transport = makeTransport();
    const onStreamBaseline = vi.fn();
    const onBootstrapApplied = vi.fn();
    const controller = new TerminalController(makeSession(), () => transport, {
      rendererType: 'canvas', events: { onStreamBaseline, onBootstrapApplied },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([104, 105]), {
      requestedLines: 5000, truncated: true,
      cutConsistency: 'atomic', fidelity: 'screen-only', streamEpoch: 5, throughSeq: 0,
    });
    // Position 0 has no replay to apply, so the scrollback the screen-only
    // capture cannot restore is preserved.
    expect(h.spy).toHaveBeenNthCalledWith(1, '\x1b[2J\x1b[H', expect.any(Function));
    expect(onStreamBaseline).not.toHaveBeenCalled();
    h.finish(); // screen reset
    expect(onStreamBaseline).not.toHaveBeenCalled();
    h.finish(); // capture parsed
    expect(onStreamBaseline).toHaveBeenCalledOnce();
    expect(onStreamBaseline).toHaveBeenCalledWith({
      kind: 'verified', streamEpoch: 5, appliedThrough: 0,
    });
    expect(onBootstrapApplied).not.toHaveBeenCalled();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('replaces the buffer with a complete history capture at an epoch start (#2160)', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([104, 105]), {
      requestedLines: 5000, truncated: false,
      cutConsistency: 'atomic', fidelity: 'screen-only', streamEpoch: 5, throughSeq: 0,
    });
    // The capture is the pane's history at an exact stream position, so the
    // retained buffer it would otherwise be appended to goes first.
    // Appending re-writes every retained line the capture overlaps (#2160).
    expect(h.spy).toHaveBeenNthCalledWith(1, '\x1b[2J\x1b[3J\x1b[H', expect.any(Function));
    h.finish();
    h.finish();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('reports a complete history capture as a history repair (#2155)', () => {
    const transport = makeTransport();
    const onBootstrapApplied = vi.fn();
    const controller = new TerminalController(makeSession(), () => transport, {
      rendererType: 'canvas', events: { onBootstrapApplied },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([104, 105]), {
      requestedLines: 5000, truncated: false,
      cutConsistency: 'atomic', fidelity: 'screen-only', streamEpoch: 5, throughSeq: 0,
    });
    // Parsing is what proves it; handing the bytes to xterm is not.
    expect(onBootstrapApplied).not.toHaveBeenCalled();
    h.finish();
    h.finish();
    expect(onBootstrapApplied).toHaveBeenCalledOnce();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('does not report a screen-only repaint as a history repair (#2155)', () => {
    const transport = makeTransport();
    const onBootstrapApplied = vi.fn();
    const controller = new TerminalController(makeSession(), () => transport, {
      rendererType: 'canvas', events: { onBootstrapApplied },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([104, 105]), {
      requestedLines: 0, truncated: false,
      cutConsistency: 'atomic', fidelity: 'screen-only', streamEpoch: 5, throughSeq: 0,
    });
    h.finish();
    h.finish();
    expect(onBootstrapApplied).not.toHaveBeenCalled();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('does not establish a baseline from a superseded bootstrap write (#2120)', () => {
    const transport = makeTransport();
    const onStreamBaseline = vi.fn();
    const controller = new TerminalController(makeSession(), () => transport, {
      rendererType: 'canvas', events: { onStreamBaseline },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([49]), {
      requestedLines: 5000, truncated: false,
      cutConsistency: 'atomic', fidelity: 'partial', streamEpoch: 9, throughSeq: 7,
    });
    transport.onOutput!(new Uint8Array([50]), {
      requestedLines: 5000, truncated: false,
      cutConsistency: 'atomic', fidelity: 'partial', streamEpoch: 9, throughSeq: 11,
    });
    h.finish(); // old reset
    h.finish(); // superseded prefix
    expect(onStreamBaseline).not.toHaveBeenCalled();
    h.finish(); // latest reset
    h.finish(); // latest prefix
    expect(onStreamBaseline).toHaveBeenCalledOnce();
    expect(onStreamBaseline).toHaveBeenCalledWith({
      kind: 'verified', streamEpoch: 9, appliedThrough: 11,
    });
    h.spy.mockRestore();
    controller.dispose();
  });

  it('does not establish a baseline from a replaced transport (#2120)', () => {
    const first = makeTransport();
    const second = makeTransport();
    const transports = [first, second];
    const onStreamBaseline = vi.fn();
    const controller = new TerminalController(makeSession(), () => transports.shift()!, {
      rendererType: 'canvas', events: { onStreamBaseline },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    first.onOutput!(new Uint8Array([49]), {
      requestedLines: 5000, truncated: false,
      cutConsistency: 'atomic', fidelity: 'partial', streamEpoch: 9, throughSeq: 7,
    });
    h.finish(); // first transport reset
    controller.attach(host()); // same xterm, new transport
    h.finish(); // old transport's prefix callback
    expect(onStreamBaseline).not.toHaveBeenCalled();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('keeps existing scrollback and recovery gap when a complete tmux capture is unverified (#2008)', () => {
    const transport = makeTransport();
    const onBootstrapApplied = vi.fn();
    const onStreamBaseline = vi.fn();
    const controller = new TerminalController(makeSession(), () => transport, {
      rendererType: 'canvas', events: { onBootstrapApplied, onStreamBaseline },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([104, 105]), {
      requestedLines: 5000, truncated: false,
      cutConsistency: 'unverified', fidelity: 'screen-only',
    });
    expect(h.spy).toHaveBeenNthCalledWith(1, '\x1b[2J\x1b[H', expect.any(Function));
    h.finish(); // screen-only reset
    h.finish(); // parsed tmux text, not atomic stream cut
    expect(controller.hasSessionOutput).toBe(true);
    expect(onBootstrapApplied).not.toHaveBeenCalled();
    expect(onStreamBaseline).not.toHaveBeenCalled();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('keeps the scrollback when the snapshot the agent sent was cut short (#1305)', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([104, 105]), { requestedLines: 5000, truncated: true });
    expect(h.spy).toHaveBeenNthCalledWith(1, '\x1b[2J\x1b[H', expect.any(Function));
    expect(h.spy).toHaveBeenCalledTimes(1);
    h.finish();
    expect(h.spy).toHaveBeenNthCalledWith(2, new Uint8Array([104, 105]), expect.any(Function));
    h.finish();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('appends, without wiping, when the frame carries no marker', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([1]));
    transport.onOutput!(new Uint8Array([2]), undefined);
    expect(h.spy).toHaveBeenCalledTimes(1);
    h.finish();
    expect(h.spy).toHaveBeenNthCalledWith(1, new Uint8Array([1]), expect.any(Function));
    expect(h.spy).toHaveBeenNthCalledWith(2, new Uint8Array([2]), expect.any(Function));
    h.finish();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('reports hasSessionOutput only once output has arrived, bootstrap included', async () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    // A freshly attached controller is what a page reload produces, and it is
    // the case a bootstrap exists for.
    expect(controller.hasSessionOutput).toBe(false);

    // A local write is display, not the session's history — it must not stop
    // the attach from asking for one.
    controller.write('local banner');
    expect(controller.hasSessionOutput).toBe(false);

    // A snapshot is handed over, not held: the flag answers "does my Terminal
    // hold the session's history", and xterm has not parsed this yet (#1491).
    // Lifting it here is how an attach that arrives mid-parse decides it needs
    // no snapshot — over a buffer that is still empty.
    // Wait for the *specific bootstrap write* to finish, not a 50ms sleep:
    // under concurrent CI load xterm can legitimately take longer to parse.
    // Intercept the callback while still performing the real xterm write.
    const terminal = controller.terminal!;
    const originalWrite = terminal.write.bind(terminal);
    let signalParsed: () => void = () => {};
    const bootstrapParsed = new Promise<void>((resolve) => { signalParsed = resolve; });
    const writeSpy = vi.spyOn(terminal, 'write').mockImplementation(
      ((data: string | Uint8Array, callback?: () => void) => {
        originalWrite(data, callback
          ? () => {
            callback();
            if (data instanceof Uint8Array) { signalParsed(); }
          }
          : undefined);
      }) as never,
    );

    transport.onOutput!(new Uint8Array([104, 105]), { requestedLines: 5000, truncated: false });
    expect(controller.hasSessionOutput).toBe(false);

    await bootstrapParsed;
    expect(controller.hasSessionOutput).toBe(true);
    writeSpy.mockRestore();
    controller.detach();
  });

  it('latches hasSessionOutput on arrival for live output, which has no completion (#1491)', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    // No bootstrap marker: this is the session's stream. Waiting for a write
    // callback here would report "no session output" for as long as the
    // callback takes — and there is nothing for it to prove.
    transport.onOutput!(new Uint8Array([104, 105]));
    expect(controller.hasSessionOutput).toBe(true);
    controller.detach();
  });

  it('distinguishes a parsed capture from live output (#2194)', async () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    const h = delayedParser(controller);

    // Live output answers "this Terminal holds something"; it proves nothing
    // about history, and a replacement renderer reaches this state before any
    // attach can ask.
    transport.onOutput!(new Uint8Array([104, 105]));
    expect(controller.hasSessionOutput).toBe(true);
    expect(controller.hasParsedCapture).toBe(false);
    h.finish();

    // A capture's parser callback is the history fact.
    transport.onOutput!(new Uint8Array([104, 105]), {
      requestedLines: 5000, truncated: false,
    });
    h.finish(); // buffer reset
    h.finish(); // snapshot bytes
    expect(controller.hasParsedCapture).toBe(true);
    h.spy.mockRestore();
    controller.dispose();
  });

  it('ignores a superseded snapshot when it finally lands (#1491)', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([49]), { requestedLines: 5000, truncated: false });
    transport.onOutput!(new Uint8Array([50]), { requestedLines: 5000, truncated: false });
    expect(h.spy).toHaveBeenCalledTimes(1);
    h.finish(); // first reset parsed
    h.finish(); // first snapshot parsed, but superseded
    expect(controller.hasSessionOutput).toBe(false);
    h.finish(); // second reset
    h.finish(); // latest snapshot
    expect(controller.hasSessionOutput).toBe(true);
    h.spy.mockRestore();
    controller.dispose();
  });

  it('reports bootstrap applied only after the latest atomic/full-VT snapshot parses (#2008)', () => {
    const transport = makeTransport();
    const onBootstrapApplied = vi.fn();
    const controller = new TerminalController(makeSession(), () => transport, {
      rendererType: 'canvas',
      events: { onBootstrapApplied },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    transport.onOutput!(new Uint8Array([49]), {
      requestedLines: 5000, truncated: false, cutConsistency: 'atomic', fidelity: 'full-vt', streamEpoch: 9, throughSeq: 7,
    });
    transport.onOutput!(new Uint8Array([50]), {
      requestedLines: 5000, truncated: false, cutConsistency: 'atomic', fidelity: 'full-vt', streamEpoch: 9, throughSeq: 7,
    });
    expect(onBootstrapApplied).not.toHaveBeenCalled();
    h.finish(); // old reset
    h.finish(); // old snapshot
    expect(onBootstrapApplied).not.toHaveBeenCalled();
    h.finish(); // latest reset
    expect(onBootstrapApplied).not.toHaveBeenCalled();
    h.finish(); // latest snapshot
    expect(onBootstrapApplied).toHaveBeenCalledTimes(1);
    transport.onOutput!(new Uint8Array([51]), { requestedLines: 5000, truncated: true });
    h.finish(); // truncated reset
    h.finish(); // truncated capture cannot repair the missing history
    expect(onBootstrapApplied).toHaveBeenCalledTimes(1);
    h.spy.mockRestore();
    controller.dispose();
  });

  it('does not accept a bootstrap parse callback from a replaced transport (#1645)', () => {
    const first = makeTransport();
    const second = makeTransport();
    const transports = [first, second];
    const onBootstrapApplied = vi.fn();
    const controller = new TerminalController(makeSession(), () => transports.shift()!, {
      rendererType: 'canvas',
      events: { onBootstrapApplied },
    });
    controller.attach(host());
    const h = delayedParser(controller);
    first.onOutput!(new Uint8Array([49]), { requestedLines: 5000, truncated: false });
    h.finish(); // first transport reset; its snapshot is now in flight
    controller.attach(host()); // same xterm, new transport
    h.finish(); // old transport's snapshot parse callback
    expect(onBootstrapApplied).not.toHaveBeenCalled();
    h.spy.mockRestore();
    controller.dispose();
  });

  it('detach disposes xterm, transport, and resize observer', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.detach();

    expect(transport.dispose).toHaveBeenCalled();
    expect(transport.onOutput).toBeNull();
    expect(controller.terminal).toBeNull();
  });

  it('resize updates xterm and notifies the transport', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.resize(120, 40);

    expect(transport.sendResize).toHaveBeenCalledWith(120, 40);
    expect(controller.terminal!.cols).toBe(120);
    expect(controller.terminal!.rows).toBe(40);
  });

  it('resizeLocal updates xterm without notifying the transport', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    controller.resizeLocal(120, 40);

    expect(controller.terminal!.cols).toBe(120);
    expect(controller.terminal!.rows).toBe(40);
    expect(transport.sendResize).not.toHaveBeenCalled();
  });

  it('serializes local grid fit behind an unfinished xterm parser write (#2283)', () => {
    // Red-before: resizeLocal previously called xterm.resize directly even if
    // the writer's current output had not completed parsing.
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    const parser = delayedParser(controller);
    const resize = vi.spyOn(controller.terminal!, 'resize').mockImplementation(() => {});
    transport.onOutput!(new Uint8Array([0x41]));
    expect(parser.callbacks).toHaveLength(1);

    controller.resizeLocal(120, 40);
    expect(resize).not.toHaveBeenCalled();
    expect(transport.sendResize).not.toHaveBeenCalled();

    parser.finish();
    expect(resize).toHaveBeenCalledOnce();
    expect(resize).toHaveBeenCalledWith(120, 40);

    resize.mockRestore();
    parser.spy.mockRestore();
    controller.dispose();
  });

  it('keeps a ResizeObserver fit behind the existing xterm parse callback (#2283)', async () => {
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      controller.attach(host());
      await flush();

      const parser = delayedParser(controller);
      const resize = vi.spyOn(controller.terminal!, 'resize').mockImplementation(() => {});
      transport.onOutput!(new Uint8Array([0x1b, 0x5b, 0x48]));
      expect(parser.callbacks).toHaveLength(1);

      const entry = {
        contentRect: { width: 1024, height: 600 },
      } as unknown as ResizeObserverEntry;
      capturedCallback!([entry], capturedObserver!);
      expect(resize).not.toHaveBeenCalled();

      parser.finish();
      expect(resize).toHaveBeenCalledWith(DEFAULT_TERMINAL_COLS, 37);
      resize.mockRestore();
      parser.spy.mockRestore();
      controller.dispose();
    } finally {
      restore();
    }
  });

  it('adopting control restates the measured viewport even when it was already sent (#2286)', async () => {
    // While this client was an observer the pane could have been moved to
    // another device's size. Adoption must therefore (a) forget the dedup
    // baseline and (b) measure **now**, not reuse what it last stated — the
    // two halves the PTY-follows-the-active-device contract turns on.
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const restateResize = vi.fn();
      transport.restateResize = restateResize;
      const controller = new TerminalController(makeSession(), () => transport);
      controller.attach(host());
      await flush(); // RAF fires → observe() captures the callback

      const entry = {
        contentRect: { width: 1024, height: 600 },
      } as unknown as ResizeObserverEntry;
      capturedCallback!([entry], capturedObserver!);
      expect(transport.sendResize).toHaveBeenLastCalledWith(DEFAULT_TERMINAL_COLS, 37);
      transport.sendResize.mockClear();

      controller.adoptControl();

      expect(restateResize).toHaveBeenCalledTimes(1);
      expect(transport.sendResize).toHaveBeenCalledWith(DEFAULT_TERMINAL_COLS, 37);
      expect(controller.terminal!.cols).toBe(DEFAULT_TERMINAL_COLS);
      expect(controller.terminal!.rows).toBe(37);
    } finally {
      restore();
    }
  });

  it('orders the adoption resize behind an unfinished parser write (#2286 SC-04)', async () => {
    // A takeover can land while xterm is mid-parse. The discrete handoff must
    // not mutate the buffer under output that was produced for the old grid;
    // it waits for the parser callback, exactly like an authoritative resize.
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      controller.attach(host());
      await flush();

      const entry = {
        contentRect: { width: 1024, height: 600 },
      } as unknown as ResizeObserverEntry;
      capturedCallback!([entry], capturedObserver!);

      const parser = delayedParser(controller);
      const resize = vi.spyOn(controller.terminal!, 'resize');
      resize.mockClear();

      transport.onOutput!(new Uint8Array([0x41]));
      expect(parser.callbacks).toHaveLength(1);

      // The well grows while the parse is unfinished, so adoption has a new
      // grid to apply. (Adoption at the *same* grid is a no-op mutation by
      // design — #2581 SC-06 — so it could not witness the ordering.)
      capturedCallback!([
        { contentRect: { width: 1024, height: 640 } } as unknown as ResizeObserverEntry,
      ], capturedObserver!);

      controller.adoptControl();
      expect(resize).not.toHaveBeenCalled();

      parser.finish();
      expect(resize).toHaveBeenCalledWith(DEFAULT_TERMINAL_COLS, 40);
    } finally {
      restore();
    }
  });

  it('an observer follows tmux resize rather than passive container reflow (#2286 SC-03)', async () => {
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const viewport = vi.fn();
      const controller = new TerminalController(makeSession(), () => transport, {
        rendererType: 'canvas',
        events: { onResize: viewport },
      });
      controller.attach(host());
      await flush();
      const initial = {
        contentRect: { width: 1024, height: 600 },
      } as unknown as ResizeObserverEntry;
      capturedCallback!([initial], capturedObserver!);
      controller.setObserverReadOnly(true);
      transport.sendResize.mockClear();

      // The new Controller moves tmux; its notification is the only size the
      // displaced client's xterm may apply.
      transport.onResize!(177, 49);
      expect(controller.terminal!.cols).toBe(177);
      expect(controller.terminal!.rows).toBe(49);

      // Browser chrome/capsule can change the observer's measured box even
      // though it no longer holds ControlLease. That is NOT a pane resize.
      const passive = {
        contentRect: { width: 1700, height: 1100 },
      } as unknown as ResizeObserverEntry;
      capturedCallback!([passive], capturedObserver!);
      expect(controller.terminal!.cols).toBe(177);
      expect(controller.terminal!.rows).toBe(49);
      expect(transport.sendResize).not.toHaveBeenCalled();
      // The Session's width is authoritative (#2487): the observer adopts the
      // remote columns, and the passive box change may only alter rows.
      expect(viewport).toHaveBeenLastCalledWith('agent1:sess', 177, 68);

      // A real takeover, unlike a passive ResizeObserver, must immediately
      // remeasure the stored box, refit this xterm and send the new rows.
      controller.adoptControl();
      expect(controller.terminal!.cols).toBe(177);
      expect(controller.terminal!.rows).toBe(68);
      expect(transport.sendResize).toHaveBeenCalledWith(177, 68);
    } finally {
      restore();
    }
  });

  it('pending resize from a displaced Controller never reaches the PTY (#2286 SC-03)', async () => {
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      controller.attach(host());
      await flush();
      const first = {
        contentRect: { width: 1024, height: 600 },
      } as unknown as ResizeObserverEntry;
      capturedCallback!([first], capturedObserver!);
      transport.sendResize.mockClear();

      const next = {
        contentRect: { width: 1100, height: 600 },
      } as unknown as ResizeObserverEntry;
      capturedCallback!([next], capturedObserver!); // schedules 200ms timer
      controller.setObserverReadOnly(true); // lease handed off before timer
      await new Promise((resolve) => { setTimeout(resolve, 250); });
      expect(transport.sendResize).not.toHaveBeenCalled();
    } finally {
      restore();
    }
  });

  it('sendResize notifies the transport without touching the xterm grid', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());
    const before = { cols: controller.terminal!.cols, rows: controller.terminal!.rows };

    controller.sendResize(120, 40);

    expect(transport.sendResize).toHaveBeenCalledWith(120, 40);
    expect(controller.terminal!.cols).toBe(before.cols);
    expect(controller.terminal!.rows).toBe(before.rows);
  });

  it('maps transport remote resize to the xterm grid', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    transport.onResize!(200, 50);

    expect(controller.terminal!.cols).toBe(200);
    expect(controller.terminal!.rows).toBe(50);
  });

  it('wires transport onError to the facade callback', () => {
    const transport = makeTransport();
    const controller = new TerminalController(makeSession(), () => transport);
    controller.attach(host());

    const onError = vi.fn();
    controller.onError = onError;

    const err = new Error('boom');
    transport.onError!(err);

    expect(onError).toHaveBeenCalledWith(err);
  });

  it('surfaces xterm title changes via onTitleChange', async () => {
    const controller = new TerminalController(makeSession(), () => makeTransport());
    controller.attach(host());

    const titles: string[] = [];
    controller.onTitleChange = (t) => { titles.push(t); };

    controller.terminal!.write('\x1b]0;My Title\x07');
    await flush();

    expect(titles).toContain('My Title');
  });

  it('resizes immediately on the first ResizeObserver fire', async () => {
      const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      const el = host();

      controller.attach(el);
      await flush(); // RAF fires → observe() captures the callback

      expect(capturedCallback).not.toBeNull();
      expect(observedElement).toBe(el);

      const entry = { contentRect: { width: 1024, height: 600 } } as unknown as ResizeObserverEntry;
      capturedCallback!([entry], capturedObserver!);

      // Fixed cols 96; 600/16=37 rows (8×16 fallback cell in jsdom).
      expect(transport.sendResize).toHaveBeenCalledWith(DEFAULT_TERMINAL_COLS, 37);
    } finally {
      restore();
    }
  });

  it('renders the Session\'s stated columns instead of the build value (#2487)', async () => {
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const el = host();
      const controller = new TerminalController(makeSession(), () => transport, {
        rendererType: 'canvas',
        terminalCols: 80, // An older Session overrides this build's 96-column default.
      });
      controller.attach(el);
      await flush();

      const entry = { contentRect: { width: 1024, height: 600 } } as unknown as ResizeObserverEntry;
      capturedCallback!([entry], capturedObserver!);

      expect(controller.terminal!.cols).toBe(80);
      expect(controller.terminal!.rows).toBe(37);
      expect(transport.sendResize).toHaveBeenCalledWith(80, 37);
      expect(
        el.style.getPropertyValue('--nession-local-terminal-content-width'),
      ).toBe('640px');
      controller.dispose();
    } finally {
      restore();
    }
  });

  it('holds the first PTY size back until the cell box is final, then sends it once (#1490)', async () => {
    // The defect: xterm measures one cell at open() and caches it, so a grid
    // computed before the webfont lands is the *fallback's*. That grid was
    // published and sent, and the font-load correction then sent a second
    // size — two real resizes of the shared tmux window per page reload, each
    // repainting an inline-drawing application into its scrollback. The local
    // grid keeps following the container in the first frame; only the half
    // that leaves the client waits.
    const restore = installCapturingResizeObserver();
    const hadFonts = Object.prototype.hasOwnProperty.call(document, 'fonts');
    const fontsStub = {
      status: 'loading' as FontFaceSet['status'],
      ready: Promise.resolve(),
      // XtermEmulator warms the terminal face at construction; the stub
      // only has to not throw there.
      load: () => Promise.resolve([]),
    };
    let resolveReady: () => void = () => {};
    fontsStub.ready = new Promise<void>((resolve) => { resolveReady = resolve; });
    Object.defineProperty(document, 'fonts', { configurable: true, value: fontsStub });
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      controller.attach(host());
      await flush(); // RAF fires → observe() captures the callback

      const entry = { contentRect: { width: 1024, height: 600 } } as unknown as ResizeObserverEntry;
      capturedCallback!([entry], capturedObserver!);

      // The local grid follows at once, from the cell box xterm has now
      // (8×16 fallback cells in jsdom): fixed cols 96, 600/16=37 rows.
      expect(controller.terminal!.cols).toBe(DEFAULT_TERMINAL_COLS);
      expect(controller.terminal!.rows).toBe(37);
      // Nothing left the client — this grid is a size the pane never had.
      expect(transport.sendResize).not.toHaveBeenCalled();

      // The webfont lands: `XtermEmulator`'s font-load correction reports
      // the grid through onCellSizeChange → remeasure.
      fontsStub.status = 'loaded';
      resolveReady();
      await flush();

      // Exactly one size left the client, and it is the one recomputed at
      // settle time. The numbers match the pre-font grid here only because
      // jsdom has no real font metrics; that the *recomputed* size wins over
      // the `grid` this fire captured is what the browser measurement shows
      // (one SIGWINCH per reload instead of two — #1490).
      expect(transport.sendResize).toHaveBeenCalledTimes(1);
      expect(transport.sendResize).toHaveBeenCalledWith(DEFAULT_TERMINAL_COLS, 37);
      controller.dispose();
    } finally {
      if (!hadFonts) { delete (document as { fonts?: unknown }).fonts; }
      restore();
    }
  });

  it('sends a later container resize even when a lazy font load reports loading (#2132)', async () => {
    // The #1490 gate defers the PTY half while the *cell box* is provisional,
    // because the font-load correction will report the final size instead.
    // After that correction has run, the cell box is final — but
    // `document.fonts.status` can flip back to `loading` for a face the
    // renderer asked for lazily. Treating that later status as provisional
    // swallowed a real viewport resize with no correction left to report it:
    // the grid moved to 164x46 while the browser sent nothing (measured in the
    // TUI fixture), or sent the attach size instead.
    const restore = installCapturingResizeObserver();
    const hadFonts = Object.prototype.hasOwnProperty.call(document, 'fonts');
    const fontsStub = {
      status: 'loading' as FontFaceSet['status'],
      ready: Promise.resolve() as unknown as Promise<FontFaceSet>,
      load: () => Promise.resolve([]),
    };
    let resolveReady: () => void = () => {};
    fontsStub.ready = new Promise<FontFaceSet>((resolve) => {
      resolveReady = () => resolve(fontsStub as unknown as FontFaceSet);
    });
    Object.defineProperty(document, 'fonts', { configurable: true, value: fontsStub });
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      controller.attach(host());
      await flush(); // RAF fires → observe() captures the callback

      const first = { contentRect: { width: 1024, height: 600 } } as unknown as ResizeObserverEntry;
      capturedCallback!([first], capturedObserver!);
      expect(transport.sendResize).not.toHaveBeenCalled();

      // The correction lands; it reports the final cell box once.
      fontsStub.status = 'loaded';
      resolveReady();
      await flush();
      expect(transport.sendResize).toHaveBeenCalledTimes(1);
      expect(transport.sendResize).toHaveBeenLastCalledWith(DEFAULT_TERMINAL_COLS, 37);

      // A later real container resize, while an unrelated face is loading.
      // Height is what changes rows under fixed columns; width only re-fits
      // the font, so a width-only change is deliberately not a PTY resize.
      fontsStub.status = 'loading';
      vi.useFakeTimers();
      const grown = { contentRect: { width: 1200, height: 640 } } as unknown as ResizeObserverEntry;
      capturedCallback!([grown], capturedObserver!);
      expect(controller.terminal!.cols).toBe(DEFAULT_TERMINAL_COLS);
      expect(controller.terminal!.rows).toBe(40);
      vi.advanceTimersByTime(200);

      // The PTY hears it: the cell box this grid was computed from is final.
      expect(transport.sendResize).toHaveBeenCalledTimes(2);
      expect(transport.sendResize).toHaveBeenLastCalledWith(DEFAULT_TERMINAL_COLS, 40);
      vi.useRealTimers();
      controller.dispose();
    } finally {
      vi.useRealTimers();
      if (!hadFonts) { delete (document as { fonts?: unknown }).fonts; }
      restore();
    }
  });

  it('sizes the grid and the session to the well minus the capsule band, in both modes (#1503)', async () => {
    // The well applies the capsule's clearance as `padding-bottom` on the
    // element this controller observes, and `contentRect` excludes padding — so
    // the scroll mode used to *be* the grid size, and every entry into history
    // moved the shared tmux window (measured: 32 ↔ 35 rows, 60 px ÷ 20 px
    // cells) and made an inline TUI repaint into the history being read.
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      const el = host();
      controller.attach(el);
      await flush(); // RAF fires → observe() captures the callback

      // Following: the capsule's band (60 px — 3 rows at these 16 px cells) is
      // reserved as padding, so the content box is 60 px shorter. The band's
      // own size is the variable the padding derives from, which is what lets
      // the two modes agree.
      el.style.setProperty('--nession-local-terminal-capsule-occlusion', '60px');
      el.style.paddingBottom = '60px';
      const withBand = { contentRect: { width: 1024, height: 540 } } as unknown as ResizeObserverEntry;
      capturedCallback!([withBand], capturedObserver!);

      // The grid — and the session — take the well *minus* the band: 600/16
      // rows. Sizing to the well instead would draw rows the padding clips.
      expect(controller.terminal!.rows).toBe(33);
      expect(transport.sendResize).toHaveBeenLastCalledWith(DEFAULT_TERMINAL_COLS, 33);

      vi.useFakeTimers();
      // History: the band is released, the content box grows by the same 60 px.
      el.style.paddingBottom = '0px';
      const released = { contentRect: { width: 1024, height: 600 } } as unknown as ResizeObserverEntry;
      capturedCallback!([released], capturedObserver!);
      // The grid does not grow into the freed band — the band comes off in both
      // modes, so the size the user types at is the size they keep.
      expect(controller.terminal!.rows).toBe(33);
      vi.advanceTimersByTime(200);

      // The invariant: the reported size never moved. Every size this client
      // *asks* to send is the same one — the local grid changing is drawing, and
      // the session was never told about it.
      const sent = (transport.sendResize.mock.calls as Array<[number, number]>)
        .map(([cols, rows]) => `${cols}x${rows}`);
      expect([...new Set(sent)]).toEqual([`${DEFAULT_TERMINAL_COLS}x33`]);
      // What this mock cannot show is how many of those reach the wire: the
      // transport is the layer that knows what the session already has, and it
      // drops the repeats — see 'does not send a resize that repeats the size
      // already on the wire (#1503)' and 'treats the size an attach stated as
      // already known' in the ConnectionManager suite, which assert the count.
      vi.useRealTimers();
    } finally {
      vi.useRealTimers();
      restore();
    }
  });

  it('installs local capsule scrolling only for the local-buffer policy', async () => {
    const restore = installCapturingResizeObserver();
    const bindSpy = vi.spyOn(CapsuleOcclusionScroll.prototype, 'bind');
    try {
      const shell = host();
      shell.setAttribute('data-terminal-capsule-host', '');
      const legacyViewport = document.createElement('div');
      shell.appendChild(legacyViewport);
      const legacy = new TerminalController(makeSession(), () => makeTransport());
      legacy.attach(legacyViewport);
      await flush();
      expect(bindSpy).not.toHaveBeenCalled();
      legacy.dispose();

      bindSpy.mockClear();
      const localShell = host();
      localShell.setAttribute('data-terminal-capsule-host', '');
      const localViewport = document.createElement('div');
      localShell.appendChild(localViewport);
      const local = new TerminalController(
        makeSession(),
        () => makeTransport(),
        { rendererType: 'canvas', scrollbackMode: 'local-buffer' },
      );
      const wheelHandlerSpy = vi.spyOn(local.terminal!, 'attachCustomWheelEventHandler');
      local.attach(localViewport);
      await flush();
      expect(bindSpy).toHaveBeenCalledTimes(1);
      expect(wheelHandlerSpy).toHaveBeenCalled();
      local.dispose();
    } finally {
      bindSpy.mockRestore();
      restore();
    }
  });

  it('keeps the xterm browser-buffer position while output arrives in history', async () => {
    const restore = installCapturingResizeObserver();
    try {
      const shell = host();
      shell.setAttribute('data-terminal-capsule-host', '');
      shell.setAttribute('data-terminal-scrollback-mode', 'local-buffer');
      const viewport = document.createElement('div');
      shell.appendChild(viewport);
      const controller = new TerminalController(
        makeSession(),
        () => makeTransport(),
        { rendererType: 'canvas', scrollbackMode: 'local-buffer' },
      );
      controller.attach(viewport);
      await flush();

      controller.write(Array.from({ length: 80 }, (_, i) => `line-${i}`).join('\r\n'));
      await flush();

      const terminal = controller.terminal!;
      const bottom = terminal.buffer.active.viewportY;
      const event = new WheelEvent('wheel', { deltaY: -80, cancelable: true });
      terminal.element!.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
      expect(terminal.buffer.active.viewportY).toBeLessThan(bottom);

      const scrollToBottom = vi.spyOn(terminal, 'scrollToBottom');
      controller.write('\r\nnew-output');
      await flush();

      expect(scrollToBottom).not.toHaveBeenCalled();
      expect(terminal.buffer.active.viewportY).toBeLessThan(terminal.buffer.active.length - terminal.rows);
      controller.dispose();
    } finally {
      restore();
    }
  });

  it('debounces subsequent ResizeObserver fires at 200ms', async () => {
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      controller.attach(host());

      await flush(); // RAF fires → observe() captures the callback

      const entryA = { contentRect: { width: 1024, height: 600 } } as unknown as ResizeObserverEntry;
      capturedCallback!([entryA], capturedObserver!);
      expect(transport.sendResize).toHaveBeenCalledTimes(1);

      vi.useFakeTimers();
      const entryB = { contentRect: { width: 800, height: 400 } } as unknown as ResizeObserverEntry;
      capturedCallback!([entryB], capturedObserver!);
      capturedCallback!([entryB], capturedObserver!);
      expect(transport.sendResize).toHaveBeenCalledTimes(1);

      vi.advanceTimersByTime(200);
      expect(transport.sendResize).toHaveBeenCalledTimes(2);
      expect(transport.sendResize).toHaveBeenLastCalledWith(DEFAULT_TERMINAL_COLS, 25);

      vi.useRealTimers();
    } finally {
      vi.useRealTimers();
      restore();
    }
  });

  it('applies the local xterm grid synchronously on a debounced resize', async () => {
    // Regression: the debounce used to hold BOTH halves of the resize, so for
    // 200ms xterm kept painting at the previous container's pixel size. On
    // mobile the input panel opens with no animation, so that gap showed up as
    // a flash of bare container background (grow) or clipped overflow (shrink).
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      controller.attach(host());

      await flush(); // RAF fires → observe() captures the callback

      // First fire is immediate on both halves (8×16 fallback cells in jsdom).
      const entryA = { contentRect: { width: 1024, height: 600 } } as unknown as ResizeObserverEntry;
      capturedCallback!([entryA], capturedObserver!);
      expect(controller.terminal!.cols).toBe(DEFAULT_TERMINAL_COLS);
      expect(controller.terminal!.rows).toBe(37);

      vi.useFakeTimers();
      // Container shrinks (input panel opened). xterm must follow in the same
      // tick — no timer advance — or the two disagree on screen.
      const entryB = { contentRect: { width: 800, height: 400 } } as unknown as ResizeObserverEntry;
      capturedCallback!([entryB], capturedObserver!);
      expect(controller.terminal!.cols).toBe(DEFAULT_TERMINAL_COLS);
      expect(controller.terminal!.rows).toBe(25);
      // ...while tmux is still waiting on the debounce.
      expect(transport.sendResize).toHaveBeenCalledTimes(1);

      vi.advanceTimersByTime(200);
      expect(transport.sendResize).toHaveBeenLastCalledWith(DEFAULT_TERMINAL_COLS, 25);
      vi.useRealTimers();
    } finally {
      vi.useRealTimers();
      restore();
    }
  });

  it('remeasure recomputes cols/rows from the live cell size after a font-size zoom', async () => {
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      controller.attach(host());

      await flush(); // RAF fires → observe() captures the callback with 8×16 cells

      // Pre-change: container 1024×600 with 8×16 cells → fixed 96 cols, 37 rows.
      const entry = { contentRect: { width: 1024, height: 600 } } as unknown as ResizeObserverEntry;
      capturedCallback!([entry], capturedObserver!);
      expect(transport.sendResize).toHaveBeenLastCalledWith(DEFAULT_TERMINAL_COLS, 37);

      // Simulate a font-size zoom: the render service now reports larger cells.
      const cell = (controller.terminal! as unknown as {
        _core: { _renderService: { dimensions: { css: { cell: { width: number; height: number } } } } };
      })._core._renderService.dimensions.css.cell;
      cell.width = 10;
      cell.height = 20;

      // Trigger the post-zoom remeasure — the same path onCellSizeChange wires.
      const rc = (controller as unknown as { geometry: { remeasure(): void } }).geometry;
      rc.remeasure();

      // fixed cols 96, 600/20=30 rows — smaller than the pre-zoom 37 rows,
      // proving remeasure read the live cell size, not the stale 8×16 stash.
      //
      // Asserted as two facts rather than one spied call: the local grid
      // follows the cell box and the *reported* size follows it minus the
      // container's own inset (`reportedGrid`). They coincide here only
      // because jsdom computes no padding.
      expect(controller.terminal!.cols).toBe(DEFAULT_TERMINAL_COLS);
      expect(controller.terminal!.rows).toBe(30);
      expect(transport.sendResize).toHaveBeenLastCalledWith(DEFAULT_TERMINAL_COLS, 30);
    } finally {
      restore();
    }
  });

  it('fontSize zoom triggers a resize recompute through onCellSizeChange', async () => {
    const restore = installCapturingResizeObserver();
    try {
      const transport = makeTransport();
      const controller = new TerminalController(makeSession(), () => transport);
      const el = host();

      controller.attach(el);
      await flush(); // RAF fires → observe() captures the ResizeObserver callback

      // Fire the observer once so ResizeController.lastContainer is live.
      const entry = { contentRect: { width: 1024, height: 600 } } as unknown as ResizeObserverEntry;
      capturedCallback!([entry], capturedObserver!);
      expect(transport.sendResize).toHaveBeenLastCalledWith(DEFAULT_TERMINAL_COLS, 37);

      // Clear so the assertions below only see the zoom-triggered resize.
      transport.sendResize.mockClear();

      // zoomIn() → FontSizeManager.setSize → term.refresh + onCellSizeChange
      // → resizeController.remeasure() → local grid + reported size.
      controller.fontSizeManager!.zoomIn();

      // The full wiring, read from what the transport received rather than
      // from an internal call: the recomputed size reaches the transport, and
      // the local grid agrees with it (no capsule inset in jsdom).
      expect(transport.sendResize).toHaveBeenCalledTimes(1);
      const [cols, rows] = transport.sendResize.mock.calls[0] as [number, number];
      expect(cols).toBeGreaterThan(0);
      expect(rows).toBeGreaterThan(0);
      expect(controller.terminal!.cols).toBe(cols);
      expect(controller.terminal!.rows).toBe(rows);
    } finally {
      restore();
    }
  });
});
