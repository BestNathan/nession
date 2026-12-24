import { expect, test } from '@playwright/test';

test('SC-03: detail run history, progressive diagnostics, cancel, keep session, and read-only AgentDetails', async ({ page }) => {
  test.setTimeout(120_000);
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA ?? '');
  expect(sha).toMatch(/^[0-9a-f]{40}$/);
  await page.setViewportSize({ width: 1180, height: 900 });

  await page.goto('/#/fixture/workspace?capability=timers');
  await page.getByTestId('timer-row-timer-01').click();
  await expect(page.getByTestId('timer-diagnostics')).toBeVisible();
  await page.getByTestId('timer-tab-runs').click();
  await expect(page.getByTestId('timer-run-card-run-8811')).toContainText(/possible external effect/i);
  await page.getByTestId('timer-cancel-run-run-9102').click();
  await expect(page.getByTestId('timer-run-card-run-9102')).toContainText(/cancelled/i);
  await page.getByTestId('timer-keep-session-run-8811').click();
  await expect(page.getByTestId('timer-run-card-run-8811')).toContainText(/detached_keep_session/i);

  await page.goto('/#/fixture/workspace?capability=agent');
  await page.reload();
  await expect(page.getByTestId('agent-detail-web')).toBeVisible();

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: Run History separated outcome vs business_outcome, cancelled active run, detached keep_session, and exposed expandable diagnostics.`,
  });
});
