import {
  beginTouchAxis,
  lockTouchAxis,
  type TouchAxisTracker,
  type TouchScrollAxis,
} from '@/shared/lib/touchAxis';
import type {
  TerminalBufferSnapshot,
  TerminalDisposable,
  TerminalModeSnapshot,
} from '../emulator';
import {
  MobileScrollController,
  type MobileScrollDiagnosticsSnapshot,
  type PixelDeltaApplyResult,
} from '../scroll/MobileScrollController';
import { terminalClearancePolicyFor } from './clearancePolicy';

export const TERMINAL_CAPSULE_OCCLUSION_EVENT = 'terminal-capsule-occlusion';

/**
 * The upper panel's top changed (#2710 SC-08).
 *
 * Deliberately a *different* event and variable from the composer occlusion
 * above: that value feeds xterm's viewport fit, so spending the panel's height
 * there would change rows and reflow the PTY. This one is scroll-only.
 */
export const TERMINAL_CAPSULE_PANEL_CLEARANCE_EVENT = 'terminal-capsule-panel-clearance';

/**
 * The read/scroll surface the capsule occlusion needs, as a structural subset
 * of {@link import('../emulator').TerminalEmulator} (#2581, #4680).
 */
export interface CapsuleScrollTerminalPort {
  readonly element: HTMLElement | null;
  readonly rows: number;
  readBuffer(): TerminalBufferSnapshot;
  readModes(): TerminalModeSnapshot;
  onScroll(listener: () => void): TerminalDisposable;
  onBufferChange(listener: () => void): TerminalDisposable;
  onModesChange?(listener: () => void): TerminalDisposable;
  onResize(listener: () => void): TerminalDisposable;
  attachCustomWheelHandler(handler: (event: WheelEvent) => boolean): void;
  scrollLines(lines: number): void;
  scrollPages(pages: number): void;
  scrollToBottom(): void;
  applyVisualScroll?(
    targetViewportY: number,
    subCellOffsetPx: number,
    clearanceOffsetPx?: number,
  ): void;
  setClearanceOffset?(offsetPx: number): void;
  visualScrollOffsetPx?(): number;
}

export type { TouchScrollAxis };

/** One single-finger drag, tracked across its moves (#2659). */
export interface TouchScrollGesture extends TouchAxisTracker {
  lastY: number;
  /** Sub-cell vertical travel carried between moves. */
  accumY: number;
}

export function beginTouchScrollGesture(clientX: number, clientY: number): TouchScrollGesture {
  return { ...beginTouchAxis(clientX, clientY), lastY: clientY, accumY: 0 };
}

export interface TouchScrollStep {
  /** This move belongs to the terminal's vertical scroll gesture. */
  claimed: boolean;
  axis: TouchScrollAxis;
  /** Whole terminal lines, wheel convention: negative moves toward history. */
  lines: number;
}

/**
 * Advance one drag and decide what it means (#2659).
 *
 * Retained as a pure helper for whole-line step tests; production touch drag
 * and momentum are owned by {@link MobileScrollController} (#4680).
 */
export function advanceTouchScrollGesture(
  gesture: TouchScrollGesture,
  point: { clientX: number; clientY: number },
  cellHeightPx: number,
): TouchScrollStep {
  if (gesture.axis === 'horizontal') {
    gesture.lastY = point.clientY;
    return { claimed: false, axis: 'horizontal', lines: 0 };
  }
  if (gesture.axis === 'undecided') {
    const axis = lockTouchAxis(gesture, point);
    if (axis === 'undecided') {
      gesture.lastY = point.clientY;
      return { claimed: false, axis: 'undecided', lines: 0 };
    }
    if (axis === 'horizontal') {
      gesture.lastY = point.clientY;
      gesture.accumY = 0;
      return { claimed: false, axis: 'horizontal', lines: 0 };
    }
  }
  const cell = cellHeightPx > 0 ? cellHeightPx : 16;
  gesture.accumY += point.clientY - gesture.lastY;
  gesture.lastY = point.clientY;
  const steps = Math.trunc(gesture.accumY / cell);
  if (steps === 0) {
    return { claimed: true, axis: 'vertical', lines: 0 };
  }
  gesture.accumY -= steps * cell;
  // A downward finger drag (positive accumY) pulls older content into view.
  return { claimed: true, axis: 'vertical', lines: -steps };
}

export type ScrollMode = 'following' | 'history';

/**
 * The animation-frame boundary the follow-bottom and scroll schedulers run on
 * (#2879, #4680).
 *
 * Injectable so the coalescing, cancellation, and momentum contracts can be
 * proved with a deterministic harness: the production scheduler is the
 * browser's `requestAnimationFrame`, and a test advances frames itself.
 */
