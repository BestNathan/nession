import { TOUCH_AXIS_SLOP_PX } from '@/shared/lib/touchAxis';
import {
  claimTouchOwnership,
  isTouchOwned,
  subscribeTouchOwnership,
} from '@/shared/lib/touchOwnership';
import {
  MOBILE_SCROLL_AXIS_CONFIDENCE,
  MOBILE_SCROLL_VERTICAL_SLOP_PX,
  TouchVelocityTracker,
  prefersReducedMotion,
  stepMomentum,
} from './mobileScrollPhysics';

export const MOBILE_SCROLL_OWNER = 'terminal-mobile-scroll';

/** Maximum TUI wheel line steps emitted in one animation frame. */
const MAX_TUI_WHEEL_STEPS_PER_FRAME = 12;

export type MobileScrollPhase =
  | 'idle'
  | 'candidate'
  | 'dragging'
  | 'momentum'
  | 'settled';

export interface MobileScrollFrameScheduler {
  schedule(callback: FrameRequestCallback): number;
  cancel(handle: number): void;
}

const browserScrollFrameScheduler: MobileScrollFrameScheduler = {
  schedule: (callback) => requestAnimationFrame(callback),
  cancel: (handle) => cancelAnimationFrame(handle),
};

export interface PixelDeltaApplyResult {
  /** Signed CSS px actually applied (positive = toward newer, negative = toward history). */
  readonly appliedPx: number;
  /** True when the range boundary (top or bottom) was reached. */
  readonly hitEdge: boolean;
}

/**
 * Narrow target surface driven by {@link MobileScrollController} (#4680).
 *
 * Keeps gesture physics decoupled from xterm and Capsule DOM internals:
 * `CapsuleOcclusionScroll` implements this port to coordinate local history,
 * panel clearance, follow arbitration and TUI wheel dispatch.
 */
export interface MobileScrollTarget {
  /** The terminal root element (used for touch target hit-testing). */
  readonly terminalElement: HTMLElement | null;
  /** True when vertical scroll belongs to local normal-buffer history/clearance. */
  shouldScrollLocally(): boolean;
  /** Current measured cell height in CSS px (> 0). */
  getCellHeight(): number;
  /**
   * Called synchronously on vertical claim, before any whole line moves.
   * Immediately suppresses auto-follow and invalidates pending follow jobs.
   */
  beginUserScroll(): void;
  /**
   * Apply a signed finger-movement delta in CSS px.
   * Positive `deltaY` = finger moving downward (toward older history).
   * Negative `deltaY` = finger moving upward (toward newer output).
   */
  applyLocalPixelDelta(deltaY: number): PixelDeltaApplyResult;
  /** Called when a local drag or momentum finishes cleanly. */
  settleUserScroll(): void;
  /** Called when a local drag or momentum is cancelled (keeps history intent). */
  cancelUserScroll(): void;
  /** Forward whole-line wheel delta to xterm's wheel path for TUI/mouse modes. */
  dispatchTuiWheel(clientX: number, clientY: number, deltaY: number): void;
}

export interface MobileScrollDiagnosticsSnapshot {
  readonly phase: MobileScrollPhase;
  readonly mode: 'local' | 'tui';
  readonly inputEventCount: number;
  readonly rafCount: number;
  readonly claimTimestampMs: number | null;
  readonly firstSubmitTimestampMs: number | null;
  readonly frameIntervalsMs: readonly number[];
  readonly lastCancelReason: string | null;
  readonly activeFrameCount: number;
}

export interface MobileScrollControllerOptions {
  readonly host: HTMLElement;
  readonly target: MobileScrollTarget;
  readonly frameScheduler?: MobileScrollFrameScheduler;
  readonly now?: () => number;
  readonly isReducedMotion?: () => boolean;
}

interface TrackedContact {
  readonly identifier: number;
  readonly startX: number;
  readonly startY: number;
  lastX: number;
  lastY: number;
  surrendered: boolean;
  mode: 'local' | 'tui';
}

function defaultNow(): number {
  return typeof performance !== 'undefined' && typeof performance.now === 'function'
    ? performance.now()
    : Date.now();
}

function getTouchIdentifier(touch: Touch): number {
  return typeof touch.identifier === 'number' ? touch.identifier : 0;
}

