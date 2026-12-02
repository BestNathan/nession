import type { Terminal } from '@xterm/xterm';

/**
 * Bounded pixel-scroll presentation adapter owned by the Xterm Engine (#4680).
 *
 * `@xterm/xterm@5.5` quantizes all buffer rendering (WebGL, Canvas and DOM) to
 * integer `buffer.active.ydisp` rows. Continuous sub-cell scrolling therefore
 * commits whole-line transitions to xterm's authoritative buffer and presents
 * the fractional remainder (`[0, cellHeight)`) together with any normal-buffer
 * upper-panel clearance offset through a single `.xterm-screen` vertical
 * transform:
 *
 *   `translateY(-(subCellOffsetPx + clearanceOffsetPx)px)`
 *
 * Because `.xterm-screen` wraps the canvas/WebGL surface, selection layer, and
 * mouse coordinate root (`getBoundingClientRect`), one offset drives both the
 * rendered rows and interaction hit-testing. Row crossings (`scrollLines`) and
 * fractional remainder updates are applied synchronously before the next paint
 * so adjacent rows cross cell boundaries without jumps or duplicate rows.
 */
export class XtermPixelScroll {
  private subCellOffsetPx = 0;
  private clearanceOffsetPx = 0;
  private cachedScreen: HTMLElement | null = null;
  private lastTransform = '';

  constructor(private readonly terminal: Terminal) {}

  /** Current fractional sub-cell offset in CSS px, always >= 0. */
  get subCellOffset(): number {
    return this.subCellOffsetPx;
  }

  /** Current upper-panel clearance offset in CSS px, always >= 0. */
  get clearanceOffset(): number {
    return this.clearanceOffsetPx;
  }

  /** Total vertical visual offset applied to `.xterm-screen`, in CSS px. */
  get totalVisualOffsetPx(): number {
    return this.subCellOffsetPx + this.clearanceOffsetPx;
  }

  /**
   * Atomically commit a buffer `viewportY` change and update the fractional
   * sub-cell and panel clearance offsets in one synchronous visual transaction.
   */
  applyVisualScroll(
    targetViewportY: number,
    subCellOffsetPx: number,
    clearanceOffsetPx?: number,
  ): void {
    const buffer = this.terminal.buffer.active;
    const maxViewportY = Math.max(0, buffer.length - this.terminal.rows);
    const clampedTarget = Math.max(0, Math.min(maxViewportY, Math.trunc(targetViewportY)));
    const lineDelta = clampedTarget - buffer.viewportY;
    if (lineDelta !== 0) {
      this.terminal.scrollLines(lineDelta);
    }
    this.subCellOffsetPx = sanitizeOffset(subCellOffsetPx);
    if (clearanceOffsetPx !== undefined) {
      this.clearanceOffsetPx = sanitizeOffset(clearanceOffsetPx);
    }
    this.flushTransform();
  }

  /** Update only the sub-cell offset (e.g. reset to 0 on direct buffer scroll). */
  setSubCellOffset(offsetPx: number): void {
    const next = sanitizeOffset(offsetPx);
    if (next === this.subCellOffsetPx) {
      return;
    }
    this.subCellOffsetPx = next;
    this.flushTransform();
  }

  /** Update only the upper-panel clearance offset (#2710 / #4680). */
  setClearanceOffset(offsetPx: number): void {
    const next = sanitizeOffset(offsetPx);
    if (next === this.clearanceOffsetPx) {
      return;
    }
    this.clearanceOffsetPx = next;
    this.flushTransform();
  }

  /** Reset sub-cell remainder to 0 (called on resize, clear, mode change, scrollToBottom). */
  resetSubCell(): void {
    this.setSubCellOffset(0);
  }

  /** Re-cache `.xterm-screen` after mount/reparent and re-apply current offset. */
  onMount(): void {
    this.cachedScreen = null;
    this.lastTransform = '';
    this.flushTransform();
  }

  /** Release cached DOM reference on unmount/dispose; clear transform if mounted. */
  onUnmount(): void {
    const screen = this.resolveScreen();
    if (screen && screen.style.transform !== '') {
      screen.style.transform = '';
    }
    this.cachedScreen = null;
    this.lastTransform = '';
  }

  dispose(): void {
    this.subCellOffsetPx = 0;
    this.clearanceOffsetPx = 0;
    this.onUnmount();
  }

  private resolveScreen(): HTMLElement | null {
    if (this.cachedScreen && this.cachedScreen.isConnected) {
      return this.cachedScreen;
    }
    const element = this.terminal.element;
    if (!element) {
      this.cachedScreen = null;
      return null;
    }
    const found = element.querySelector('.xterm-screen');
    if (!found || !('style' in found)) {
      this.cachedScreen = null;
      return null;
    }
    this.cachedScreen = found as HTMLElement;
    return this.cachedScreen;
  }

  private flushTransform(): void {
    const screen = this.resolveScreen();
    if (!screen) {
      return;
    }
    const total = this.totalVisualOffsetPx;
    const next = total > 0 ? `translateY(-${formatPx(total)}px)` : '';
    if (next === this.lastTransform && screen.style.transform === next) {
      return;
    }
    this.lastTransform = next;
    screen.style.transform = next;
  }
}

function sanitizeOffset(value: number): number {
  if (!Number.isFinite(value) || value <= 0) {
    return 0;
  }
  return value < 0.01 ? 0 : value;
}

function formatPx(value: number): string {
  // Round to 2 decimal places (sub-0.01 CSS px is imperceptible and avoids
  // scientific notation or noisy style string churn).
  const rounded = Math.round(value * 100) / 100;
  return rounded <= 0 ? '0' : String(rounded);
}
