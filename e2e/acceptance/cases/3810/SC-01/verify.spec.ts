import { expect, test } from '@playwright/test';

test('SC-01: browse, search, filter, empty states and detail depth', async ({ page }) => {
  test.setTimeout(120_000);
  const sha = String(process.env.NESSION_ACCEPTANCE_TARGET_SHA ?? '');
  expect(sha).toMatch(/^[0-9a-f]{40}$/);
  await page.setViewportSize({ width: 1180, height: 900 });

  await page.goto('/#/fixture/workspace?capability=timers');
  await expect(page.getByTestId('timers-workspace')).toBeVisible();
  await expect(page.getByTestId('timer-row-timer-01')).toBeVisible();
  await expect(page.getByTestId('timer-status-timer-02')).toContainText(/Pending/i);
  await expect(page.getByTestId('timer-detail-view')).toHaveCount(0);

  await page.getByTestId('timer-search-input').fill('nonexistent-xyz');
  await expect(page.getByTestId('timer-search-empty')).toBeVisible();
  await page.getByTestId('timer-search-input').fill('');
  await page.getByTestId('timer-filter-select').selectOption('new_session');
  await expect(page.getByTestId('timer-row-timer-02')).toBeVisible();
  await expect(page.getByTestId('timer-row-timer-01')).toHaveCount(0);

  await page.goto('/#/fixture/workspace?capability=timers&timers=empty');
  await page.reload();
  await expect(page.getByTestId('timer-empty-state')).toBeVisible();

  test.info().annotations.push({
    type: 'evidence',
    description: `exact SHA ${sha}: Web 1180 browsed, searched, filtered Timers, separated empty vs search-empty states, and kept detail depth separate from list.`,
  });
});
