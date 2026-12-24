import { expect, test } from '@playwright/test';

test('SC-07: session v1 UI configuration, provider capabilities, and Session lineage links', async ({ page }) => {
  test.setTimeout(120_000);
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA ?? '');
  expect(sha).toMatch(/^[0-9a-f]{40}$/);
  await page.setViewportSize({ width: 1180, height: 900 });

  await page.goto('/#/fixture/workspace?capability=timers');
  await page.getByTestId('timer-create-button').click();
  await expect(page.getByTestId('timer-draft-executor')).toBeDisabled();
  await expect(page.getByTestId('timer-draft-sandbox')).toBeEnabled();
  await page.getByTestId('timer-draft-provider').selectOption('agy');
  await expect(page.getByTestId('timer-draft-sandbox')).toBeDisabled();

  await page.getByTestId('timer-draft-mode').selectOption('existing_session');
  await expect(page.getByTestId('timer-draft-target-session')).toBeVisible();
  await page.keyboard.press('Escape');

  await page.getByTestId('timer-row-timer-01').click();
  await page.getByTestId('timer-tab-runs').click();
  await expect(page.getByTestId('timer-run-card-run-9102')).toContainText(/timer-run-9102@inst-9102/);

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: verified session v1 executor lock, agy sandbox disablement, existing vs new Session toggle, and linked Session lineage in run history.`,
  });
});
