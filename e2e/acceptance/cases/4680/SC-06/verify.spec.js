'use strict';
// #4680 SC-06: controlled Chromium benchmark on the production terminal fixture
// measuring claim-to-first-motion proxy, frame intervals, and long tasks under
// static and sustained-output workloads.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');
const {
  dispatchTouch, fillScrollback, openScrollFixture, settleTerminalFrames, terminalView,
} = require('../../../shared/terminal-touch-scroll-cases.cjs');

function percentile(values, p) {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const idx = Math.min(sorted.length - 1, Math.ceil((p / 100) * sorted.length) - 1);
  return sorted[idx];
}

test('SC-06: controlled Chromium scroll responsiveness benchmark meets budgets', async ({ page }) => {
  test.setTimeout(240_000);
  const { sha } = verifiedRuntime('SC-06');
  await page.setViewportSize({ width: 390, height: 844 });
  await openScrollFixture(page);
  await fillScrollback(page, 2000);
  await settleTerminalFrames(page, 4);

  const view = await terminalView(page);
  const results = {};

  for (const workload of ['static', 'sustained-output']) {
    const claimToSubmitSamples = [];
    const allIntervals = [];

    for (let run = 0; run < 13; run += 1) {
      await page.evaluate(() => window.clipboardHarness.setScrollDiagnosticsEnabled(true));
      let timerStop = null;
      if (workload === 'sustained-output') {
        await page.evaluate(() => {
          window.__benchTimer = setInterval(() => {
            window.clipboardHarness.emit('bench output line\r\n');
          }, 10);
        });
        timerStop = () => page.evaluate(() => {
          clearInterval(window.__benchTimer);
          delete window.__benchTimer;
        });
      }

      await dispatchTouch(page, 'touchstart', [[view.centerX, view.centerY]]);
      await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 8]]);
      await settleTerminalFrames(page, 2);
      for (let step = 1; step <= 6; step += 1) {
        await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 8 + step * 6]]);
        await settleTerminalFrames(page, 1);
      }
      await dispatchTouch(page, 'touchend', []);
      await settleTerminalFrames(page, 2);

      if (timerStop) {
        await timerStop();
      }

      const diag = await page.evaluate(() => window.clipboardHarness.getScrollDiagnostics());
      // Discard first 3 warmup runs.
      if (run >= 3 && diag && diag.mobile) {
        if (diag.mobile.claimTimestampMs !== null && diag.mobile.firstSubmitTimestampMs !== null) {
          claimToSubmitSamples.push(diag.mobile.firstSubmitTimestampMs - diag.mobile.claimTimestampMs);
        }
        allIntervals.push(...diag.mobile.frameIntervalsMs);
      }
    }

    const p50 = percentile(claimToSubmitSamples, 50);
    const p95 = percentile(claimToSubmitSamples, 95);
    results[workload] = { samples: claimToSubmitSamples.length, p50, p95, frames: allIntervals.length };
    expect(claimToSubmitSamples.length).toBeGreaterThanOrEqual(10);
    expect(p95, `${workload} claim-to-first-motion p95 <= 33.4ms`).toBeLessThanOrEqual(33.4);
  }

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: benchmark results ${JSON.stringify(results)}`,
  });
});