function findTouchById(list: TouchList | undefined, identifier: number): Touch | null {
  if (!list || list.length === 0) {
    return null;
  }
  for (let i = 0; i < list.length; i += 1) {
    const touch = list[i];
    if (touch && getTouchIdentifier(touch) === identifier) {
      return touch;
    }
  }
  // Synthetic test events may omit Touch.identifier; if only one touch exists,
  // it is unambiguously the tracked contact.
  if (list.length === 1) {
    return list[0] ?? null;
  }
  return null;
}

/**
 * React-free mobile Terminal scroll controller (#4680).
 *
 * Owns the single-finger vertical gesture lifecycle:
 *   idle -> candidate -> dragging -> momentum -> settled -> idle
 *
 * Invariants:
 * - No touch ownership at `touchstart`; claims only after unambiguous vertical
 *   travel (`MOBILE_SCROLL_VERTICAL_SLOP_PX`) with axis confidence.
 * - Retains and applies full start-to-current displacement on claim (no dead
 *   zone / slop loss).
 * - Immediately stops running local inertia on a new eligible touch without a
 *   jump.
 * - At most one scheduled animation frame per active controller; all callbacks
 *   are guarded by monotonic `generation` and `disposed`.
 * - TUI / mouse-reporting modes use xterm's wheel path with fractional
 *   accumulation, zero custom inertia, and immediate discard on mode/cancel.
 */
export class MobileScrollController {
  private readonly host: HTMLElement;
  private readonly target: MobileScrollTarget;
  private readonly frameScheduler: MobileScrollFrameScheduler;
  private readonly now: () => number;
  private readonly isReducedMotion: () => boolean;

  private phase: MobileScrollPhase = 'idle';
  private contact: TrackedContact | null = null;
  private releaseClaim: (() => void) | null = null;
  private readonly velocityTracker = new TouchVelocityTracker();

  /** Accumulated finger drag delta (CSS px) awaiting the next rAF commit. */
  private pendingDragDeltaY = 0;
  /** Fractional TUI vertical travel carried between frames (CSS px). */
  private tuiAccumY = 0;

  /** Momentum state (local normal-buffer only). */
  private momentumVelocityPxS = 0;
  private momentumLastTimeMs = 0;
  private momentumElapsedMs = 0;

  /** Single-frame scheduler state, guarded by monotonic generation. */
  private generation = 0;
  private pendingFrameHandle: number | null = null;
  private pendingFrameKind: 'drag' | 'momentum' | null = null;

  private bound = false;
  private disposed = false;
  private unsubscribeOwnership: (() => void) | null = null;

  /** Optional sampled diagnostics (inactive unless enabled). */
  private diagnosticsEnabled = false;
  private diagInputEvents = 0;
  private diagRafCount = 0;
  private diagClaimTs: number | null = null;
  private diagFirstSubmitTs: number | null = null;
  private diagLastFrameTs: number | null = null;
  private diagFrameIntervals: number[] = [];
  private diagLastCancelReason: string | null = null;

  constructor(options: MobileScrollControllerOptions) {
    this.host = options.host;
    this.target = options.target;
    this.frameScheduler = options.frameScheduler ?? browserScrollFrameScheduler;
    this.now = options.now ?? defaultNow;
    this.isReducedMotion = options.isReducedMotion ?? prefersReducedMotion;
  }

  get currentPhase(): MobileScrollPhase {
    return this.phase;
  }

  /** Number of currently scheduled animation frames (always 0 or 1). */
  get activeFrameCount(): number {
    return this.pendingFrameHandle === null ? 0 : 1;
  }

  setDiagnosticsEnabled(enabled: boolean): void {
    this.diagnosticsEnabled = enabled;
    if (enabled) {
      this.resetDiagnostics();
    }
  }

  resetDiagnostics(): void {
    this.diagInputEvents = 0;
    this.diagRafCount = 0;
    this.diagClaimTs = null;
    this.diagFirstSubmitTs = null;
    this.diagLastFrameTs = null;
    this.diagFrameIntervals = [];
    this.diagLastCancelReason = null;
  }

  getDiagnosticsSnapshot(): MobileScrollDiagnosticsSnapshot {
    return {
      phase: this.phase,
      mode: this.contact?.mode ?? (this.target.shouldScrollLocally() ? 'local' : 'tui'),
      inputEventCount: this.diagInputEvents,
      rafCount: this.diagRafCount,
      claimTimestampMs: this.diagClaimTs,
      firstSubmitTimestampMs: this.diagFirstSubmitTs,
      frameIntervalsMs: [...this.diagFrameIntervals],
      lastCancelReason: this.diagLastCancelReason,
      activeFrameCount: this.activeFrameCount,
    };
  }

