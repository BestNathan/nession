'use strict';
// #4680 SC-08: real Chromium WebGL and Canvas renderer verification —
// continuous sub-cell row motion across cell boundaries with coordinated screen
// geometry on both renderer paths.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');
const {
  dispatchTouch, fillScrollback, settleTerminalFrames, terminalView,
} = require('../../../shared/terminal-touch-scroll-cases.cjs');

test('SC-08: continuous pixel scroll works on both Canvas and WebGL renderers', async ({ page }) => {
  test.setTimeout(240_000);
  const { sha, frontendUrl } = verifiedRuntime('SC-08');
  await page.setViewportSize({ width: 390, height: 844 });

  const testedRenderers = [];

  for (const renderer of ['canvas', 'webgl']) {
    await page.goto(`${frontendUrl}/fixture/clipboard?renderer=${renderer}`, { waitUntil: 'domcontentloaded' });
    await page.waitForFunction(() => Boolean(window.clipboardHarness), undefined, { timeout: 20_000 });
    await fillScrollback(page, 160);
    await settleTerminalFrames(page, 4);

    const view = await terminalView(page);
    await dispatchTouch(page, 'touchstart', [[view.centerX, view.centerY]]);
    await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 8]]);
    await settleTerminalFrames(page, 2);

    const state = await page.evaluate(() => {
      const screen = document.querySelector('.xterm-screen');
      const diag = window.clipboardHarness.getScrollDiagnostics();
      return {
        transform: screen ? screen.style.transform : '',
        subCellOffsetPx: diag ? diag.subCellOffsetPx : 0,
      };
    });

    expect(state.subCellOffsetPx, `${renderer}: sub-cell offset is active`).toBeGreaterThan(0);
    expect(state.transform, `${renderer}: .xterm-screen carries visual transform`).toContain('translateY(-');
    await dispatchTouch(page, 'touchend', []);
    testedRenderers.push(renderer);
  }

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: verified continuous pixel scroll on renderers: ${testedRenderers.join(', ')}`,
  });
});
