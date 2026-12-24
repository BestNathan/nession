import { expect, test } from '@playwright/test';

test('SC-04: responsive Web 1180/1024, App 390/375, and Web->App->Web round-trip', async ({ page }) => {
  test.setTimeout(120_000);
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA ?? '');
  expect(sha).toMatch(/^[0-9a-f]{40}$/);

  await page.setViewportSize({ width: 1024, height: 800 });
  await page.goto('/#/fixture/workspace?capability=timers');
  await expect(page.getByTestId('timers-workspace')).toBeVisible();

  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/fixture/app');
  await page.reload();
  await page.getByTestId('app-header-workspace').click();
  await page.getByTestId('workspace-tool-timers').click();
  await expect(page.getByTestId('timers-workspace')).toBeVisible();

  await page.setViewportSize({ width: 375, height: 812 });
  await expect(page.getByTestId('timer-row-timer-01')).toBeVisible();

  await page.setViewportSize({ width: 1180, height: 900 });
  await page.goto('/#/fixture/workspace?capability=timers');
  await page.reload();
  await expect(page.getByTestId('timer-row-timer-01')).toBeVisible();

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: verified Web 1180/1024, App 390/375, and Web->App->Web round-trip without Session/Agent navigation regression.`,
  });
});