  bind(): void {
    if (this.bound || this.disposed) {
      return;
    }
    this.bound = true;
    this.host.addEventListener('touchstart', this.onTouchStart, { capture: true, passive: true });
    this.host.addEventListener('touchmove', this.onTouchMove, { capture: true, passive: false });
    this.host.addEventListener('touchend', this.onTouchEnd, { capture: true, passive: true });
    this.host.addEventListener('touchcancel', this.onTouchCancel, { capture: true, passive: true });
    if (typeof window !== 'undefined') {
      window.addEventListener('pagehide', this.onPageHide);
      window.addEventListener('blur', this.onBlur);
    }
    if (typeof document !== 'undefined') {
      document.addEventListener('visibilitychange', this.onVisibilityChange);
    }
    this.unsubscribeOwnership = subscribeTouchOwnership((identifier, owner) => {
      if (owner === MOBILE_SCROLL_OWNER) {
        return;
      }
      if (this.contact && this.contact.identifier === identifier) {
        this.cancel('owned-elsewhere');
      }
    });
  }

  dispose(): void {
    if (this.disposed) {
      return;
    }
    this.disposed = true;
    this.cancel('dispose');
    if (this.bound) {
      this.bound = false;
      this.host.removeEventListener('touchstart', this.onTouchStart, true);
      this.host.removeEventListener('touchmove', this.onTouchMove, true);
      this.host.removeEventListener('touchend', this.onTouchEnd, true);
      this.host.removeEventListener('touchcancel', this.onTouchCancel, true);
      if (typeof window !== 'undefined') {
        window.removeEventListener('pagehide', this.onPageHide);
        window.removeEventListener('blur', this.onBlur);
      }
      if (typeof document !== 'undefined') {
        document.removeEventListener('visibilitychange', this.onVisibilityChange);
      }
    }
    this.unsubscribeOwnership?.();
    this.unsubscribeOwnership = null;
  }

  /**
   * Cancel any active drag or momentum immediately (e.g. on mode change,
   * resize, buffer switch, detach, visibility loss, or competing owner).
   */
  cancel(reason: string): void {
    const wasActive = this.phase === 'dragging' || this.phase === 'momentum';
    const wasLocal = this.contact?.mode === 'local' || this.phase === 'momentum';
    this.generation += 1;
    this.cancelPendingFrame();
    this.releaseTouchClaim();
    this.contact = null;
    this.pendingDragDeltaY = 0;
    this.tuiAccumY = 0;
    this.momentumVelocityPxS = 0;
    this.momentumElapsedMs = 0;
    this.velocityTracker.reset();
    this.phase = 'idle';
    if (this.diagnosticsEnabled) {
      this.diagLastCancelReason = reason;
    }
    if (wasActive && wasLocal && !this.disposed) {
      this.target.cancelUserScroll();
    }
  }

  private isInsideTerminal(event: Event): boolean {
    const element = this.target.terminalElement;
    if (!element) {
      return false;
    }
    const target = event.target;
    return target instanceof Node && (target === element || element.contains(target));
  }

  private readonly onTouchStart = (event: TouchEvent): void => {
    if (this.disposed || !this.isInsideTerminal(event)) {
      return;
    }
    if (event.touches.length !== 1) {
      if (this.phase !== 'idle') {
        this.cancel('multitouch');
      }
      return;
    }
    const touch = event.touches[0];
    if (!touch) {
      return;
    }
    const identifier = getTouchIdentifier(touch);

    // Grab-to-stop: any new eligible touch immediately halts local inertia
    // without jumping, before any ownership is claimed.
    if (this.phase === 'momentum') {
      this.stopMomentumImmediately('grab-to-stop');
    } else if (this.phase !== 'idle') {
      this.cancel('stale-contact');
    }

    if (isTouchOwned(identifier)) {
      return;
    }

    const ts = this.now();
    this.contact = {
      identifier,
      startX: touch.clientX,
      startY: touch.clientY,
      lastX: touch.clientX,
      lastY: touch.clientY,
      surrendered: false,
      mode: this.target.shouldScrollLocally() ? 'local' : 'tui',
    };
    this.velocityTracker.reset();
    this.velocityTracker.record(touch.clientY, ts);
    this.pendingDragDeltaY = 0;
    this.tuiAccumY = 0;
    this.phase = 'candidate';
    if (this.diagnosticsEnabled) {
      this.diagInputEvents += 1;
    }
  };