export interface AnimationFrameScheduler {
  schedule(callback: FrameRequestCallback): number;
  cancel(handle: number): void;
  /** Optional deterministic clock override for mobile scroll physics tests (#4680). */
  now?(): number;
  /** Optional reduced-motion override for momentum tests (#4680). */
  isReducedMotion?(): boolean;
}

const browserFrameScheduler: AnimationFrameScheduler = {
  schedule: (callback) => requestAnimationFrame(callback),
  cancel: (handle) => cancelAnimationFrame(handle),
};

export interface CapsuleScrollDiagnostics {
  readonly mode: ScrollMode;
  readonly subCellOffsetPx: number;
  readonly clearanceOffsetPx: number;
  readonly userScrollActive: boolean;
  readonly followCancellations: number;
  readonly mobile: MobileScrollDiagnosticsSnapshot | null;
}

/** Read published occlusion height from the capsule host (inline style wins). */
export function readOcclusionPx(host: HTMLElement): number {
  const inline = host.style.getPropertyValue('--nession-local-terminal-capsule-occlusion');
  const raw = inline || getComputedStyle(host).getPropertyValue('--nession-local-terminal-capsule-occlusion');
  return Number.parseFloat(raw) || 0;
}

/** Read the upper-panel scroll clearance published by the capsule (#2710). */
export function readPanelClearancePx(host: HTMLElement): number {
  const inline = host.style.getPropertyValue('--nession-local-terminal-capsule-panel-clearance');
  const raw = inline || getComputedStyle(host).getPropertyValue('--nession-local-terminal-capsule-panel-clearance');
  return Number.parseFloat(raw) || 0;
}

/**
 * Clamp the panel clearance to the terminal's own rendered height, keeping at
 * least one row visible.
 *
 * A panel can be taller than a short App viewport's terminal. Shifting by its
 * full height would put the whole grid above the visible area; clamping leaves
 * the last row readable, which is the part the clearance exists to show.
 */
export function clearanceOffsetFor(
  clearancePx: number,
  rows: number,
  cellHeightPx: number,
): number {
  if (clearancePx <= 0 || rows <= 0 || cellHeightPx <= 0) {
    return 0;
  }
  return Math.min(clearancePx, Math.max(0, rows * cellHeightPx - cellHeightPx));
}

/** Occlusion pixels → whole-line scroll margin for xterm. */
export function marginLinesFromOcclusion(occlusionPx: number, cellHeightPx: number): number {
  if (occlusionPx <= 0 || cellHeightPx <= 0) {
    return 0;
  }
  return Math.ceil(occlusionPx / cellHeightPx);
}

/** Viewport Y when the live bottom sits above the fake-terminal occlusion band. */
export function targetViewportY(bufferLength: number, rows: number, marginLines: number): number {
  return Math.max(0, bufferLength - rows - marginLines);
}

/** True when the user is pinned to the live bottom (not browsing history above the band). */
export function isFollowingMarginBottom(
  viewportY: number,
  bufferLength: number,
  rows: number,
  marginLines: number,
): boolean {
  if (marginLines <= 0) {
    return viewportY >= Math.max(0, bufferLength - rows);
  }
  return viewportY >= targetViewportY(bufferLength, rows, marginLines);
}

/**
 * Keeps live output above the capsule occlusion band while allowing continuous
 * sub-cell scrollback and reversible upper-panel clearance (#2710, #2879, #4680).
 *
 * Owns the unified normal-buffer range (scrollback + panel clearance) and
 * follow-bottom arbitration. Touch gesture physics and momentum live in
 * {@link MobileScrollController}; visual `.xterm-screen` presentation lives in
 * `XtermEmulator` / `XtermPixelScroll`.
 */
export class CapsuleOcclusionScroll {
  private readonly terminal: CapsuleScrollTerminalPort;
  private readonly host: HTMLElement;
  private readonly getCellHeight: () => number;
  private readonly frameScheduler: AnimationFrameScheduler;
  private readonly now?: () => number;
  private readonly isReducedMotion?: () => boolean;

  private resizeObserver: ResizeObserver | null = null;
  private dockDiscoveryObserver: MutationObserver | null = null;
  private scrollDisposable: { dispose(): void } | null = null;
  private bufferChangeDisposable: { dispose(): void } | null = null;
  private modesChangeDisposable: { dispose(): void } | null = null;
  private resizeDisposable: { dispose(): void } | null = null;
  private occlusionListener: (() => void) | null = null;
  private panelClearanceListener: (() => void) | null = null;
  private mobileScroll: MobileScrollController | null = null;

