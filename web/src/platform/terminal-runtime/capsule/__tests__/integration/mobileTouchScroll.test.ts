// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  CapsuleOcclusionScroll,
  TERMINAL_CAPSULE_PANEL_CLEARANCE_EVENT,
  type AnimationFrameScheduler,
  type CapsuleScrollTerminalPort,
} from '@/platform/terminal-runtime/capsule/occlusionScroll';
import type { TerminalMouseTrackingMode } from '@/platform/terminal-runtime/emulator';
import { claimTouchOwnership, isTouchOwned, releaseAllTouchOwnership } from '@/shared/lib/touchOwnership';

/**
 * #2659 + #4680 — mobile Terminal touch scroll, continuous pixel presentation,
 * momentum, follow arbitration, ownership and lifecycle invariants.
 */

class FakeResizeObserver {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}

interface DeterministicFrames {
  scheduler: AnimationFrameScheduler;
  pendingCount(): number;
  stepFrame(dtMs?: number): boolean;
  drainFrames(maxFrames?: number, dtMs?: number): number;
  now(): number;
  advanceClock(dtMs: number): void;
}

function makeDeterministicFrames(startMs = 1000): DeterministicFrames {
  let nextId = 1;
  let currentMs = startMs;
  const queued = new Map<number, FrameRequestCallback>();
  return {
    scheduler: {
      schedule: (callback) => {
        const id = nextId++;
        queued.set(id, callback);
        return id;
      },
      cancel: (id) => {
        queued.delete(id);
      },
    },
    pendingCount: () => queued.size,
    stepFrame(dtMs = 16.6667): boolean {
      const entry = [...queued.entries()][0];
      if (!entry) {
        return false;
      }
      queued.delete(entry[0]);
      currentMs += dtMs;
      entry[1](currentMs);
      return true;
    },
    drainFrames(maxFrames = 200, dtMs = 16.6667): number {
      let ran = 0;
      while (ran < maxFrames && queued.size > 0) {
        this.stepFrame(dtMs);
        ran += 1;
      }
      return ran;
    },
    now: () => currentMs,
    advanceClock(dtMs: number) {
      currentMs += dtMs;
    },
  };
}

interface HarnessOptions {
  type?: 'normal' | 'alternate';
  mouseTrackingMode?: TerminalMouseTrackingMode;
  panelClearance?: string;
  viewportY?: number;
  length?: number;
  rows?: number;
  cellHeight?: number;
  reducedMotion?: boolean;
}

function makeHarness(options: HarnessOptions = {}) {
  const element = document.createElement('div');
  const screen = document.createElement('div');
  screen.className = 'xterm-screen';
  element.appendChild(screen);
  const host = document.createElement('div');
  if (options.panelClearance) {
    host.style.setProperty('--nession-local-terminal-capsule-panel-clearance', options.panelClearance);
  }
  host.appendChild(element);
  document.body.append(host);

  const rows = options.rows ?? 24;
  const cellHeight = options.cellHeight ?? 16;
  const length = options.length ?? 200;
  const buffer = {
    type: options.type ?? 'normal',
    viewportY: options.viewportY ?? Math.max(0, length - rows),
    length,
    cursorX: 0,
    cursorY: 0,
  };
  let mouseTrackingMode: TerminalMouseTrackingMode = options.mouseTrackingMode ?? 'none';

  const scrollListeners = new Set<() => void>();
  const bufferListeners = new Set<() => void>();
  const modeListeners = new Set<() => void>();
  const resizeListeners = new Set<() => void>();

  const frames = makeDeterministicFrames(1000);

  const port: CapsuleScrollTerminalPort = {
    element,
    rows,
    readBuffer: () => ({ ...buffer }),
    readModes: () => ({
      applicationCursorKeysMode: false,
      bracketedPasteMode: false,
      mouseTrackingMode,
      alternateBuffer: buffer.type === 'alternate',
    }),
    onScroll: (listener) => {
      scrollListeners.add(listener);
      return { dispose: () => { scrollListeners.delete(listener); } };
    },
    onBufferChange: (listener) => {
      bufferListeners.add(listener);
      return { dispose: () => { bufferListeners.delete(listener); } };
    },
    onModesChange: (listener) => {
      modeListeners.add(listener);
      return { dispose: () => { modeListeners.delete(listener); } };
    },
    onResize: (listener) => {
      resizeListeners.add(listener);
      return { dispose: () => { resizeListeners.delete(listener); } };
    },
    attachCustomWheelHandler: vi.fn(),
    scrollToBottom: vi.fn(() => {
      buffer.viewportY = Math.max(0, buffer.length - rows);
    }),
    scrollLines: vi.fn((lines: number) => {
      const maxY = Math.max(0, buffer.length - rows);
      buffer.viewportY = Math.max(0, Math.min(maxY, buffer.viewportY + lines));
      for (const listener of scrollListeners) {
        listener();
      }
    }),
    scrollPages: vi.fn(),
  };

  const occlusion = new CapsuleOcclusionScroll(
    port,
    host,
    () => cellHeight,
    {
      ...frames.scheduler,
      now: frames.now,
      isReducedMotion: () => options.reducedMotion ?? false,
    },
  );
  occlusion.bind();
  // Drain initial bind follow-bottom frames so tests start from a known state.
  frames.drainFrames(10);

  const wheels: WheelEvent[] = [];
  element.addEventListener('wheel', (event) => { wheels.push(event as WheelEvent); });

  /** Effective pixel position of the visual top of the viewport in buffer space. */
  const visualHistoryPx = () => buffer.viewportY * cellHeight + occlusion.subCellOffset();

  const setMouseTracking = (mode: TerminalMouseTrackingMode) => {
    mouseTrackingMode = mode;
    for (const listener of modeListeners) {
      listener();
    }
  };

  const setBufferType = (type: 'normal' | 'alternate') => {
    buffer.type = type;
    for (const listener of bufferListeners) {
      listener();
    }
  };

  const fireResize = () => {
    for (const listener of resizeListeners) {
      listener();
    }
  };

  return {
    occlusion,
    port,
    buffer,
    host,
    element,
    screen,
    wheels,
    frames,
    cellHeight,
    visualHistoryPx,
    setMouseTracking,
    setBufferType,
    fireResize,
  };
}

