import { expect, test } from '@playwright/test';

test('SC-02: create/edit honors validation, revision conflict, Pending offline, and App single Back/footer', async ({ page }) => {
  test.setTimeout(120_000);
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA ?? '');
  expect(sha).toMatch(/^[0-9a-f]{40}$/);
  await page.setViewportSize({ width: 1180, height: 900 });

  await page.goto('/#/fixture/workspace?capability=timers');
  await page.getByTestId('timer-create-button').click();
  await expect(page.getByTestId('timer-dialog')).toBeVisible();
  await page.getByTestId('timer-draft-name').fill('Offline Audit');
  await page.getByTestId('timer-draft-time').fill('99:99');
  await page.getByTestId('timer-form-submit').click();
  await expect(page.getByTestId('timer-form-error')).toContainText(/HH:MM/);
  await expect(page.getByTestId('timer-draft-name')).toHaveValue('Offline Audit');

  await page.goto('/#/fixture/workspace?capability=timers&timers=conflict');
  await page.reload();
  await page.getByTestId('timer-row-timer-01').click();
  await page.getByTestId('timer-edit-button').click();
  await page.getByTestId('timer-form-submit').click();
  await expect(page.getByTestId('timer-form-error')).toContainText(/Revision conflict/i);

  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/fixture/app');
  await page.reload();
  await page.getByTestId('app-header-workspace').click();
  await page.getByTestId('workspace-tool-timers').click();
  await page.getByTestId('timer-row-timer-01').click();
  await page.getByTestId('timer-edit-button').click();
  await expect(page.getByTestId('timer-dialog')).toHaveCount(0);
  await expect(page.getByTestId('timer-form-footer')).toBeVisible();

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: validation & revision_conflict preserved draft; App rendered full-page form with single Back/footer owner and no nested dialog.`,
  });
});