  /** Upper-panel height above the composer, from the capsule's own measure. */
  private panelClearancePx = 0;
  /** Current visual clearance offset applied to the xterm screen (CSS px). */
  private clearanceOffsetPx = 0;
  /** Current fractional sub-cell offset within a buffer row (CSS px, [0, cell)). */
  private subCellOffsetPx = 0;
  /** Cached cell height invalidated on geometry/resize events. */
  private cachedCellHeight = 0;
  /** Cached `.xterm-screen` for fallback ports that don't implement `applyVisualScroll`. */
  private cachedFallbackScreen: HTMLElement | null = null;
  private lastFallbackTransform = '';

  /** True while a user touch drag or momentum coast is actively running. */
  private userScrollActive = false;
  /** Guard against re-entrant `onScroll` resetting `subCellOffsetPx` during our own commit. */
  private applyingVisualScroll = false;
  private wasFollowing = true;
  private currentMode: ScrollMode = 'following';
  private lastWrittenMode: ScrollMode | null = null;
  private lastWrittenInset: string | null = null;
  private observedDock: HTMLElement | null = null;

  /**
   * The follow-bottom job is a *logical* unit (#2879): while one is pending,
   * additional output joins it instead of scheduling another double-rAF. A
   * monotonic `followGeneration` ensures cancelled jobs can never fire even if
   * a browser already queued their callback (#4680 SC-03).
   */
  private followGeneration = 0;
  private pendingOuterFrame: number | null = null;
  private pendingInnerFrame: number | null = null;
  private followFramePending = false;
  private followCancellations = 0;
  private disposed = false;

  constructor(
    terminal: CapsuleScrollTerminalPort,
    host: HTMLElement,
    getCellHeight: () => number,
    frameScheduler: AnimationFrameScheduler = browserFrameScheduler,
  ) {
    this.terminal = terminal;
    this.host = host;
    this.getCellHeight = getCellHeight;
    this.frameScheduler = frameScheduler;
    this.now = frameScheduler.now;
    this.isReducedMotion = frameScheduler.isReducedMotion;
    // Read once so a surface that opens before `bind()` already knows the
    // clearance; the event keeps it current afterwards.
    this.panelClearancePx = readPanelClearancePx(host);
  }

  bind(): void {
    const onOcclusionGeometryChange = () => {
      this.cachedCellHeight = 0;
      this.ensureDockObserved();
      this.syncPanelClearance();
      if (this.wasFollowing && !this.userScrollActive) {
        this.scheduleScrollToMarginBottom();
      }
    };

    const updateFollowingFromScroll = () => {
      if (this.applyingVisualScroll) {
        return;
      }
      if (this.subCellOffsetPx !== 0) {
        this.subCellOffsetPx = 0;
        this.commitVisualOffsets();
      }
      this.syncModeFromViewport();
    };

    const onModeOrBufferChange = () => {
      this.mobileScroll?.cancel('mode-change');
      if (this.subCellOffsetPx !== 0) {
        this.subCellOffsetPx = 0;
        this.commitVisualOffsets();
      }
      this.syncModeFromViewport();
    };

    this.scrollDisposable = this.terminal.onScroll(updateFollowingFromScroll);
    this.bufferChangeDisposable = this.terminal.onBufferChange(onModeOrBufferChange);
    this.modesChangeDisposable = this.terminal.onModesChange?.(onModeOrBufferChange) ?? null;
    this.resizeDisposable = this.terminal.onResize(() => {
      this.cachedCellHeight = 0;
      this.mobileScroll?.cancel('resize');
      if (this.subCellOffsetPx !== 0) {
        this.subCellOffsetPx = 0;
        this.commitVisualOffsets();
      }
      if (this.wasFollowing && !this.userScrollActive) {
        this.scheduleScrollToMarginBottom();
      }
    });

    this.resizeObserver = new ResizeObserver(onOcclusionGeometryChange);
    this.resizeObserver.observe(this.host);

    // Narrow, self-disconnecting direct-child observer ONLY when the dock has
    // not mounted yet; zero subtree/style mutation observation on the scroll
    // hot path (#4680).
    this.ensureDockObserved();
    if (!this.observedDock && typeof MutationObserver === 'function') {
      this.dockDiscoveryObserver = new MutationObserver(() => {
        this.ensureDockObserved();
        if (this.observedDock) {
          this.dockDiscoveryObserver?.disconnect();
          this.dockDiscoveryObserver = null;
        }
      });
      this.dockDiscoveryObserver.observe(this.host, {
        childList: true,
        subtree: false,
      });
    }

    this.occlusionListener = onOcclusionGeometryChange;
    this.host.addEventListener(TERMINAL_CAPSULE_OCCLUSION_EVENT, this.occlusionListener);

    // Separate event, separate value (#2710 SC-08): refresh the cached upper
    // clearance and let the current mode decide whether it is spent.
    this.panelClearanceListener = () => this.syncPanelClearance();
    this.host.addEventListener(
      TERMINAL_CAPSULE_PANEL_CLEARANCE_EVENT,
      this.panelClearanceListener,
    );

    const element = this.terminal.element;
    if (element) {
      this.terminal.attachCustomWheelHandler((event) => this.handleWheel(event));

      this.mobileScroll = new MobileScrollController({
        host: this.host,
        frameScheduler: this.frameScheduler,
        now: this.now,
        isReducedMotion: this.isReducedMotion,
        target: {
          get terminalElement() {
            return element;
          },
          shouldScrollLocally: () => this.shouldScrollLocally(),
          getCellHeight: () => this.getCellHeightForTouch(),
          beginUserScroll: () => this.beginUserScroll(),
          applyLocalPixelDelta: (deltaY) => this.applyLocalPixelDelta(deltaY),
          settleUserScroll: () => this.settleUserScroll(),
          cancelUserScroll: () => this.cancelUserScroll(),
          dispatchTuiWheel: (clientX, clientY, deltaY) => {
            this.dispatchWheelFromTouch(clientX, clientY, deltaY);
          },
        },
      });
      this.mobileScroll.bind();
    }

    updateFollowingFromScroll();
    onOcclusionGeometryChange();
  }

