import { describe, it, expect, vi } from 'vitest';
import {
  CapsuleOcclusionScroll,
  advanceTouchScrollGesture,
  beginTouchScrollGesture,
  clearanceOffsetFor,
  isFollowingMarginBottom,
  marginLinesFromOcclusion,
  targetViewportY,
  type AnimationFrameScheduler,
  type CapsuleScrollTerminalPort,
} from '@/platform/terminal-runtime/capsule/occlusionScroll';
import type { TerminalMouseTrackingMode } from '@/platform/terminal-runtime/emulator';

/** The only part of `.xterm-screen` the offset writer touches. */
function makeScreen(): HTMLElement {
  return { style: { transform: '' } } as unknown as HTMLElement;
}

/** The emulator port the occlusion needs (#2581), over a live buffer. */
function makePort(options: {
  type?: 'normal' | 'alternate';
  viewportY?: number;
  length?: number;
  mouseTrackingMode?: TerminalMouseTrackingMode;
  screen?: HTMLElement;
} = {}): { port: CapsuleScrollTerminalPort; buffer: { viewportY: number } } {
  const buffer = {
    type: options.type ?? 'normal',
    viewportY: options.viewportY ?? 16,
    length: options.length ?? 40,
  };
  const port: CapsuleScrollTerminalPort = {
    element: options.screen
      ? ({
          querySelector: (selector: string) => (selector === '.xterm-screen' ? options.screen : null),
        } as unknown as HTMLElement)
      : null,
    rows: 24,
    readBuffer: () => ({ ...buffer, cursorX: 0, cursorY: 0 }),
    readModes: () => ({
      applicationCursorKeysMode: false,
      bracketedPasteMode: false,
      mouseTrackingMode: options.mouseTrackingMode ?? 'none',
      alternateBuffer: buffer.type === 'alternate',
    }),
    onScroll: () => ({ dispose: () => {} }),
    onBufferChange: () => ({ dispose: () => {} }),
    onResize: () => ({ dispose: () => {} }),
    attachCustomWheelHandler: vi.fn(),
    scrollToBottom: vi.fn(),
    scrollLines: vi.fn((lines: number) => {
      buffer.viewportY = Math.max(0, buffer.viewportY + lines);
    }),
    scrollPages: vi.fn((pages: number) => {
      buffer.viewportY = Math.max(0, buffer.viewportY + pages * 24);
    }),
  };
  return { port, buffer };
}

function makeHost(
  values: { occlusion?: string; panelClearance?: string } = {},
): { host: HTMLElement } {
  const styleValues = new Map<string, string>([
    ['--nession-local-terminal-capsule-occlusion', values.occlusion ?? '48px'],
    ['--nession-local-terminal-capsule-panel-clearance', values.panelClearance ?? '0px'],
  ]);
  const host = {
    style: {
      getPropertyValue: (name: string) => styleValues.get(name) ?? '',
      setProperty: (name: string, value: string) => styleValues.set(name, value),
      removeProperty: (name: string) => { styleValues.delete(name); },
    },
    dataset: {} as DOMStringMap,
  } as unknown as HTMLElement;
  return { host };
}

/**
 * A deterministic `requestAnimationFrame` (#2879 SC-01).
 *
 * Callbacks are recorded, not executed: a test decides which frame runs and
 * can deliver a callback after `cancel` as a browser may already have queued.
 */
function makeFrameScheduler(): {
  scheduler: AnimationFrameScheduler;
  callbacks: FrameRequestCallback[];
  cancelled: number[];
  requestIds: number[];
  runNextFrame(): void;
} {
  let nextId = 1;
  const callbacks: FrameRequestCallback[] = [];
  const cancelled: number[] = [];
  const requestIds: number[] = [];
  const queued = new Map<number, FrameRequestCallback>();
  return {
    scheduler: {
      schedule: (callback) => {
        const id = nextId++;
        requestIds.push(id);
        queued.set(id, callback);
        callbacks.push(callback);
        return id;
      },
      cancel: (id) => {
        cancelled.push(id);
        queued.delete(id);
      },
    },
    callbacks,
    cancelled,
    requestIds,
    runNextFrame() {
      const entry = [...queued.entries()][0];
      if (!entry) { throw new Error('no queued animation frame'); }
      queued.delete(entry[0]);
      entry[1](0);
    },
  };
}


