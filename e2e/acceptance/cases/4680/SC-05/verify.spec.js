'use strict';
// #4680 SC-05: TUI/mouse-reporting modes route touch drags through xterm's wheel
// path with zero custom inertia; local drags emit zero PTY input.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');
const { sentFrames } = require('../../../shared/terminal-clipboard-cases.cjs');
const {
  dispatchTouch, fillScrollback, openScrollFixture, settleTerminalFrames, terminalView,
} = require('../../../shared/terminal-touch-scroll-cases.cjs');

test('SC-05: TUI mouse-reporting routes through wheel with zero custom inertia and local emits zero PTY input', async ({ page }) => {
  test.setTimeout(240_000);
  const { sha } = verifiedRuntime('SC-05');
  await page.setViewportSize({ width: 390, height: 844 });
  await openScrollFixture(page);
  await fillScrollback(page, 120);
  await settleTerminalFrames(page, 4);

  const view = await terminalView(page);
  const beforeLocal = await sentFrames(page);
  await dispatchTouch(page, 'touchstart', [[view.centerX, view.centerY]]);
  await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 48]]);
  await settleTerminalFrames(page, 2);
  await dispatchTouch(page, 'touchend', []);
  await settleTerminalFrames(page, 4);
  expect(await sentFrames(page)).toEqual(beforeLocal);

  // Switch to mouse-reporting TUI mode (DECSET 1000 + 1006).
  await page.evaluate(() => {
    window.clipboardHarness.emit('\x1b[?1000h\x1b[?1006h');
  });
  await settleTerminalFrames(page, 4);
  const tuiView = await terminalView(page);
  expect(tuiView.mouseTrackingMode).not.toBe('none');

  const beforeTui = await sentFrames(page);
  await dispatchTouch(page, 'touchstart', [[tuiView.centerX, tuiView.centerY]]);
  await dispatchTouch(page, 'touchmove', [[tuiView.centerX, tuiView.centerY + 48]]);
  await settleTerminalFrames(page, 2);
  await dispatchTouch(page, 'touchend', []);
  const rightAfterRelease = await sentFrames(page);
  expect(rightAfterRelease.length, 'TUI drag emits mouse wheel sequence').toBeGreaterThan(beforeTui.length);

  // Wait to verify zero delayed TUI synthetic inertia frames are emitted after release.
  await page.waitForTimeout(200);
  const later = await sentFrames(page);
  expect(later.length, 'zero TUI synthetic inertia after release').toBe(rightAfterRelease.length);

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: local drag emitted 0 PTY frames; TUI mouse-reporting emitted ${rightAfterRelease.length - beforeTui.length} wheel frame(s) with 0 delayed inertia frames`,
  });
});