  private readonly onTouchMove = (event: TouchEvent): void => {
    if (this.disposed || !this.isInsideTerminal(event)) {
      return;
    }
    if (event.touches.length !== 1) {
      // Second finger (pinch/selection): stop xterm's native touch scroll from
      // reading touches[0], but never preventDefault the browser's pinch.
      if (this.phase !== 'idle') {
        this.cancel('multitouch');
      }
      event.stopPropagation();
      return;
    }
    const touch = this.contact
      ? findTouchById(event.touches, this.contact.identifier)
      : event.touches[0] ?? null;
    if (!touch) {
      if (this.phase !== 'idle') {
        this.cancel('finger-lost');
      }
      return;
    }
    const identifier = getTouchIdentifier(touch);
    if (this.phase !== 'dragging' && isTouchOwned(identifier)) {
      if (this.phase !== 'idle') {
        this.cancel('owned-elsewhere');
      }
      return;
    }

    const ts = this.now();
    if (!this.contact) {
      this.recoverCandidateContact(identifier, touch, ts);
      return;
    }
    if (this.contact.surrendered) {
      // Prevent xterm's native touch listener on `.xterm` from calling
      // preventDefault() or moving `.xterm-viewport.scrollTop` on a
      // surrendered horizontal drag; ancestor owners already ran in capture.
      event.stopPropagation();
      return;
    }
    if (this.diagnosticsEnabled) {
      this.diagInputEvents += 1;
    }

    if (this.phase === 'candidate') {
      this.handleCandidateMove(identifier, touch, event, ts);
      return;
    }
    if (this.phase === 'dragging') {
      this.handleDraggingMove(touch, event, ts);
    }
  };

  private recoverCandidateContact(identifier: number, touch: Touch, ts: number): void {
    this.contact = {
      identifier,
      startX: touch.clientX,
      startY: touch.clientY,
      lastX: touch.clientX,
      lastY: touch.clientY,
      surrendered: false,
      mode: this.target.shouldScrollLocally() ? 'local' : 'tui',
    };
    this.velocityTracker.reset();
    this.velocityTracker.record(touch.clientY, ts);
    this.phase = 'candidate';
  }

  private handleCandidateMove(
    identifier: number,
    touch: Touch,
    event: TouchEvent,
    ts: number,
  ): void {
    const contact = this.contact;
    if (!contact) {
      return;
    }
    const absDx = Math.abs(touch.clientX - contact.startX);
    const absDy = Math.abs(touch.clientY - contact.startY);

    // Horizontal surrender uses the shared 8px slop so pager/selection keep
    // their exact existing policy.
    if (absDx >= TOUCH_AXIS_SLOP_PX && absDx > absDy) {
      contact.surrendered = true;
      this.phase = 'idle';
      event.stopPropagation();
      return;
    }

    // Vertical claim at 5 CSS px with axis confidence.
    const isClearVertical = absDy >= MOBILE_SCROLL_VERTICAL_SLOP_PX
      && absDy >= absDx * MOBILE_SCROLL_AXIS_CONFIDENCE;
    if (!isClearVertical) {
      this.velocityTracker.record(touch.clientY, ts);
      // Pre-empt xterm's own `.xterm` touchmove listener (which calls
      // preventDefault() unconditionally) without preventing browser defaults.
      event.stopPropagation();
      return;
    }

    // Non-cancelable move means the browser already committed to native
    // scrolling; stand down instead of fighting it.
    if (!event.cancelable) {
      this.cancel('native-takeover');
      return;
    }

    contact.mode = this.target.shouldScrollLocally() ? 'local' : 'tui';
    this.releaseClaim = claimTouchOwnership(identifier, MOBILE_SCROLL_OWNER);
    this.phase = 'dragging';
    if (this.diagnosticsEnabled) {
      this.diagClaimTs = ts;
      this.diagFirstSubmitTs = null;
      this.diagLastFrameTs = null;
    }

    if (contact.mode === 'local') {
      // Suspend follow immediately BEFORE any whole line moves.
      this.target.beginUserScroll();
    }

    // Retain full start-to-current displacement on claim (no slop loss!).
    const retainedDeltaY = touch.clientY - contact.startY;
    contact.lastX = touch.clientX;
    contact.lastY = touch.clientY;
    this.velocityTracker.record(touch.clientY, ts);
    this.pendingDragDeltaY += retainedDeltaY;

    event.preventDefault();
    event.stopPropagation();
    this.scheduleDragFrame();
  }

