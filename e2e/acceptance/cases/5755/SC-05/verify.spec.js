'use strict';
const { test, expect } = require('@playwright/test');

test('SC-05: Web 1180/1024 and App 390/375 wrap long paths, keep single App header, and hide fake terminal handoff on headless ACP', async ({ page }, info) => {
  const longPath = '/Users/developer/workspaces/monorepo/packages/very-long-service-name/src/nested/directory/implementation/permission_handler_with_long_filename.rs';
  for (const [route, width] of [
    ['/#/fixture?codingAgent=native&surface=workspace', 1180],
    ['/#/fixture?codingAgent=native&surface=workspace', 1024],
    ['/#/fixture/app?codingAgent=native&surface=workspace', 390],
    ['/#/fixture/app?codingAgent=native&surface=workspace', 375],
  ]) {
    await page.setViewportSize({ width, height: 844 });
    await page.goto(route);
    await page.evaluate((p) => {
      window.fixtureCodingAgent?.emitPermission('agy-protocol', 'Headless ACP fallback', {
        permissionRef: 'perm-case-sc05-fb',
        actionKind: 'headless_permission_unavailable',
        readOnlyFallback: true,
        controlTransport: 'native_acp',
        parameters: [{ key: 'path', value_preview: p, value_kind: 'path', truncated: false, redacted: false }],
      });
    }, longPath);
    const card = page.locator('[data-permission-ref="perm-case-sc05-fb"]');
    await expect(card).toBeVisible({ timeout: 5000 });
    await expect(card.getByTestId('native-permission-return-terminal')).toHaveCount(0);
    if (route.includes('/app')) {
      await expect(page.getByTestId('app-page-header')).toHaveCount(1);
    }
    const overflow = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth + 1);
  }
  const evidence = { issue: 5755, criterion: 'SC-05', widths: [1180, 1024, 390, 375] };
  await info.attach('sc-05-evidence.json', {
    body: Buffer.from(JSON.stringify(evidence)),
    contentType: 'application/json',
  });
  console.log('CASE_EVIDENCE ' + JSON.stringify(evidence));
});
