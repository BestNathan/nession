'use strict';

const { test, expect } = require('@playwright/test');
const { createAndAttach, verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');
const { paneSize } = require('../../../shared/terminal-tools-browser.cjs');
const {
  expectPannedZoomReveal, installVisualViewportFixture, recordResizeRequests,
  terminalFacts,
} = require('../../../shared/keyboard-avoidance-browser.cjs');

test('SC-02: panned zoom reveals focus without resizing the Terminal', async ({ page }) => {
  test.setTimeout(180_000);
  const { runtime, sha } = verifiedRuntime('SC-02');
  await page.setViewportSize({ width: 390, height: 844 });
  await installVisualViewportFixture(page);
  await page.goto('/#/fixture/app');
  await expect.poll(async () => (await terminalFacts(page))?.rows ?? 0).toBeGreaterThan(0);
  const fixtureBefore = await terminalFacts(page);
  await expectPannedZoomReveal(page, expect);
  expect(await terminalFacts(page)).toMatchObject({
    rows: fixtureBefore.rows,
    resizes: fixtureBefore.resizes,
  });

  const requests = recordResizeRequests(page);
  const { name } = await createAndAttach(page, expect, runtime, 'case-3926-sc02', 'Relay', null, 'app');
  const grid = () => page.locator('.xterm').evaluate((element) => {
    const terminal = element.parentElement.xtermInstance;
    return `${terminal.cols}x${terminal.rows}`;
  });
  const before = await grid();
  const paneBefore = paneSize(runtime, name);
  const initialResizes = requests.length;
  await expectPannedZoomReveal(page, expect);
  expect(await grid()).toBe(before);
  expect(paneSize(runtime, name)).toBe(paneBefore);
  expect(requests.slice(initialResizes)).toEqual([]);

  test.info().annotations.push({
    type: 'evidence',
    description: `${sha}: with the legacy inflated bounds the focused composer stayed below the actual viewport. ` +
      `With 4/20 CSS-pixel pan and 346×744 CSS-pixel bounds at scale 1.125, it scrolled into view ` +
      `in both the App fixture and Relay Terminal. The xterm grid stayed at ${before}, the pane at ${paneBefore}, ` +
      'and the sequence emitted zero PTY resize requests.',
  });
});