describe('occlusionScroll helpers', () => {
  it('converts occlusion px to whole-line margin', () => {
    expect(marginLinesFromOcclusion(0, 16)).toBe(0);
    expect(marginLinesFromOcclusion(48, 16)).toBe(3);
    expect(marginLinesFromOcclusion(49, 16)).toBe(4);
  });

  it('computes target viewport Y with margin', () => {
    expect(targetViewportY(40, 24, 0)).toBe(16);
    expect(targetViewportY(40, 24, 3)).toBe(13);
    expect(targetViewportY(10, 24, 3)).toBe(0);
  });

  it('detects follow-bottom vs history scroll', () => {
    const rows = 24;
    const length = 40;
    const margin = 3;
    const target = targetViewportY(length, rows, margin);

    expect(isFollowingMarginBottom(target, length, rows, margin)).toBe(true);
    expect(isFollowingMarginBottom(target - 1, length, rows, margin)).toBe(false);
    expect(isFollowingMarginBottom(16, 40, 24, 0)).toBe(true);
    expect(isFollowingMarginBottom(15, 40, 24, 0)).toBe(false);
  });

  it('returns to the real xterm bottom when layout already reserves capsule space', () => {
    const { port } = makePort();
    const { host } = makeHost();

    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);
    occlusion.scrollToMarginBottom();

    expect(port.scrollToBottom).toHaveBeenCalledTimes(1);
    expect(port.scrollLines).not.toHaveBeenCalled();
  });

  it('switches the local terminal between following and history layout modes', () => {
    const { port } = makePort();
    const { host } = makeHost();

    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);

    expect(occlusion.mode()).toBe('following');
    occlusion.enterHistory();
    expect(occlusion.mode()).toBe('history');
    expect(host.style.getPropertyValue('--nession-local-terminal-content-bottom-inset')).toBe('0px');
    expect(host.dataset.terminalScrollMode).toBe('history');

    occlusion.scrollToMarginBottom();
    expect(occlusion.mode()).toBe('following');
    expect(host.style.getPropertyValue('--nession-local-terminal-content-bottom-inset'))
      .toBe('var(--nession-local-terminal-capsule-occlusion, 0px)');
    expect(host.dataset.terminalScrollMode).toBe('following');
  });

  it('handles vertical wheel input with xterm local scrollback', () => {
    const { port } = makePort({ viewportY: 16, length: 40 });
    const { host } = makeHost();
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);
    const event = {
      deltaY: -32,
      deltaMode: 0,
      preventDefault: vi.fn(),
      stopPropagation: vi.fn(),
    } as unknown as WheelEvent;

    occlusion.handleWheel(event);

    expect(port.scrollLines).toHaveBeenCalledWith(-2);
    expect(event.preventDefault).toHaveBeenCalledTimes(1);
    expect(event.stopPropagation).toHaveBeenCalledTimes(1);
    expect(occlusion.mode()).toBe('history');
  });

  it('does not swallow wheel input when the active buffer has no local scrollback', () => {
    const { port } = makePort({ type: 'alternate', viewportY: 0, length: 24 });
    const { host } = makeHost();
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);
    const event = {
      deltaY: -32,
      deltaMode: 0,
      preventDefault: vi.fn(),
      stopPropagation: vi.fn(),
    } as unknown as WheelEvent;

    expect(occlusion.handleWheel(event)).toBe(true);
    expect(port.scrollLines).not.toHaveBeenCalled();
    expect(event.preventDefault).not.toHaveBeenCalled();
    expect(event.stopPropagation).not.toHaveBeenCalled();
  });

  it('leaves the wheel to an application that enabled mouse tracking (#1096)', () => {
    // htop, `less`, vim with `set mouse=a` and Claude Code read the wheel
    // themselves. Taking it for local history silently breaks them — and the
    // buffer type cannot say whether they asked for mouse input, which is why
    // this came from the terminal mode rather than from the proxy.
    const { port } = makePort({ viewportY: 16, length: 40, mouseTrackingMode: 'vt200' });
    const { host } = makeHost();
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);
    const event = {
      deltaY: -32,
      deltaMode: 0,
      preventDefault: vi.fn(),
      stopPropagation: vi.fn(),
    } as unknown as WheelEvent;

    // `true` is "not handled" — the event continues to xterm, which reports it
    // to the application.
    expect(occlusion.handleWheel(event)).toBe(true);
    expect(port.scrollLines).not.toHaveBeenCalled();
    expect(event.preventDefault).not.toHaveBeenCalled();
    expect(event.stopPropagation).not.toHaveBeenCalled();
  });

  it('still takes the wheel when a normal-buffer app has not asked for the mouse (#1096)', () => {
    // The same buffer shape as the test above, only the mouse mode differs —
    // which is the whole point: buffer type alone would treat these two
    // identically.
    const { port } = makePort({ viewportY: 16, length: 40, mouseTrackingMode: 'none' });
    const { host } = makeHost();
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);
    const event = {
      deltaY: -32,
      deltaMode: 0,
      preventDefault: vi.fn(),
      stopPropagation: vi.fn(),
    } as unknown as WheelEvent;

    expect(occlusion.handleWheel(event)).toBe(false);
    expect(port.scrollLines).toHaveBeenCalled();
  });

  it('routes page scrolling through the same local history state machine', () => {
    const { port } = makePort({ viewportY: 16, length: 40 });
    const { host } = makeHost();
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);

    occlusion.scrollPages(-1);

    expect(port.scrollPages).toHaveBeenCalledWith(-1);
    expect(occlusion.mode()).toBe('history');
  });

  it('does not snapshot history as a live-following output stream', () => {
    const { port } = makePort({ viewportY: 16, length: 40 });
    const { host } = makeHost();
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);
    occlusion.enterHistory();

    expect(occlusion.snapshotFollowing()).toBe(false);
  });
});