  dispose(): void {
    this.disposed = true;
    this.cancelScheduledScroll();
    this.mobileScroll?.dispose();
    this.mobileScroll = null;
    if (this.occlusionListener) {
      this.host.removeEventListener(TERMINAL_CAPSULE_OCCLUSION_EVENT, this.occlusionListener);
      this.occlusionListener = null;
    }
    if (this.panelClearanceListener) {
      this.host.removeEventListener(
        TERMINAL_CAPSULE_PANEL_CLEARANCE_EVENT,
        this.panelClearanceListener,
      );
      this.panelClearanceListener = null;
    }
    this.subCellOffsetPx = 0;
    this.applyClearanceOffset(0);
    this.resizeObserver?.disconnect();
    this.resizeObserver = null;
    this.dockDiscoveryObserver?.disconnect();
    this.dockDiscoveryObserver = null;
    this.observedDock = null;
    this.cachedFallbackScreen = null;
    this.scrollDisposable?.dispose();
    this.scrollDisposable = null;
    this.bufferChangeDisposable?.dispose();
    this.bufferChangeDisposable = null;
    this.modesChangeDisposable?.dispose();
    this.modesChangeDisposable = null;
    this.resizeDisposable?.dispose();
    this.resizeDisposable = null;
    this.terminal.attachCustomWheelHandler(() => true);
    this.host.style.removeProperty('--nession-local-terminal-content-bottom-inset');
    delete this.host.dataset.terminalScrollMode;
    this.lastWrittenMode = null;
    this.lastWrittenInset = null;
  }

  setDiagnosticsEnabled(enabled: boolean): void {
    this.mobileScroll?.setDiagnosticsEnabled(enabled);
    if (enabled) {
      this.followCancellations = 0;
    }
  }

  getDiagnostics(): CapsuleScrollDiagnostics {
    return {
      mode: this.currentMode,
      subCellOffsetPx: this.subCellOffsetPx,
      clearanceOffsetPx: this.clearanceOffsetPx,
      userScrollActive: this.userScrollActive,
      followCancellations: this.followCancellations,
      mobile: this.mobileScroll?.getDiagnosticsSnapshot() ?? null,
    };
  }

  marginLines(): number {
    return marginLinesFromOcclusion(readOcclusionPx(this.host), this.getCellHeightCached());
  }

  mode(): ScrollMode {
    return this.currentMode;
  }

  /** The current visual clearance offset, in CSS pixels (#2710 SC-08). */
  clearanceOffset(): number {
    return this.clearanceOffsetPx;
  }

  /** The current sub-cell fractional offset within a buffer row, in CSS pixels (#4680). */
  subCellOffset(): number {
    return this.subCellOffsetPx;
  }

  enterHistory(): void {
    this.cancelScheduledScroll();
    this.setMode('history');
  }

  handleWheel(event: WheelEvent): boolean {
    if (!this.shouldScrollLocally()) {
      return true;
    }
    const lines = this.wheelLines(event.deltaY, event.deltaMode);
    if (lines === 0) {
      return true;
    }
    event.preventDefault();
    event.stopPropagation();
    this.mobileScroll?.cancel('wheel');
    this.scrollLines(lines);
    return false;
  }

  scrollPages(pages: number): void {
    this.mobileScroll?.cancel('scroll-pages');
    if (this.subCellOffsetPx !== 0) {
      this.subCellOffsetPx = 0;
      this.commitVisualOffsets();
    }
    // Keep the native page path outside an expanded panel. With one open,
    // a page of movement must account for the visual pan before xterm history.
    if (this.targetClearanceOffset() > 0 || this.clearanceOffsetPx > 0) {
      this.scrollLines(Math.trunc(pages * this.terminal.rows));
      return;
    }
    if (pages < 0) {
      this.enterHistory();
    }
    this.terminal.scrollPages(pages);
    this.syncModeFromViewport();
  }