function touchEvent(
  type: 'touchstart' | 'touchmove' | 'touchend' | 'touchcancel',
  points: [number, number][],
  identifier = 0,
  changedPoints?: [number, number][],
): Event {
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'touches', {
    value: points.map(([clientX, clientY], idx) => ({
      clientX,
      clientY,
      identifier: idx === 0 ? identifier : identifier + idx,
    })),
  });
  const changed = changedPoints ?? points;
  Object.defineProperty(event, 'changedTouches', {
    value: changed.map(([clientX, clientY], idx) => ({
      clientX,
      clientY,
      identifier: idx === 0 ? identifier : identifier + idx,
    })),
  });
  return event;
}

let harnesses: { dispose(): void }[] = [];

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', FakeResizeObserver);
  releaseAllTouchOwnership();
  harnesses = [];
});

afterEach(() => {
  for (const harness of harnesses) {
    harness.dispose();
  }
  harnesses = [];
  releaseAllTouchOwnership();
  document.body.innerHTML = '';
  vi.unstubAllGlobals();
});

describe('mobile touch scroll: pixel tracking, momentum & arbitration (#2659, #4680)', () => {
  it('SC-01: commits at 5px, retains initial displacement, and produces continuous sub-cell pixel motion', () => {
    const harness = makeHarness({ length: 200, viewportY: 176, cellHeight: 16 });
    harnesses.push(harness.occlusion);
    const { element, port, screen, frames, visualHistoryPx } = harness;
    const startPx = visualHistoryPx();

    element.dispatchEvent(touchEvent('touchstart', [[100, 300]]));

    // 4px stays undecided inside the 5px vertical claim threshold.
    const small = touchEvent('touchmove', [[100, 304]]);
    element.dispatchEvent(small);
    expect(small.defaultPrevented).toBe(false);
    expect(frames.pendingCount()).toBe(0);

    // 6px commits vertical scroll, retains full 6px displacement, and schedules 1 rAF.
    const claimed = touchEvent('touchmove', [[100, 306]]);
    element.dispatchEvent(claimed);
    expect(claimed.defaultPrevented).toBe(true);
    expect(frames.pendingCount()).toBe(1);

    // Next animation frame presents exact 6px visual motion (no whole-cell dead zone!).
    frames.stepFrame();
    expect(visualHistoryPx()).toBeCloseTo(startPx - 6, 2);
    expect(harness.occlusion.subCellOffset()).toBeCloseTo(10, 2);
    expect(screen.style.transform).toBe('translateY(-10px)');
    expect(harness.occlusion.mode()).toBe('history');

    // Slow 2px samples produce monotonic, distance-proportional pixel motion.
    let prevPx = visualHistoryPx();
    for (let y = 308; y <= 324; y += 2) {
      frames.advanceClock(16);
      element.dispatchEvent(touchEvent('touchmove', [[100, y]]));
      frames.stepFrame();
      const nextPx = visualHistoryPx();
      expect(nextPx).toBeCloseTo(prevPx - 2, 2);
      prevPx = nextPx;
    }
    expect(visualHistoryPx()).toBeCloseTo(startPx - 24, 2);

    // Anti-amplification: 24px total drag is 1.5 cells, never 1 line per move.
    expect(port.scrollLines).toHaveBeenCalledTimes(2); // 176->175 on 6px, 175->174 when crossing 16px

    // Reversal moves monotonically back toward newer output.
    frames.advanceClock(16);
    element.dispatchEvent(touchEvent('touchmove', [[100, 314]]));
    frames.stepFrame();
    expect(visualHistoryPx()).toBeCloseTo(startPx - 14, 2);
  });

  it('SC-02: fast flick coasts smoothly, slow release does not coast, and new touch stops inertia without jump', () => {
    const harness = makeHarness({ length: 400, viewportY: 376, cellHeight: 16 });
    harnesses.push(harness.occlusion);
    const { element, frames, visualHistoryPx } = harness;
    const startPx = visualHistoryPx();

    // Fast downward flick: 60px over 32ms (~1875 px/s).
    element.dispatchEvent(touchEvent('touchstart', [[100, 300]], 1));
    frames.advanceClock(16);
    element.dispatchEvent(touchEvent('touchmove', [[100, 330]], 1));
    frames.stepFrame(0);
    frames.advanceClock(16);
    element.dispatchEvent(touchEvent('touchmove', [[100, 360]], 1));
    frames.stepFrame(0);
    const pxAtRelease = visualHistoryPx();
    expect(pxAtRelease).toBeCloseTo(startPx - 60, 2);

    frames.advanceClock(4);
    element.dispatchEvent(touchEvent('touchend', [], 1, [[100, 360]]));
    // Momentum scheduled (at most 1 active frame).
    expect(frames.pendingCount()).toBe(1);

    // Step 3 momentum frames: continues moving toward history smoothly.
    frames.stepFrame(16.67);
    const afterFrame1 = visualHistoryPx();
    expect(afterFrame1).toBeLessThan(pxAtRelease);
    frames.stepFrame(16.67);
    const afterFrame2 = visualHistoryPx();
    expect(afterFrame2).toBeLessThan(afterFrame1);

    // Grab-to-stop: new touch immediately halts inertia without jumping.
    element.dispatchEvent(touchEvent('touchstart', [[100, 320]], 2));
    expect(frames.pendingCount()).toBe(0);
    expect(visualHistoryPx()).toBeCloseTo(afterFrame2, 2);

    // Release slow drag: no momentum launched.
    frames.advanceClock(200);
    element.dispatchEvent(touchEvent('touchmove', [[100, 326]], 2));
    frames.stepFrame(0);
    frames.advanceClock(200);
    element.dispatchEvent(touchEvent('touchend', [], 2, [[100, 326]]));
    expect(frames.pendingCount()).toBe(0);
  });

  it('SC-02: respects prefers-reduced-motion by disabling inertial coasting', () => {
    const harness = makeHarness({ length: 400, viewportY: 376, reducedMotion: true });
    harnesses.push(harness.occlusion);
    const { element, frames } = harness;

    element.dispatchEvent(touchEvent('touchstart', [[100, 300]], 1));
    frames.advanceClock(16);
    element.dispatchEvent(touchEvent('touchmove', [[100, 360]], 1));
    frames.stepFrame(0);
    frames.advanceClock(4);
    element.dispatchEvent(touchEvent('touchend', [], 1, [[100, 360]]));

    expect(frames.pendingCount()).toBe(0);
  });

  it('SC-03: cancels pending follow job on vertical claim before first cell crossing and holds anchor on new output', () => {
    const harness = makeHarness({ length: 200, viewportY: 176, cellHeight: 16 });
    harnesses.push(harness.occlusion);
    const { occlusion, element, port, buffer, frames, visualHistoryPx } = harness;

    // Simulate incoming output with a pending double-rAF follow job (not pre-settled!).
    expect(occlusion.snapshotFollowing()).toBe(true);
    occlusion.afterOutputWhileFollowing();
    expect(frames.pendingCount()).toBe(1);
    vi.mocked(port.scrollToBottom).mockClear();

    // Claim vertical scroll with 6px (less than 1 cell): immediately cancels follow!
    element.dispatchEvent(touchEvent('touchstart', [[100, 300]], 3));
    element.dispatchEvent(touchEvent('touchmove', [[100, 306]], 3));
    expect(occlusion.mode()).toBe('history');
    expect(occlusion.getDiagnostics().followCancellations).toBeGreaterThanOrEqual(1);

    // Advance frames: pending follow must NOT snap back to bottom!
    frames.stepFrame();
    frames.stepFrame();
    expect(port.scrollToBottom).not.toHaveBeenCalled();
    const anchoredPx = visualHistoryPx();

    // New output arrives while browsing: snapshotFollowing is false, anchor holds.
    buffer.length += 5;
    expect(occlusion.snapshotFollowing()).toBe(false);
    occlusion.afterOutputWhileFollowing();
    frames.drainFrames(10);
    expect(port.scrollToBottom).not.toHaveBeenCalled();
    expect(visualHistoryPx()).toBeCloseTo(anchoredPx, 2);

    // Drag intentionally back to actual visual bottom and settle -> resumes following once.
    element.dispatchEvent(touchEvent('touchmove', [[100, 100]], 3));
    frames.stepFrame();
    element.dispatchEvent(touchEvent('touchend', [], 3, [[100, 100]]));
    frames.drainFrames(200);
    expect(occlusion.mode()).toBe('following');
  });

  it('SC-05: consumes expanded panel clearance continuously with local history with zero jump at join', () => {
    const harness = makeHarness({ panelClearance: '96px', length: 200, viewportY: 176, cellHeight: 16 });
    harnesses.push(harness.occlusion);
    const { occlusion, port, element, screen, frames } = harness;
    occlusion.scrollToMarginBottom();
    expect(screen.style.transform).toBe('translateY(-96px)');
    vi.mocked(port.scrollLines).mockClear();

    element.dispatchEvent(touchEvent('touchstart', [[100, 300]]));
    // Drag down 32px -> consumes 32px of panel clearance (96 -> 64), zero buffer scroll.
    const first = touchEvent('touchmove', [[100, 332]]);
    element.dispatchEvent(first);
    frames.stepFrame();
    expect(first.defaultPrevented).toBe(true);
    expect(port.scrollLines).not.toHaveBeenCalled();
    expect(screen.style.transform).toBe('translateY(-64px)');

    // Drag 68px further (total 100px): 64px finishes clearance (0), 4px enters local history seamlessly!
    element.dispatchEvent(touchEvent('touchmove', [[100, 400]]));
    frames.stepFrame();
    expect(occlusion.clearanceOffset()).toBe(0);
    expect(occlusion.subCellOffset()).toBeCloseTo(12, 2);
    expect(port.scrollLines).toHaveBeenCalledWith(-1);
    expect(screen.style.transform).toBe('translateY(-12px)');
    expect(occlusion.mode()).toBe('history');

    // Reversing back up 100px restores buffer bottom then panel clearance and resumes following on settle.
    element.dispatchEvent(touchEvent('touchmove', [[100, 300]]));
    frames.stepFrame();
    element.dispatchEvent(touchEvent('touchend', [], 0, [[100, 300]]));
    frames.drainFrames(5);
    expect(occlusion.mode()).toBe('following');
    expect(occlusion.clearanceOffset()).toBe(96);
    expect(occlusion.subCellOffset()).toBe(0);
    expect(screen.style.transform).toBe('translateY(-96px)');
  });

  it('does not automatically push the terminal upward when the + panel opens', () => {
    const harness = makeHarness();
    harnesses.push(harness.occlusion);
    const { occlusion, host, screen, port } = harness;

    occlusion.scrollToMarginBottom();
    expect(screen.style.transform).toBe('');
    host.style.setProperty('--nession-local-terminal-capsule-panel-clearance', '96px');
    host.dispatchEvent(new Event(TERMINAL_CAPSULE_PANEL_CLEARANCE_EVENT));
    expect(screen.style.transform).toBe('');
    expect(occlusion.mode()).toBe('history');

    occlusion.scrollLines(6);
    expect(screen.style.transform).toBe('translateY(-96px)');
    expect(occlusion.mode()).toBe('following');
    occlusion.scrollLines(-6);
    expect(screen.style.transform).toBe('');
    expect(port.scrollLines).not.toHaveBeenCalled();
  });

  it('SC-04: stands down for a drag the direction pad has claimed (#2657)', () => {
    const harness = makeHarness();
    harnesses.push(harness.occlusion);
    const { element, port, frames } = harness;

    element.dispatchEvent(touchEvent('touchstart', [[100, 300]], 5));
    const release = claimTouchOwnership(5, 'terminal-direction-pad');
    const move = touchEvent('touchmove', [[100, 324]], 5);
    element.dispatchEvent(move);
    frames.drainFrames(10);

    expect(move.defaultPrevented).toBe(false);
    expect(port.scrollLines).not.toHaveBeenCalled();
    release();
  });

  it('SC-05: hands mouse-reporting and alternate-screen TUI drags to xterm wheel with zero custom inertia', () => {
    for (const opts of [{ mouseTrackingMode: 'vt200' as const }, { type: 'alternate' as const }]) {
      const harness = makeHarness(opts);
      harnesses.push(harness.occlusion);
      const { element, port, wheels, frames } = harness;

      element.dispatchEvent(touchEvent('touchstart', [[100, 300]], 7));
      frames.advanceClock(16);
      element.dispatchEvent(touchEvent('touchmove', [[100, 332]], 7));
      frames.stepFrame();
      frames.advanceClock(4);
      element.dispatchEvent(touchEvent('touchend', [], 7, [[100, 332]]));

      expect(port.scrollLines).not.toHaveBeenCalled();
      expect(wheels.length).toBe(1);
      expect(wheels[0]!.deltaY).toBe(-32);
      expect(wheels[0]!.deltaMode).toBe(WheelEvent.DOM_DELTA_PIXEL);
      // Zero TUI inertia frames scheduled after release.
      expect(frames.pendingCount()).toBe(0);
    }
  });

  it('SC-04: does not claim a horizontal drag or multitouch', () => {
    const harness = makeHarness();
    harnesses.push(harness.occlusion);
    const { element, port, wheels, frames } = harness;

    element.dispatchEvent(touchEvent('touchstart', [[100, 300]], 8));
    const move = touchEvent('touchmove', [[140, 302]], 8);
    element.dispatchEvent(move);
    const later = touchEvent('touchmove', [[140, 360]], 8);
    element.dispatchEvent(later);
    frames.drainFrames(10);

    expect(move.defaultPrevented).toBe(false);
    expect(later.defaultPrevented).toBe(false);
    expect(port.scrollLines).not.toHaveBeenCalled();
    expect(wheels).toEqual([]);

    // Multitouch is ignored and never prevented.
    element.dispatchEvent(touchEvent('touchstart', [[100, 300], [200, 300]], 9));
    const multi = touchEvent('touchmove', [[100, 340], [200, 340]], 9);
    element.dispatchEvent(multi);
    expect(multi.defaultPrevented).toBe(false);
    expect(port.scrollLines).not.toHaveBeenCalled();
  });

  it('SC-07: cancels active drag/momentum and releases ownership on touchcancel, mode change, resize and dispose', () => {
    const harness = makeHarness({ length: 400, viewportY: 376 });
    harnesses.push(harness.occlusion);
    const { occlusion, element, frames, setMouseTracking, fireResize } = harness;

    // 1. touchcancel releases ownership and pending frames.
    element.dispatchEvent(touchEvent('touchstart', [[100, 300]], 11));
    element.dispatchEvent(touchEvent('touchmove', [[100, 320]], 11));
    expect(isTouchOwned(11)).toBe(true);
    element.dispatchEvent(touchEvent('touchcancel', [], 11, [[100, 320]]));
    expect(isTouchOwned(11)).toBe(false);
    expect(frames.pendingCount()).toBe(0);

    // 2. Mode change during momentum cancels immediately.
    element.dispatchEvent(touchEvent('touchstart', [[100, 300]], 12));
    frames.advanceClock(16);
    element.dispatchEvent(touchEvent('touchmove', [[100, 380]], 12));
    frames.stepFrame(0);
    frames.advanceClock(4);
    element.dispatchEvent(touchEvent('touchend', [], 12, [[100, 380]]));
    expect(frames.pendingCount()).toBe(1);
    setMouseTracking('vt200');
    expect(frames.pendingCount()).toBe(0);
    expect(occlusion.subCellOffset()).toBe(0);

    // 3. Resize cancels and resets sub-cell cleanly.
    setMouseTracking('none');
    element.dispatchEvent(touchEvent('touchstart', [[100, 300]], 13));
    element.dispatchEvent(touchEvent('touchmove', [[100, 310]], 13));
    frames.stepFrame();
    expect(occlusion.subCellOffset()).toBeGreaterThan(0);
    fireResize();
    expect(occlusion.subCellOffset()).toBe(0);
    expect(isTouchOwned(13)).toBe(false);
    expect(frames.pendingCount()).toBe(0);
  });
});