describe('follow-bottom scheduling (#2879 SC-01)', () => {
  function makeOcclusion() {
    const frames = makeFrameScheduler();
    const { port } = makePort({ viewportY: 16, length: 40 });
    const { host } = makeHost();
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16, frames.scheduler);
    return { frames, port, host, occlusion };
  }

  it('coalesces high-frequency output into at most one pending logical job', () => {
    const { frames, port, occlusion } = makeOcclusion();

    for (let index = 0; index < 1_000; index += 1) {
      occlusion.afterOutputWhileFollowing();
    }
    // One outer frame for the whole burst — not one pair per write callback.
    expect(frames.requestIds).toHaveLength(1);

    frames.runNextFrame();
    // The job is still pending (inner frame), so further output joins it.
    expect(frames.requestIds).toHaveLength(2);
    for (let index = 0; index < 1_000; index += 1) {
      occlusion.afterOutputWhileFollowing();
    }
    expect(frames.requestIds).toHaveLength(2);

    frames.runNextFrame();
    expect(port.scrollToBottom).toHaveBeenCalledTimes(1);

    // The coalescing window closes after the job completes: the next output
    // schedules a fresh reconciliation instead of being swallowed.
    occlusion.afterOutputWhileFollowing();
    expect(frames.requestIds).toHaveLength(3);
    frames.runNextFrame();
    frames.runNextFrame();
    expect(port.scrollToBottom).toHaveBeenCalledTimes(2);
  });

  it('cancels queued frames on disposal and ignores a callback that still runs', () => {
    const { frames, host, occlusion } = makeOcclusion();
    occlusion.afterOutputWhileFollowing();
    const lateOuter = frames.callbacks[0]!;
    expect(frames.requestIds).toEqual([1]);

    occlusion.dispose();

    expect(frames.cancelled).toEqual([1]);
    lateOuter(0);
    // The stale callback neither schedules another frame nor mutates the host.
    expect(frames.requestIds).toEqual([1]);
    expect(host.dataset.terminalScrollMode).toBeUndefined();
  });

  it('cancels the inner frame and ignores it when disposal lands between frames', () => {
    const { frames, port, host, occlusion } = makeOcclusion();
    occlusion.afterOutputWhileFollowing();
    frames.runNextFrame(); // outer frame runs and queues the inner one
    const lateInner = frames.callbacks[1]!;
    const innerId = frames.requestIds[1]!;

    const scroll = vi.spyOn(occlusion, 'scrollToMarginBottom');
    occlusion.dispose();

    expect(frames.cancelled).toContain(innerId);
    lateInner(0);
    expect(scroll).not.toHaveBeenCalled();
    expect(port.scrollToBottom).not.toHaveBeenCalled();
    expect(host.dataset.terminalScrollMode).toBeUndefined();
  });

  it('does not follow when the user entered history before the frame fired', () => {
    const { frames, port, occlusion } = makeOcclusion();
    occlusion.afterOutputWhileFollowing();
    const lateOuter = frames.callbacks[0]!;
    occlusion.enterHistory();

    // Entering history cancels the queued follow job immediately (#4680 SC-03)
    // and any stale callback that still fires is a no-op.
    expect(frames.cancelled).toEqual([1]);
    lateOuter(0);

    expect(port.scrollToBottom).not.toHaveBeenCalled();
  });
});