  /**
   * The expanded panel's extra height is a two-way scrollable range, not a
   * permanent translation of the rendered terminal.
   *
   * Older/negative: first bring the translated screen back down toward its
   * original top (revealing previously clipped rows), then browse xterm
   * scrollback. Newer/positive: first scroll xterm toward its live bottom,
   * then spend remaining motion raising the newest rows above the panel.
   * At buffer viewportY=0 the visual offset is always reachable at zero.
   */
  scrollLines(lines: number): void {
    if (lines === 0) {
      return;
    }
    if (this.subCellOffsetPx !== 0) {
      this.subCellOffsetPx = 0;
      this.commitVisualOffsets();
    }
    const target = this.targetClearanceOffset();
    if (target <= 0) {
      if (lines < 0) {
        this.enterHistory();
      }
      this.terminal.scrollLines(lines);
      this.syncModeFromViewport();
      return;
    }

    const cell = this.getCellHeightForTouch();
    if (lines < 0) {
      // Move the visual screen DOWN first. Never throw away the ability to
      // see the top lines merely because the xterm buffer reached viewportY=0.
      this.enterHistory();
      const panSteps = Math.min(-lines, Math.ceil(this.clearanceOffsetPx / cell));
      if (panSteps > 0) {
        this.applyClearanceOffset(Math.max(0, this.clearanceOffsetPx - panSteps * cell));
      }
      const bufferLines = lines + panSteps;
      if (bufferLines < 0) {
        this.terminal.scrollLines(bufferLines);
      }
    } else {
      const buffer = this.terminal.readBuffer();
      const bottom = Math.max(0, buffer.length - this.terminal.rows);
      const remainingBufferLines = Math.max(0, bottom - buffer.viewportY);
      const bufferLines = Math.min(lines, remainingBufferLines);
      if (bufferLines > 0) {
        this.terminal.scrollLines(bufferLines);
      }
      const panSteps = lines - bufferLines;
      if (panSteps > 0) {
        this.applyClearanceOffset(Math.min(target, this.clearanceOffsetPx + panSteps * cell));
      }
    }
    this.syncModeFromViewport();
  }

  /**
   * Called synchronously on vertical touch claim BEFORE any whole line moves
   * (#4680 SC-03): suspends auto-follow and invalidates any pending follow job.
   */
  private beginUserScroll(): void {
    this.userScrollActive = true;
    this.cancelScheduledScroll();
    this.setMode('history');
  }

  /**
   * Apply a continuous finger-movement delta in CSS px across the unified
   * normal-buffer range (scrollback history + reversible panel clearance).
   *
   * Positive `deltaY` = finger moving DOWN (toward older history).
   * Negative `deltaY` = finger moving UP (toward newer output).
   */
  private applyLocalPixelDelta(deltaY: number): PixelDeltaApplyResult {
    if (!Number.isFinite(deltaY) || deltaY === 0) {
      return { appliedPx: 0, hitEdge: false };
    }
    const cell = this.getCellHeightForTouch();
    const buffer = this.terminal.readBuffer();
    const baseY = Math.max(0, buffer.length - this.terminal.rows);
    const maxHistoryPx = baseY * cell;
    const targetClearance = this.targetClearanceOffset();

    // Clamp current logical history position in case buffer trimmed while browsing.
    const currentHistoryPx = Math.min(
      maxHistoryPx,
      Math.max(0, buffer.viewportY * cell + this.subCellOffsetPx),
    );
    const currentClearancePx = Math.min(targetClearance, Math.max(0, this.clearanceOffsetPx));

    // Convert finger delta into scroll-coordinate delta (positive = toward newest).
    const moveNewer = -deltaY;
    let nextHistoryPx = currentHistoryPx;
    let nextClearancePx = currentClearancePx;
    let appliedSignedPx = 0;
    let hitEdge = false;

    if (moveNewer < 0) {
      // Moving toward older history: spend panel clearance first, then scrollback.
      const amount = -moveNewer;
      const spentClearance = Math.min(amount, currentClearancePx);
      nextClearancePx = currentClearancePx - spentClearance;
      const remaining = amount - spentClearance;
      nextHistoryPx = Math.max(0, currentHistoryPx - remaining);
      const spentHistory = currentHistoryPx - nextHistoryPx;
      const totalSpent = spentClearance + spentHistory;
      appliedSignedPx = -totalSpent;
      hitEdge = totalSpent < amount - 0.01;
    } else {
      // Moving toward newer output: spend scrollback first, then panel clearance.
      const amount = moveNewer;
      nextHistoryPx = Math.min(maxHistoryPx, currentHistoryPx + amount);
      const spentHistory = nextHistoryPx - currentHistoryPx;
      const remaining = amount - spentHistory;
      nextClearancePx = Math.min(targetClearance, currentClearancePx + remaining);
      const spentClearance = nextClearancePx - currentClearancePx;
      const totalSpent = spentHistory + spentClearance;
      appliedSignedPx = totalSpent;
      hitEdge = totalSpent < amount - 0.01;
    }

    let targetViewportYValue: number;
    let nextSubCellPx: number;
    if (nextHistoryPx <= 0.01) {
      targetViewportYValue = 0;
      nextSubCellPx = 0;
    } else if (nextHistoryPx >= maxHistoryPx - 0.01) {
      targetViewportYValue = baseY;
      nextSubCellPx = 0;
    } else {
      targetViewportYValue = Math.floor(nextHistoryPx / cell);
      nextSubCellPx = nextHistoryPx - targetViewportYValue * cell;
      if (nextSubCellPx < 0.01) {
        nextSubCellPx = 0;
      }
    }

    this.subCellOffsetPx = nextSubCellPx;
    this.clearanceOffsetPx = nextClearancePx < 0.01 ? 0 : nextClearancePx;

    // Commit buffer row crossing and visual transform as one synchronous transaction.
    this.applyingVisualScroll = true;
    try {
      if (typeof this.terminal.applyVisualScroll === 'function') {
        this.terminal.applyVisualScroll(
          targetViewportYValue,
          this.subCellOffsetPx,
          this.clearanceOffsetPx,
        );
      } else {
        const lineDelta = targetViewportYValue - buffer.viewportY;
        if (lineDelta !== 0) {
          this.terminal.scrollLines(lineDelta);
        }
        this.applyFallbackTransform();
      }
    } finally {
      this.applyingVisualScroll = false;
    }

    return { appliedPx: appliedSignedPx, hitEdge };
  }

