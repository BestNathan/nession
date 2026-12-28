'use strict';
const { test, expect } = require('@playwright/test');

test('SC-04: Needs attention dedupes paired signals, routes to exact permission card, disables offline, reconciles lost ACK without duplicate approval', async ({ page }, info) => {
  await page.setViewportSize({ width: 1180, height: 844 });
  await page.goto('/#/fixture?codingAgent=native&surface=terminal');

  await page.evaluate(() => {
    window.fixtureCodingAgent?.emitPermission('agy-protocol', 'Write migration file', {
      permissionRef: 'perm-case-sc04-1',
      actionKind: 'write_file',
      controlTransport: 'native_acp',
      syncAttention: true,
      emitPairedRuntimeWait: true,
    });
  });

  const badge = page.getByTestId('needs-attention-count');
  await expect(badge).toHaveAttribute('data-request-count', '1');
  await page.getByTestId('attention-session-row').first().click();

  const card = page.locator('[data-permission-ref="perm-case-sc04-1"]');
  await expect(card).toBeVisible({ timeout: 5000 });

  await page.evaluate(() => window.fixtureCodingAgent?.setOffline(true));
  await expect(card.getByTestId('native-permission-actions')).toHaveCount(0);
  await page.evaluate(() => window.fixtureCodingAgent?.setOffline(false));
  await expect(card.getByTestId('native-permission-actions')).toBeVisible({ timeout: 5000 });

  await page.evaluate(() => window.fixtureCodingAgent?.failNextPermissionIndeterminate('agy-protocol', true));
  await card.getByTestId('native-permission-choice-allow_once').click();
  await expect(card.getByTestId('native-permission-status')).toContainText('Outcome unknown');

  await card.getByTestId('native-permission-reconcile').click();
  await expect(card.getByTestId('native-permission-status')).toContainText('Resolved: Allow once');
  await expect(page.getByTestId('attention-session-row')).toHaveCount(0);

  const counts = await page.evaluate(() => window.fixtureCodingAgent?.getCallCounts());
  expect(counts.permissionRespond).toBe(1);
  expect(counts.receipt).toBeGreaterThanOrEqual(1);
  expect(counts.enter).toBe(0);

  const evidence = { issue: 5755, criterion: 'SC-04', counts };
  await info.attach('sc-04-evidence.json', {
    body: Buffer.from(JSON.stringify(evidence)),
    contentType: 'application/json',
  });
  console.log('CASE_EVIDENCE ' + JSON.stringify(evidence));
});