describe('upper panel scroll clearance (#2710 SC-08/SC-09)', () => {
  it('clamps the panel clearance to keep at least one row visible', () => {
    expect(clearanceOffsetFor(0, 24, 16)).toBe(0);
    expect(clearanceOffsetFor(48, 24, 16)).toBe(48);
    // 24 rows × 16px = 384px; the last row must stay on screen.
    expect(clearanceOffsetFor(1000, 24, 16)).toBe(368);
    expect(clearanceOffsetFor(48, 0, 16)).toBe(0);
  });

  it('reveals clipped top rows before entering xterm scrollback, and reverses to live bottom', () => {
    const screen = makeScreen();
    const { port, buffer } = makePort({ screen });
    const { host } = makeHost({ panelClearance: '48px' });
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);

    occlusion.scrollToMarginBottom();
    expect(occlusion.clearanceOffset()).toBe(48);
    expect(screen.style.transform).toBe('translateY(-48px)');

    // Downward finger drag: recover the top 3 rows before moving ydisp.
    occlusion.scrollLines(-1);
    expect(port.scrollLines).not.toHaveBeenCalled();
    expect(occlusion.mode()).toBe('history');
    expect(screen.style.transform).toBe('translateY(-32px)');
    occlusion.scrollLines(-2);
    expect(port.scrollLines).not.toHaveBeenCalled();
    expect(occlusion.clearanceOffset()).toBe(0);
    expect(screen.style.transform).toBe('');

    // Only after the top of the screen is visible do further gestures browse.
    occlusion.scrollLines(-1);
    expect(port.scrollLines).toHaveBeenCalledWith(-1);
    expect(buffer.viewportY).toBe(15);

    // Returning to live first restores xterm ydisp, then spends the panel pan.
    occlusion.scrollLines(1);
    expect(buffer.viewportY).toBe(16);
    expect(occlusion.clearanceOffset()).toBe(0);
    occlusion.scrollLines(3);
    expect(occlusion.clearanceOffset()).toBe(48);
    expect(screen.style.transform).toBe('translateY(-48px)');
    expect(occlusion.mode()).toBe('following');
  });

  it('has a reversible scroll range even with no xterm history at all', () => {
    const screen = makeScreen();
    const { port } = makePort({ screen, viewportY: 0, length: 24 });
    const { host } = makeHost({ panelClearance: '48px' });
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);

    occlusion.scrollToMarginBottom();
    expect(occlusion.clearanceOffset()).toBe(48);
    occlusion.scrollLines(-3);
    expect(occlusion.clearanceOffset()).toBe(0);
    expect(screen.style.transform).toBe('');
    expect(port.scrollLines).not.toHaveBeenCalled();
    occlusion.scrollLines(3);
    expect(occlusion.clearanceOffset()).toBe(48);
    expect(occlusion.mode()).toBe('following');
  });

  it('routes wheel in both directions through panel scrollroom with no buffer history', () => {
    const screen = makeScreen();
    const { port } = makePort({ screen, viewportY: 0, length: 24 });
    const { host } = makeHost({ panelClearance: '48px' });
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);

    // A shell with no scrollback must still be able to bring the live bottom
    // above the panel and recover the original first row with the wheel.
    const wheel = (deltaY: number) => ({
      deltaY,
      deltaMode: 0,
      preventDefault: vi.fn(),
      stopPropagation: vi.fn(),
    }) as unknown as WheelEvent;
    expect(occlusion.handleWheel(wheel(48))).toBe(false);
    expect(screen.style.transform).toBe('translateY(-48px)');
    expect(occlusion.handleWheel(wheel(-48))).toBe(false);
    expect(screen.style.transform).toBe('');
    expect(port.scrollLines).not.toHaveBeenCalled();
  });

  it('does not shift a history reader merely because a panel opens', () => {
    const screen = makeScreen();
    const { port } = makePort({ screen });
    const { host } = makeHost({ panelClearance: '48px' });
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);

    occlusion.enterHistory();
    expect(occlusion.mode()).toBe('history');
    expect(occlusion.clearanceOffset()).toBe(0);
    expect(screen.style.transform).toBe('');
  });

  it('never shifts an alternate-screen or mouse-reporting application', () => {
    for (const options of [
      { type: 'alternate' as const },
      { mouseTrackingMode: 'vt200' as const },
    ]) {
      const screen = makeScreen();
      const { port } = makePort({ ...options, screen });
      const { host } = makeHost({ panelClearance: '48px' });
      const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);

      occlusion.scrollToMarginBottom();

      // The application owns its screen; the panel overlays it, and no row,
      // mouse coordinate or buffer position moves.
      expect(occlusion.clearanceOffset()).toBe(0);
      expect(screen.style.transform).toBe('');
    }
  });

  it('clamps a panel taller than the terminal instead of hiding the grid', () => {
    const screen = makeScreen();
    const { port } = makePort({ screen });
    const { host } = makeHost({ panelClearance: '1000px' });
    const occlusion = new CapsuleOcclusionScroll(port, host, () => 16);

    occlusion.scrollToMarginBottom();

    // 24 rows x 16px; the last row stays visible.
    expect(occlusion.clearanceOffset()).toBe(368);
    expect(screen.style.transform).toBe('translateY(-368px)');
  });
});