  /**
   * Called when a local drag (without coast) or momentum settles cleanly.
   * Only an intentional return to the real visual bottom resumes following.
   */
  private settleUserScroll(): void {
    this.userScrollActive = false;
    const targetClearance = this.targetClearanceOffset();
    const atVisualBottom = this.isFollowingMarginBottom()
      && this.subCellOffsetPx <= 0.5
      && this.clearanceOffsetPx >= targetClearance - 0.5;
    if (atVisualBottom) {
      this.subCellOffsetPx = 0;
      this.clearanceOffsetPx = targetClearance;
      this.commitVisualOffsets();
      this.setMode('following');
      return;
    }
    this.setMode('history');
  }

  /**
   * Called when a local drag or momentum is cancelled (e.g. touchcancel,
   * multitouch, visibility loss). Preserves the current history anchor and
   * never snaps back to bottom.
   */
  private cancelUserScroll(): void {
    this.userScrollActive = false;
    // Stay in history mode; do not snap to bottom on cancellation.
    if (this.currentMode !== 'history') {
      this.setMode('history');
    }
  }

  isFollowingMarginBottom(): boolean {
    const buffer = this.terminal.readBuffer();
    return isFollowingMarginBottom(
      buffer.viewportY,
      buffer.length,
      this.terminal.rows,
      0,
    );
  }

  /** Pin to the real xterm bottom; the viewport reserves the capsule space. */
  scrollToMarginBottom(): void {
    this.mobileScroll?.cancel('scroll-to-bottom');
    this.userScrollActive = false;
    this.subCellOffsetPx = 0;
    this.setMode('following');
    this.terminal.scrollToBottom();
    this.wasFollowing = true;
  }

  private setMode(mode: ScrollMode): void {
    this.currentMode = mode;
    this.wasFollowing = mode === 'following';
    const inset = mode === 'following'
      ? 'var(--nession-local-terminal-capsule-occlusion, 0px)'
      : '0px';
    // Compare before DOM writes to avoid style/attribute churn on the hot path.
    if (this.lastWrittenInset !== inset) {
      this.lastWrittenInset = inset;
      this.host.style.setProperty('--nession-local-terminal-content-bottom-inset', inset);
    }
    if (this.lastWrittenMode !== mode) {
      this.lastWrittenMode = mode;
      this.host.dataset.terminalScrollMode = mode;
    }
    // A user drag from live-following into history must NOT unshift the screen.
    // Doing so moves every rendered row downward by the panel height on the
    // first scroll step, so the gesture appears frozen or jumps underneath the
    // open panel. Retain the existing visual offset while browsing; buffer
    // viewportY remains under xterm's scroll control.
    //
    // If the user was already in history when a panel opened, its existing
    // offset is zero and its reading anchor stays put. Returning to following
    // adopts the latest panel height. Leaving the panel or entering a TUI
    // releases the shift. Neither path changes xterm rows or PTY dimensions.
    const target = this.targetClearanceOffset();
    if (mode === 'following') {
      this.applyClearanceOffset(target);
    } else if (target === 0 || this.clearanceOffsetPx > target) {
      // A smaller/closed panel or a TUI must never leave an obsolete shift.
      this.applyClearanceOffset(Math.min(this.clearanceOffsetPx, target));
    }
  }

