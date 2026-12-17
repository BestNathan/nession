import { expect, test } from '@playwright/test';
import { waitForShell } from '../../../../helpers/shell';
import { verifiedRuntime } from '../../../shared/foreground-resume-browser.cjs';

for (const field of ['Server URL', 'Auth Token']) {
  test(`submits the Web connection form with Enter in ${field}`, async ({ page }) => {
    test.setTimeout(110_000);
    const { runtime } = verifiedRuntime('SC-01');

    await page.goto('/?experience=web');
    await expect(page.getByRole('button', { name: 'Connect', exact: true })).toBeEnabled();
    await page.getByLabel('Server URL').fill(`ws://127.0.0.1:${runtime.server_port}/ws`);
    await page.getByLabel('Auth Token').fill('e2e-test-token');

    await page.getByLabel(field, { exact: true }).press('Enter');
    await waitForShell(page);
    await expect(page.getByRole('button', { name: 'Connect', exact: true })).toHaveCount(0);
  });
}