describe('touch scroll gesture (#2659)', () => {
  it('does not claim a move inside the axis slop', () => {
    const gesture = beginTouchScrollGesture(100, 100);
    expect(advanceTouchScrollGesture(gesture, { clientX: 104, clientY: 105 }, 16))
      .toEqual({ claimed: false, axis: 'undecided', lines: 0 });
  });

  it('locks a horizontal drag so the pager and selection keep it', () => {
    const gesture = beginTouchScrollGesture(100, 100);
    expect(advanceTouchScrollGesture(gesture, { clientX: 120, clientY: 102 }, 16).axis)
      .toBe('horizontal');
    // Even a later vertical move cannot steal the locked gesture.
    expect(advanceTouchScrollGesture(gesture, { clientX: 120, clientY: 140 }, 16))
      .toEqual({ claimed: false, axis: 'horizontal', lines: 0 });
  });

  it('accumulates sub-cell travel instead of one line per high-frequency move', () => {
    const gesture = beginTouchScrollGesture(0, 0);
    const steps = [8, 16, 24, 32].map((y) =>
      advanceTouchScrollGesture(gesture, { clientX: 0, clientY: y }, 16));
    // 8px = claimed but below one cell; 16px = exactly one line; 24 carries
    // 8px; 32 yields the second line.
    expect(steps.map((step) => step.lines)).toEqual([0, -1, 0, -1]);
    expect(steps.every((step) => step.claimed)).toBe(true);
  });

  it('converts a downward drag to history lines and carries the remainder', () => {
    const gesture = beginTouchScrollGesture(0, 200);
    // Finger moves down 20px: one whole 16px line, 4px carried forward.
    expect(advanceTouchScrollGesture(gesture, { clientX: 0, clientY: 220 }, 16).lines).toBe(-1);
    // The carried 4px plus 12 more reaches the next line.
    expect(advanceTouchScrollGesture(gesture, { clientX: 0, clientY: 232 }, 16).lines).toBe(-1);
    expect(gesture.accumY).toBe(0);
  });

  it('treats an upward drag as forward scrolling', () => {
    const gesture = beginTouchScrollGesture(0, 200);
    expect(advanceTouchScrollGesture(gesture, { clientX: 0, clientY: 170 }, 16).lines).toBe(1);
  });
});