  private handleDraggingMove(touch: Touch, event: TouchEvent, ts: number): void {
    const contact = this.contact;
    if (!contact) {
      return;
    }
    if (!event.cancelable) {
      this.cancel('native-takeover');
      return;
    }
    const deltaY = touch.clientY - contact.lastY;
    contact.lastX = touch.clientX;
    contact.lastY = touch.clientY;
    this.velocityTracker.record(touch.clientY, ts);
    this.pendingDragDeltaY += deltaY;

    event.preventDefault();
    event.stopPropagation();
    this.scheduleDragFrame();
  }

  private readonly onTouchEnd = (event: TouchEvent): void => {
    if (this.disposed || !this.contact) {
      return;
    }
    const contact = this.contact;
    const endedTouch = findTouchById(event.changedTouches, contact.identifier);
    if (!endedTouch && event.touches.length > 0) {
      return;
    }

    if (this.phase !== 'dragging') {
      this.releaseTouchClaim();
      this.contact = null;
      this.velocityTracker.reset();
      this.phase = 'idle';
      return;
    }

    const ts = this.now();
    if (endedTouch) {
      const finalDeltaY = endedTouch.clientY - contact.lastY;
      if (finalDeltaY !== 0) {
        contact.lastX = endedTouch.clientX;
        contact.lastY = endedTouch.clientY;
        this.pendingDragDeltaY += finalDeltaY;
        this.velocityTracker.record(endedTouch.clientY, ts);
      }
    }

    // Flush any pending drag delta synchronously on release so the last move
    // is never lost.
    this.cancelPendingFrame();
    this.flushDragDelta(contact);
    this.releaseTouchClaim();

    const mode = contact.mode;
    const releaseVelocity = mode === 'local' ? this.velocityTracker.releaseVelocity(ts) : 0;
    this.contact = null;
    this.velocityTracker.reset();
    this.tuiAccumY = 0;

    if (mode === 'local' && releaseVelocity !== 0 && !this.isReducedMotion()) {
      this.startMomentum(releaseVelocity, ts);
      return;
    }

    this.phase = 'settled';
    if (mode === 'local') {
      this.target.settleUserScroll();
    }
    this.phase = 'idle';
  };

  private readonly onTouchCancel = (event: TouchEvent): void => {
    if (this.disposed || !this.contact) {
      return;
    }
    if (
      event.changedTouches
      && event.changedTouches.length > 0
      && findTouchById(event.changedTouches, this.contact.identifier) === null
    ) {
      return;
    }
    this.cancel('touchcancel');
  };

  private readonly onPageHide = (): void => {
    if (this.phase !== 'idle') {
      this.cancel('pagehide');
    }
  };

  private readonly onBlur = (): void => {
    if (this.phase !== 'idle') {
      this.cancel('blur');
    }
  };

  private readonly onVisibilityChange = (): void => {
    if (typeof document !== 'undefined' && document.visibilityState !== 'visible' && this.phase !== 'idle') {
      this.cancel('visibility-hidden');
    }
  };

  private scheduleDragFrame(): void {
    if (this.pendingFrameHandle !== null) {
      return;
    }
    const gen = this.generation;
    this.pendingFrameKind = 'drag';
    this.pendingFrameHandle = this.frameScheduler.schedule((frameTs) => {
      if (this.disposed || gen !== this.generation || this.pendingFrameKind !== 'drag') {
        return;
      }
      this.pendingFrameHandle = null;
      this.pendingFrameKind = null;
      const nowMs = frameTs > 0 ? frameTs : this.now();
      this.recordDiagnosticsFrame(nowMs);
      if (this.contact && this.phase === 'dragging') {
        this.flushDragDelta(this.contact);
      }
    });
  }

