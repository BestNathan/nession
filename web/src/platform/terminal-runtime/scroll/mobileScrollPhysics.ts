/**
 * Pure, deterministic physics and velocity tracking for mobile Terminal touch
 * scrolling (#4680).
 *
 * Exponential velocity decay:
 *   v(t + dt) = v(t) * exp(-lambda * dt)
 *   displacement(dt) = v(t) * (1 - exp(-lambda * dt)) / lambda
 *
 * Because displacement uses the exact analytical integral of v(t), 60 Hz and
 * 120 Hz frame cadences produce equivalent distance and velocity over the same
 * elapsed time (within floating-point precision, well inside 1 CSS px / 1%).
 */

/** Vertical claim slop for unambiguous single-finger terminal scroll (4-6 CSS px). */
export const MOBILE_SCROLL_VERTICAL_SLOP_PX = 5;

/** Axis confidence ratio: |dy| must exceed |dx| * ratio to claim vertical scroll. */
export const MOBILE_SCROLL_AXIS_CONFIDENCE = 1.25;

/** Velocity decay rate (1/s). ~0.94 per 16.7 ms frame. */
export const MOMENTUM_DECAY_LAMBDA = 3.7;

/** Minimum release speed (CSS px/s) to launch coasting momentum. */
export const MOMENTUM_MIN_LAUNCH_VELOCITY_PX_S = 120;

/** Maximum launch speed cap (CSS px/s). */
export const MOMENTUM_MAX_VELOCITY_PX_S = 3000;

/** Speed threshold (CSS px/s) below which momentum settles cleanly to rest. */
export const MOMENTUM_STOP_VELOCITY_PX_S = 20;

/** Hard safety cap on momentum duration (ms). */
export const MOMENTUM_MAX_DURATION_MS = 2000;

/** Recent timestamped sample window (ms) for release velocity estimation. */
export const VELOCITY_SAMPLE_WINDOW_MS = 80;

/** Maximum idle hold before release (ms) that still launches momentum. */
export const VELOCITY_MAX_STALE_GAP_MS = 50;

/** Maximum single-step dt (ms) integrated to avoid catch-up bursts after tab jank. */
export const MOMENTUM_MAX_STEP_DT_MS = 50;

/** Frame gap (ms) treated as suspension; cancels momentum instead of bursting. */
export const MOMENTUM_SUSPEND_DT_MS = 150;

/** Maximum number of velocity samples retained in the ring buffer. */
const MAX_VELOCITY_SAMPLES = 16;

export interface VelocitySample {
  readonly y: number;
  readonly t: number;
}

/**
 * Bounded timestamped sample window (60-100 ms) computing signed vertical
 * velocity in CSS px/s. Positive velocity means finger moving downward
 * (scrolling toward older history).
 */
export class TouchVelocityTracker {
  private readonly samples: VelocitySample[] = [];

  reset(): void {
    this.samples.length = 0;
  }

  record(y: number, timestampMs: number): void {
    const t = Number.isFinite(timestampMs) ? timestampMs : 0;
    const prev = this.samples[this.samples.length - 1];
    if (prev && t <= prev.t) {
      // Update latest position if two events share the exact same timestamp.
      this.samples[this.samples.length - 1] = { y, t: prev.t };
    } else {
      this.samples.push({ y, t });
    }
    this.prune(t);
  }

  /**
   * Compute signed release velocity (CSS px/s) at `releaseTimestampMs`.
   * Returns 0 if the finger held stationary before lifting or moved too slowly.
   */
  releaseVelocity(releaseTimestampMs: number): number {
    if (this.samples.length < 2) {
      return 0;
    }
    const latest = this.samples[this.samples.length - 1]!;
    if (releaseTimestampMs - latest.t > VELOCITY_MAX_STALE_GAP_MS) {
      return 0;
    }
    this.prune(releaseTimestampMs);
    if (this.samples.length < 2) {
      return 0;
    }
    const oldest = this.samples[0]!;
    const dtMs = latest.t - oldest.t;
    if (dtMs <= 0) {
      return 0;
    }
    const rawVelocity = ((latest.y - oldest.y) / dtMs) * 1000;
    if (!Number.isFinite(rawVelocity) || Math.abs(rawVelocity) < MOMENTUM_MIN_LAUNCH_VELOCITY_PX_S) {
      return 0;
    }
    return clamp(rawVelocity, -MOMENTUM_MAX_VELOCITY_PX_S, MOMENTUM_MAX_VELOCITY_PX_S);
  }

  private prune(nowMs: number): void {
    const cutoff = nowMs - VELOCITY_SAMPLE_WINDOW_MS;
    while (this.samples.length > 2 && this.samples[0]!.t < cutoff) {
      this.samples.shift();
    }
    while (this.samples.length > MAX_VELOCITY_SAMPLES) {
      this.samples.shift();
    }
  }
}

export interface MomentumStepResult {
  /** Signed displacement in CSS px for this frame (same sign as velocity). */
  readonly deltaPx: number;
  /** Velocity after this step (CSS px/s). */
  readonly nextVelocityPxS: number;
  /** True when momentum should stop after applying `deltaPx`. */
  readonly done: boolean;
  /** True when `dtMs` indicated suspension and momentum was cancelled without applying. */
  readonly suspended: boolean;
}

/**
 * Integrate one exponential-decay momentum step over elapsed `dtMs`.
 *
 * Uses exact analytical integration so 60 Hz and 120 Hz frame intervals produce
 * identical total travel and velocity over equal elapsed time.
 */
export function stepMomentum(
  velocityPxS: number,
  dtMs: number,
  elapsedMs: number,
  lambda = MOMENTUM_DECAY_LAMBDA,
): MomentumStepResult {
  if (!Number.isFinite(velocityPxS) || Math.abs(velocityPxS) < MOMENTUM_STOP_VELOCITY_PX_S) {
    return { deltaPx: 0, nextVelocityPxS: 0, done: true, suspended: false };
  }
  if (!Number.isFinite(dtMs) || dtMs <= 0) {
    return { deltaPx: 0, nextVelocityPxS: velocityPxS, done: false, suspended: false };
  }
  if (dtMs > MOMENTUM_SUSPEND_DT_MS) {
    return { deltaPx: 0, nextVelocityPxS: 0, done: true, suspended: true };
  }
  const remainingBudgetMs = MOMENTUM_MAX_DURATION_MS - elapsedMs;
  if (remainingBudgetMs <= 0) {
    return { deltaPx: 0, nextVelocityPxS: 0, done: true, suspended: false };
  }
  const clampedDtMs = Math.min(dtMs, MOMENTUM_MAX_STEP_DT_MS, remainingBudgetMs);
  const dtS = clampedDtMs / 1000;
  const decay = Math.exp(-lambda * dtS);
  const deltaPx = (velocityPxS * (1 - decay)) / lambda;
  const nextVelocityPxS = velocityPxS * decay;
  const done = Math.abs(nextVelocityPxS) < MOMENTUM_STOP_VELOCITY_PX_S
    || elapsedMs + clampedDtMs >= MOMENTUM_MAX_DURATION_MS;
  return {
    deltaPx,
    nextVelocityPxS: done ? 0 : nextVelocityPxS,
    done,
    suspended: false,
  };
}

/** True when the user prefers reduced motion (disables inertial coasting). */
export function prefersReducedMotion(): boolean {
  if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') {
    return false;
  }
  try {
    return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  } catch {
    return false;
  }
}

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}
