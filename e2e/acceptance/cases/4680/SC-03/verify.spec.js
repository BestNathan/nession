'use strict';
// #4680 SC-03: vertical claim cancels pending follow before first cell crossing;
// incoming output never resets history anchor; returning to bottom resumes follow.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');
const {
  dispatchTouch, fillScrollback, openScrollFixture, settleTerminalFrames, terminalView,
} = require('../../../shared/terminal-touch-scroll-cases.cjs');

test('SC-03: vertical claim suspends pending follow and holds anchor under live output', async ({ page }) => {
  test.setTimeout(240_000);
  const { sha } = verifiedRuntime('SC-03');
  await page.setViewportSize({ width: 390, height: 844 });
  await openScrollFixture(page);
  await fillScrollback(page, 200);
  await settleTerminalFrames(page, 4);

  const view = await terminalView(page);
  await page.evaluate(() => window.clipboardHarness.setScrollDiagnosticsEnabled(true));

  // Emit output WITHOUT pre-settling pending follow frames, then immediately claim vertical scroll.
  await page.evaluate(() => {
    window.clipboardHarness.emit('live burst 1\r\nlive burst 2\r\n');
  });
  await dispatchTouch(page, 'touchstart', [[view.centerX, view.centerY]]);
  await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 8]]);
  await settleTerminalFrames(page, 4);

  const anchored = await terminalView(page);
  // Emit more live output while user is holding history.
  await page.evaluate(() => {
    for (let i = 0; i < 20; i += 1) {
      window.clipboardHarness.emit('streaming line ' + i + '\r\n');
    }
  });
  await settleTerminalFrames(page, 6);
  const afterOutput = await terminalView(page);
  expect(afterOutput.baseY).toBeGreaterThan(anchored.baseY);
  expect(afterOutput.viewportY, 'new output never resets history anchor').toBe(anchored.viewportY);

  // Intentionally return to visual bottom and settle -> resumes following.
  await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY - 400]]);
  await settleTerminalFrames(page, 2);
  await dispatchTouch(page, 'touchend', []);
  await settleTerminalFrames(page, 10);

  const mode = await page.evaluate(() => {
    const diag = window.clipboardHarness.getScrollDiagnostics();
    return diag ? diag.mode : null;
  });
  expect(mode).toBe('following');

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: anchor held at ydisp=${anchored.viewportY} across +${afterOutput.baseY - anchored.baseY} live lines; resumed following on return to bottom`,
  });
});
