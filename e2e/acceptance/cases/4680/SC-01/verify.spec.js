'use strict';
// #4680 SC-01: vertical single-contact drag commits on 4-6 CSS px, presents
// continuous pixel motion on the next animation frame with retained initial
// displacement, and moves monotonically on slow 1-4 px samples and reversals.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');
const { sentFrames } = require('../../../shared/terminal-clipboard-cases.cjs');
const {
  dispatchTouch, fillScrollback, openScrollFixture, settleTerminalFrames, terminalView,
} = require('../../../shared/terminal-touch-scroll-cases.cjs');

async function visualPosition(page) {
  return page.evaluate(() => {
    const visible = Array.from(document.querySelectorAll('.xterm')).find((el) => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    });
    const term = visible && visible.parentElement && visible.parentElement.xtermInstance;
    const screen = visible && visible.querySelector('.xterm-screen');
    if (!term || !screen) throw new Error('missing terminal/screen');
    const rect = screen.getBoundingClientRect();
    const cellHeight = rect.height / term.rows;
    const diag = window.clipboardHarness && window.clipboardHarness.getScrollDiagnostics();
    return {
      viewportY: term.buffer.active.viewportY,
      baseY: term.buffer.active.baseY,
      cellHeight,
      screenTop: rect.top,
      transform: screen.style.transform,
      subCellOffsetPx: diag ? diag.subCellOffsetPx : 0,
      historyPx: term.buffer.active.viewportY * cellHeight + (diag ? diag.subCellOffsetPx : 0),
    };
  });
}

test('SC-01: commits at 5px with retained displacement and monotonic sub-cell pixel motion', async ({ page }) => {
  test.setTimeout(240_000);
  const { sha } = verifiedRuntime('SC-01');
  await page.setViewportSize({ width: 390, height: 844 });
  await openScrollFixture(page);
  await fillScrollback(page, 200);
  await settleTerminalFrames(page, 4);

  const view = await terminalView(page);
  const before = await visualPosition(page);
  const beforeSent = await sentFrames(page);

  await dispatchTouch(page, 'touchstart', [[view.centerX, view.centerY]]);
  const smallPrevented = await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 4]]);
  expect(smallPrevented, '4px stays inside vertical claim slop').toBe(false);

  const claimedPrevented = await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 6]]);
  expect(claimedPrevented, '6px commits vertical scroll').toBe(true);
  await settleTerminalFrames(page, 2);

  const afterClaim = await visualPosition(page);
  const initialDelta = before.historyPx - afterClaim.historyPx;
  expect(initialDelta, 'initial 6px displacement is retained without dead zone').toBeGreaterThanOrEqual(5);
  expect(initialDelta).toBeLessThanOrEqual(7);

  // Slow 3px samples produce monotonic pixel motion without whole-cell jumps.
  let prev = afterClaim.historyPx;
  for (let i = 1; i <= 5; i += 1) {
    await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 6 + i * 3]]);
    await settleTerminalFrames(page, 2);
    const cur = await visualPosition(page);
    expect(prev - cur.historyPx).toBeGreaterThan(2);
    expect(prev - cur.historyPx).toBeLessThan(4);
    prev = cur.historyPx;
  }

  // Reversal moves monotonically back toward newer output.
  await dispatchTouch(page, 'touchmove', [[view.centerX, view.centerY + 12]]);
  await settleTerminalFrames(page, 2);
  const afterReverse = await visualPosition(page);
  expect(afterReverse.historyPx).toBeGreaterThan(prev);

  await dispatchTouch(page, 'touchend', []);
  expect(await sentFrames(page)).toEqual(beforeSent);

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: 4px undecided, 6px claimed with ${initialDelta.toFixed(2)}px visual motion, monotonic 3px steps and reversal, 0 PTY bytes`,
  });
});