  private flushDragDelta(contact: TrackedContact): void {
    const deltaY = this.pendingDragDeltaY;
    if (deltaY === 0) {
      return;
    }
    this.pendingDragDeltaY = 0;

    const localNow = this.target.shouldScrollLocally();
    if (contact.mode === 'local' && !localNow) {
      // Mode switched to TUI mid-drag: discard stale local delta.
      contact.mode = 'tui';
      this.tuiAccumY = 0;
      return;
    }
    if (contact.mode === 'tui' && localNow) {
      // Mode switched to local mid-drag: discard stale TUI accumulator.
      contact.mode = 'local';
      this.tuiAccumY = 0;
      this.target.beginUserScroll();
    }

    if (contact.mode === 'local') {
      this.target.applyLocalPixelDelta(deltaY);
      return;
    }

    // TUI / mouse-reporting mode: accumulate fractional pixels into whole cell
    // units and emit via xterm's wheel path, bounded per frame.
    const cell = this.target.getCellHeight();
    const safeCell = cell > 0 ? cell : 16;
    this.tuiAccumY += deltaY;
    const rawSteps = Math.trunc(this.tuiAccumY / safeCell);
    if (rawSteps === 0) {
      return;
    }
    const boundedSteps = Math.sign(rawSteps) * Math.min(Math.abs(rawSteps), MAX_TUI_WHEEL_STEPS_PER_FRAME);
    this.tuiAccumY -= boundedSteps * safeCell;
    // Downward finger drag (positive deltaY) = negative wheel deltaY (scroll up).
    this.target.dispatchTuiWheel(contact.lastX, contact.lastY, -boundedSteps * safeCell);
  }

  private startMomentum(velocityPxS: number, startMs: number): void {
    this.phase = 'momentum';
    this.momentumVelocityPxS = velocityPxS;
    this.momentumLastTimeMs = startMs;
    this.momentumElapsedMs = 0;
    this.scheduleMomentumFrame();
  }

  private scheduleMomentumFrame(): void {
    if (this.pendingFrameHandle !== null) {
      return;
    }
    const gen = this.generation;
    this.pendingFrameKind = 'momentum';
    this.pendingFrameHandle = this.frameScheduler.schedule((frameTs) => {
      if (this.disposed || gen !== this.generation || this.pendingFrameKind !== 'momentum') {
        return;
      }
      this.pendingFrameHandle = null;
      this.pendingFrameKind = null;

      if (this.phase !== 'momentum') {
        return;
      }
      if (!this.target.shouldScrollLocally()) {
        // Mode switched to TUI while coasting: stop immediately without replay.
        this.cancel('mode-change');
        return;
      }

      const nowMs = frameTs > 0 ? frameTs : this.now();
      this.recordDiagnosticsFrame(nowMs);
      const dtMs = Math.max(0, nowMs - this.momentumLastTimeMs);
      this.momentumLastTimeMs = nowMs;

      const step = stepMomentum(
        this.momentumVelocityPxS,
        dtMs,
        this.momentumElapsedMs,
      );
      if (step.suspended) {
        this.cancel('frame-suspended');
        return;
      }

      this.momentumElapsedMs += Math.min(dtMs, 50);
      this.momentumVelocityPxS = step.nextVelocityPxS;

      let hitEdge = false;
      if (step.deltaPx !== 0) {
        const applied = this.target.applyLocalPixelDelta(step.deltaPx);
        hitEdge = applied.hitEdge;
      }

      if (step.done || hitEdge) {
        this.momentumVelocityPxS = 0;
        this.phase = 'settled';
        this.target.settleUserScroll();
        this.phase = 'idle';
        return;
      }

      this.scheduleMomentumFrame();
    });
  }

  private stopMomentumImmediately(reason: string): void {
    this.generation += 1;
    this.cancelPendingFrame();
    this.momentumVelocityPxS = 0;
    this.momentumElapsedMs = 0;
    this.phase = 'idle';
    if (this.diagnosticsEnabled) {
      this.diagLastCancelReason = reason;
    }
    // Note: do NOT call settleUserScroll() here — the user just grabbed the
    // terminal to stop coasting, so keep their current history position!
  }

  private cancelPendingFrame(): void {
    if (this.pendingFrameHandle !== null) {
      this.frameScheduler.cancel(this.pendingFrameHandle);
      this.pendingFrameHandle = null;
    }
    this.pendingFrameKind = null;
  }

  private releaseTouchClaim(): void {
    if (this.releaseClaim) {
      const release = this.releaseClaim;
      this.releaseClaim = null;
      release();
    }
  }

  private recordDiagnosticsFrame(frameMs: number): void {
    if (!this.diagnosticsEnabled) {
      return;
    }
    this.diagRafCount += 1;
    if (this.diagClaimTs !== null && this.diagFirstSubmitTs === null) {
      this.diagFirstSubmitTs = frameMs;
    }
    if (this.diagLastFrameTs !== null) {
      const interval = frameMs - this.diagLastFrameTs;
      if (interval > 0 && this.diagFrameIntervals.length < 1000) {
        this.diagFrameIntervals.push(interval);
      }
    }
    this.diagLastFrameTs = frameMs;
  }
}
