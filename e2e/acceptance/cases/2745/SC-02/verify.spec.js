'use strict';
const { test, expect } = require('@playwright/test');
const { targetSha } = require('../../../shared/control-mode-cases.cjs');

test('Chromium renders the Web bundle through the installed preview server', async ({ page }) => {
  targetSha();
  const response = await page.goto('/');
  expect(response.status()).toBe(200);
  await expect(page.locator('#root > *').first()).toBeVisible();
  await expect(page.locator('body')).toHaveText(/\S/);
});
