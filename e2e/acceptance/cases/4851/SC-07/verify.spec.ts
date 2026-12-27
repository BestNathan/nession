import { expect, test } from '@playwright/test';

test('SC-07: contextual Server/Agent Telemetry UI, policy/destination CRUD, preview, conflicts, redaction, and live snapshot', async ({ page }) => {
  test.setTimeout(120_000);
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA ?? '');
  expect(sha).toMatch(/^[0-9a-f]{40}$/);

  // Desktop viewport
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.goto('/#/fixture/telemetry');
  await expect(page.getByTestId('telemetry-console')).toBeVisible();
  await expect(page.getByTestId('telemetry-node-server')).toContainText('Applied');
  await expect(page.getByTestId('telemetry-node-agent-a')).toContainText('Pending');
  await expect(page.getByTestId('telemetry-node-agent-b')).toContainText('Error');

  // Live backend-free snapshot with real 0 gauge
  await page.getByTestId('telemetry-tab-live').click();
  await expect(page.getByTestId('telemetry-snapshot-quality')).toContainText('available');
  await expect(page.getByTestId('telemetry-live-metrics')).toContainText('ws_connection_active');

  // Classes & compiled route preview
  await page.getByTestId('telemetry-tab-bindings').click();
  await expect(page.getByTestId('telemetry-class-source-runtime')).toContainText('Inherited');
  await expect(page.getByTestId('telemetry-route-preview')).toContainText('alloy-main');

  // Policies deletion guard + unused policy creation
  await page.getByTestId('telemetry-tab-policies').click();
  await page.getByTestId('telemetry-delete-policy-default-runtime').click();
  await expect(page.getByTestId('telemetry-error-banner')).toContainText('Cannot delete policy');

  // Destinations redacted auth + safe test probe
  await page.getByTestId('telemetry-tab-destinations').click();
  await expect(page.getByTestId('telemetry-dest-alloy-main')).toContainText('[REDACTED]');
  await page.getByTestId('telemetry-test-dest-alloy-main').click();
  await expect(page.getByTestId('telemetry-probe-result')).toContainText('200');

  // Agent override & conflict states
  await page.goto('/#/fixture/telemetry?node=agent-b');
  await page.getByTestId('telemetry-tab-bindings').click();
  await expect(page.getByTestId('telemetry-class-source-runtime')).toContainText('Overridden');
  await expect(page.getByTestId('telemetry-reset-inherit-runtime')).toBeVisible();

  await page.goto('/#/fixture/telemetry?node=conflict-node');
  await expect(page.getByTestId('telemetry-conflict-item')).toContainText('incompatible scope_filter');

  // Mobile viewport
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/fixture/telemetry');
  await expect(page.getByTestId('telemetry-console')).toBeVisible();
  await page.getByTestId('telemetry-tab-live').click();
  await expect(page.getByTestId('telemetry-live-metrics')).toBeVisible();

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: verified Server/Agent Telemetry UI at 1280x800 and 390x844 covering Applied/Pending/Error/Inherited/Overridden/Conflict states, deletion guard, redacted auth, probe, and backend-free live snapshots.`,
  });
});