  private syncModeFromViewport(): void {
    // While the user is actively dragging or coasting, hold history intent
    // even if viewportY temporarily equals bottom (#4680 SC-03).
    if (this.userScrollActive) {
      return;
    }
    // At the bottom of the xterm buffer but half-way through the panel pan
    // or with a sub-cell offset, the user is *still browsing*.
    const atVisualBottom = this.isFollowingMarginBottom()
      && this.subCellOffsetPx <= 0.5
      && this.clearanceOffsetPx >= this.targetClearanceOffset() - 0.5;
    this.setMode(atVisualBottom ? 'following' : 'history');
  }

  /**
   * Refresh the upper-panel clearance the capsule measured.
   *
   * A change in panel height, a view switch, or closing the panel must update
   * the offset without forcing follow in history. When the panel closes the
   * clearance is zero and the transform is removed, so the composer-only
   * geometry — the fit contract — is all that remains.
   */
  private syncPanelClearance(): void {
    this.panelClearancePx = readPanelClearancePx(this.host);
    if (this.userScrollActive) {
      const target = this.targetClearanceOffset();
      if (this.clearanceOffsetPx > target) {
        this.applyClearanceOffset(target);
      }
      return;
    }
    this.syncModeFromViewport();
  }

  /**
   * The offset the live bottom needs to clear the upper panel.
   *
   * Only the normal local buffer is eligible. An alternate-screen or
   * mouse-reporting application owns its own screen geometry; shifting it
   * would move the application's rows (and its mouse coordinates) without the
   * application asking, which is the breakage SC-09 forbids. Those views keep
   * the panel overlaid and are not resized.
   */
  private targetClearanceOffset(): number {
    if (!this.canShiftScreen()) {
      return 0;
    }
    return clearanceOffsetFor(
      this.panelClearancePx,
      this.terminal.rows,
      this.getCellHeightCached(),
    );
  }

  private canShiftScreen(): boolean {
    // One owner decides the policy (#3492); this class only spends the
    // scroll-clearance half. A full-screen/mouse-owning application gets real
    // rows from `TerminalGeometry` instead of a transform.
    return terminalClearancePolicyFor(
      this.terminal.readModes(),
      this.terminal.readBuffer(),
    ) === 'scroll-clearance';
  }

  private applyClearanceOffset(offsetPx: number): void {
    this.clearanceOffsetPx = offsetPx > 0 ? offsetPx : 0;
    this.commitVisualOffsets();
  }

  private commitVisualOffsets(): void {
    if (typeof this.terminal.applyVisualScroll === 'function') {
      const buffer = this.terminal.readBuffer();
      this.terminal.applyVisualScroll(
        buffer.viewportY,
        this.subCellOffsetPx,
        this.clearanceOffsetPx,
      );
      return;
    }
    if (typeof this.terminal.setClearanceOffset === 'function') {
      this.terminal.setClearanceOffset(this.subCellOffsetPx + this.clearanceOffsetPx);
      return;
    }
    this.applyFallbackTransform();
  }

  private applyFallbackTransform(): void {
    let screen = this.cachedFallbackScreen;
    if (!screen || (typeof screen.isConnected === 'boolean' && !screen.isConnected)) {
      const found = this.terminal.element?.querySelector('.xterm-screen');
      if (!found || !('style' in found)) {
        this.cachedFallbackScreen = null;
        return;
      }
      screen = found as HTMLElement;
      this.cachedFallbackScreen = screen;
    }
    const total = this.subCellOffsetPx + this.clearanceOffsetPx;
    const rounded = Math.round(total * 100) / 100;
    const next = rounded > 0 ? `translateY(-${rounded}px)` : '';
    if (next === this.lastFallbackTransform && screen.style.transform === next) {
      return;
    }
    this.lastFallbackTransform = next;
    screen.style.transform = next;
  }

  private wheelLines(deltaY: number, deltaMode: number): number {
    if (!Number.isFinite(deltaY) || deltaY === 0) {
      return 0;
    }
    if (deltaMode === 1) {
      return Math.trunc(deltaY);
    }
    if (deltaMode === 2) {
      return Math.trunc(deltaY * this.terminal.rows);
    }
    const cellHeight = this.getCellHeightCached();
    const pixelsPerLine = cellHeight > 0 ? cellHeight : 16;
    return Math.sign(deltaY) * Math.max(1, Math.round(Math.abs(deltaY) / pixelsPerLine));
  }

