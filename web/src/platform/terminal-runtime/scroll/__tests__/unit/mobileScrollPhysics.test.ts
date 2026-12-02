import { describe, expect, it } from 'vitest';
import {
  MOMENTUM_DECAY_LAMBDA,
  MOMENTUM_MAX_DURATION_MS,
  MOMENTUM_MAX_VELOCITY_PX_S,
  MOMENTUM_MIN_LAUNCH_VELOCITY_PX_S,
  MOMENTUM_STOP_VELOCITY_PX_S,
  TouchVelocityTracker,
  stepMomentum,
} from '@/platform/terminal-runtime/scroll/mobileScrollPhysics';

describe('TouchVelocityTracker (#4680)', () => {
  it('computes signed release velocity from the recent sample window', () => {
    const tracker = new TouchVelocityTracker();
    tracker.record(100, 0);
    tracker.record(120, 16);
    tracker.record(140, 32);
    tracker.record(160, 48);

    // 60 px in 48 ms = 1250 px/s downward (positive).
    const v = tracker.releaseVelocity(50);
    expect(v).toBeCloseTo(1250, 0);
  });

  it('returns negative velocity for upward flicks', () => {
    const tracker = new TouchVelocityTracker();
    tracker.record(300, 0);
    tracker.record(240, 40);

    const v = tracker.releaseVelocity(45);
    expect(v).toBeCloseTo(-1500, 0);
  });

  it('returns 0 for slow releases below minimum launch velocity', () => {
    const tracker = new TouchVelocityTracker();
    tracker.record(100, 0);
    tracker.record(105, 60); // ~83 px/s < 120 px/s

    expect(tracker.releaseVelocity(65)).toBe(0);
  });

  it('returns 0 when the finger held stationary before lifting', () => {
    const tracker = new TouchVelocityTracker();
    tracker.record(100, 0);
    tracker.record(200, 30);

    // 70ms idle gap before release exceeds stale gap threshold.
    expect(tracker.releaseVelocity(100)).toBe(0);
  });

  it('caps launch velocity at the configured ceiling', () => {
    const tracker = new TouchVelocityTracker();
    tracker.record(100, 0);
    tracker.record(600, 10); // 50,000 px/s raw

    expect(tracker.releaseVelocity(12)).toBe(MOMENTUM_MAX_VELOCITY_PX_S);
    expect(MOMENTUM_MIN_LAUNCH_VELOCITY_PX_S).toBe(120);
  });
});

describe('stepMomentum (#4680)', () => {
  function simulate(initialVelocity: number, stepMs: number): {
    totalDistance: number;
    steps: number;
    elapsedMs: number;
    finalVelocity: number;
  } {
    let v = initialVelocity;
    let elapsed = 0;
    let totalDistance = 0;
    let steps = 0;
    while (steps < 500) {
      const result = stepMomentum(v, stepMs, elapsed, MOMENTUM_DECAY_LAMBDA);
      totalDistance += result.deltaPx;
      elapsed += stepMs;
      v = result.nextVelocityPxS;
      steps += 1;
      if (result.done) {
        break;
      }
    }
    return { totalDistance, steps, elapsedMs: elapsed, finalVelocity: v };
  }

  it('produces equivalent distance and velocity at 60 Hz and 120 Hz over equal elapsed time', () => {
    // Integrate exactly 500 ms at 60 Hz (30 frames) vs 120 Hz (60 frames).
    const integrateFixed = (v0: number, dtMs: number, count: number) => {
      let v = v0;
      let dist = 0;
      let elapsed = 0;
      for (let i = 0; i < count; i += 1) {
        const res = stepMomentum(v, dtMs, elapsed);
        dist += res.deltaPx;
        v = res.nextVelocityPxS;
        elapsed += dtMs;
      }
      return { dist, v };
    };

    const at60 = integrateFixed(1500, 500 / 30, 30);
    const at120 = integrateFixed(1500, 500 / 60, 60);

    expect(Math.abs(at60.dist - at120.dist)).toBeLessThan(1);
    expect(Math.abs(at60.dist - at120.dist) / at60.dist).toBeLessThan(0.01);
    expect(Math.abs(at60.v - at120.v)).toBeLessThan(0.01);
  });

  it('decays smoothly to rest within the 2s safety budget', () => {
    const sim = simulate(2000, 1000 / 60);
    expect(sim.totalDistance).toBeGreaterThan(500);
    expect(sim.elapsedMs).toBeLessThanOrEqual(MOMENTUM_MAX_DURATION_MS);
    expect(sim.finalVelocity).toBe(0);
  });

  it('cancels without catch-up burst when a frame gap indicates suspension', () => {
    const res = stepMomentum(1200, 300, 100);
    expect(res.suspended).toBe(true);
    expect(res.done).toBe(true);
    expect(res.deltaPx).toBe(0);
    expect(res.nextVelocityPxS).toBe(0);
  });

  it('stops immediately when velocity is below the stop threshold', () => {
    const res = stepMomentum(MOMENTUM_STOP_VELOCITY_PX_S - 1, 16.7, 0);
    expect(res.done).toBe(true);
    expect(res.deltaPx).toBe(0);
  });
});
