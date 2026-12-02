'use strict';
// #4680 SC-04: single-owner touch arbitration (horizontal surrender, multitouch
// ignored, no double consumer across portrait and landscape).
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');
const {
  dispatchTouch, fillScrollback, openScrollFixture, settleTerminalFrames, terminalView,
} = require('../../../shared/terminal-touch-scroll-cases.cjs');

test('SC-04: horizontal drag and multitouch are not claimed by vertical terminal scroll', async ({ page }) => {
  test.setTimeout(240_000);
  const { sha } = verifiedRuntime('SC-04');

  for (const viewport of [{ width: 390, height: 844 }, { width: 844, height: 390 }]) {
    await page.setViewportSize(viewport);
    await openScrollFixture(page);
    await fillScrollback(page, 160);
    await settleTerminalFrames(page, 4);

    const view = await terminalView(page);

    // Horizontal swipe is surrendered and never scrolls vertically.
    await dispatchTouch(page, 'touchstart', [[view.centerX, view.centerY]]);
    const horizPrevented = await dispatchTouch(page, 'touchmove', [[view.centerX + 40, view.centerY + 2]]);
    const followUpPrevented = await dispatchTouch(page, 'touchmove', [[view.centerX + 40, view.centerY + 60]]);
    await dispatchTouch(page, 'touchend', []);
    await settleTerminalFrames(page, 2);

    expect(horizPrevented).toBe(false);
    expect(followUpPrevented).toBe(false);
    const afterHoriz = await terminalView(page);
    expect(afterHoriz.viewportY).toBe(view.viewportY);

    // Multitouch is not claimed or prevented.
    await dispatchTouch(page, 'touchstart', [[view.centerX, view.centerY], [view.centerX + 40, view.centerY]]);
    const multiPrevented = await dispatchTouch(
      page,
      'touchmove',
      [[view.centerX, view.centerY + 40], [view.centerX + 40, view.centerY + 40]],
    );
    await dispatchTouch(page, 'touchend', []);
    expect(multiPrevented).toBe(false);
  }

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: horizontal drags and multitouch remain unprevented and do not scroll in portrait (390x844) and landscape (844x390)`,
  });
});