  private getCellHeightCached(): number {
    if (this.cachedCellHeight > 0) {
      return this.cachedCellHeight;
    }
    const measured = this.getCellHeight();
    if (measured > 0) {
      this.cachedCellHeight = measured;
    }
    return measured;
  }

  private getCellHeightForTouch(): number {
    const cellHeight = this.getCellHeightCached();
    return cellHeight > 0 ? cellHeight : 16;
  }

  private dispatchWheelFromTouch(clientX: number, clientY: number, deltaY: number): void {
    const element = this.terminal.element;
    if (!element) {
      return;
    }
    const point = typeof document !== 'undefined' && typeof document.elementFromPoint === 'function'
      ? document.elementFromPoint(clientX, clientY)
      : null;
    const target = point && element.contains(point) ? point : element;
    target.dispatchEvent(new WheelEvent('wheel', {
      deltaY,
      deltaMode: WheelEvent.DOM_DELTA_PIXEL,
      clientX,
      clientY,
      bubbles: true,
      cancelable: true,
    }));
  }

  /**
   * Schedule one follow-bottom reconciliation for the next two frames.
   *
   * Output can arrive many times per frame; every caller joins the pending
   * logical job instead of queueing another pair of closures (#2879). The
   * second frame is deliberate: xterm applies a write on its own parser queue,
   * and scrolling before that frame would pin the previous buffer bottom.
   */
  scheduleScrollToMarginBottom(): void {
    if (this.disposed || this.followFramePending || this.userScrollActive || !this.wasFollowing) {
      return;
    }
    this.followFramePending = true;
    const gen = this.followGeneration;
    this.pendingOuterFrame = this.frameScheduler.schedule(() => {
      this.pendingOuterFrame = null;
      if (this.disposed || gen !== this.followGeneration || this.userScrollActive || !this.wasFollowing) {
        this.followFramePending = false;
        return;
      }
      this.pendingInnerFrame = this.frameScheduler.schedule(() => {
        this.pendingInnerFrame = null;
        this.followFramePending = false;
        if (this.disposed || gen !== this.followGeneration || this.userScrollActive || !this.wasFollowing) {
          return;
        }
        this.scrollToMarginBottom();
      });
    });
  }

  /** Cancel a queued follow job; stale callbacks are rejected by generation and `disposed`. */
  private cancelScheduledScroll(): void {
    const hadPending = this.followFramePending
      || this.pendingOuterFrame !== null
      || this.pendingInnerFrame !== null;
    this.followGeneration += 1;
    if (this.pendingOuterFrame !== null) {
      this.frameScheduler.cancel(this.pendingOuterFrame);
      this.pendingOuterFrame = null;
    }
    if (this.pendingInnerFrame !== null) {
      this.frameScheduler.cancel(this.pendingInnerFrame);
      this.pendingInnerFrame = null;
    }
    this.followFramePending = false;
    if (hadPending) {
      this.followCancellations += 1;
    }
  }

  /** Call after terminal.write when output arrived while pinned to live bottom. */
  afterOutputWhileFollowing(): void {
    if (this.wasFollowing && !this.userScrollActive) {
      this.scheduleScrollToMarginBottom();
    }
  }

  /** Snapshot follow state before write — xterm auto-scroll resets viewport. */
  snapshotFollowing(): boolean {
    if (this.userScrollActive) {
      this.wasFollowing = false;
      return false;
    }
    this.wasFollowing = this.currentMode === 'following'
      && this.isFollowingMarginBottom()
      && this.subCellOffsetPx <= 0.5
      && this.clearanceOffsetPx >= this.targetClearanceOffset() - 0.5;
    return this.wasFollowing;
  }

  private ensureDockObserved(): void {
    const dock = this.host.querySelector('[data-testid="terminal-capsule"]');
    if (!(dock instanceof HTMLElement) || dock === this.observedDock) {
      return;
    }
    this.observedDock = dock;
    this.resizeObserver?.observe(dock);
  }

  /**
   * Whether the wheel/touch drag belongs to Nession's local history or to the
   * application (#1096, #2659).
   */
  private shouldScrollLocally(): boolean {
    if (this.terminal.readModes().mouseTrackingMode !== 'none') {
      return false;
    }
    const buffer = this.terminal.readBuffer();
    // Even without historical buffer lines, the expanded panel introduces a
    // reversible visual pan range. Swipes must be able to spend that range.
    return buffer.type === 'normal' && (
      buffer.length > this.terminal.rows
      || this.clearanceOffsetPx > 0
      || this.targetClearanceOffset() > 0
    );
  }
}
