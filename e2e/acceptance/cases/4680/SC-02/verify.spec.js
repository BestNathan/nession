'use strict';
// #4680 SC-02: fast flick coasts smoothly and decays to rest; slow release does
// not coast; new touch stops inertia immediately without jump.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');
const {
  dispatchTouch, fillScrollback, openScrollFixture, settleTerminalFrames, terminalView,
} = require('../../../shared/terminal-touch-scroll-cases.cjs');

test('SC-02: fast flick coasts smoothly and grab-to-stop halts inertia without jump', async ({ page }) => {
  test.setTimeout(240_000);
  const { sha } = verifiedRuntime('SC-02');
  await page.setViewportSize({ width: 390, height: 844 });
  await openScrollFixture(page);
  await fillScrollback(page, 400);
  await settleTerminalFrames(page, 4);

  const view = await terminalView(page);

  // Fast downward flick: 120px in ~32ms.
  await dispatchTouch(page, 'touchstart', [[view.centerX, view.centerY]]);
  await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 60]]);
  await page.waitForTimeout(16);
  await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 120]]);
  await page.waitForTimeout(16);
  await dispatchTouch(page, 'touchend', []);

  const atRelease = await terminalView(page);
  await page.waitForTimeout(120);
  const duringCoast = await terminalView(page);
  expect(duringCoast.viewportY, 'fast flick continues coasting toward history').toBeLessThan(atRelease.viewportY);

  // Grab-to-stop immediately halts inertia without jumping.
  await dispatchTouch(page, 'touchstart', [[view.centerX, view.centerY]]);
  const atGrab = await terminalView(page);
  await page.waitForTimeout(150);
  const afterGrab = await terminalView(page);
  expect(afterGrab.viewportY, 'grab-to-stop halts inertia without jump').toBe(atGrab.viewportY);
  await dispatchTouch(page, 'touchend', []);

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: flick coasted from ydisp ${atRelease.viewportY} to ${duringCoast.viewportY}, grab-to-stop held at ${atGrab.viewportY}`,
  });
});
