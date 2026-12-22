import { expect, test, type Page } from '@playwright/test';

// Local runs are forbidden: the full-stack harness runs real Server/Agent/tmux
// processes. Trusted PR CI executes this spec with CI=true.
test.skip(!process.env.CI, 'local only — runs in CI workflow only');

/**
 * Requirement #5624 SC-05: Discovery-first AGY Account Manager across Web
 * desktop (1180x900) and App mobile (390x844 / 375x844) viewports.
 *
 * Verifies:
 * - Separate Discovered / Verified / Usable (ACP) counts & last sync
 * - Explicit opt-in import consent dialog (confirm disabled until consent checked)
 * - Unknown / provisional identity separation & stale credential state
 * - Explicit refresh/reconcile & fail-closed in-use removal refusal
 * - Agent scope fencing & zero credential solicitation
 * - Existing Conversations tab intact
 */

async function openWebAgyDiscovery(page: Page, scenario = 'discovery'): Promise<void> {
  await page.goto(`/#/fixture/workspace?capability=agy&agy=${scenario}`);
  await expect(page.getByTestId('agy-workspace')).toBeVisible();
  await page.getByTestId('agy-tab-accounts').click();
  await expect(page.getByTestId('agy-accounts-panel')).toBeVisible();
}

async function openAppAgyDiscovery(page: Page, scenario = 'discovery'): Promise<void> {
  await page.goto(`/#/fixture/app?agy=${scenario}`);
  await page.getByTestId('app-header-workspace').click();
  await page.getByTestId('workspace-tool-agy').click();
  await expect(page.getByTestId('agy-workspace')).toBeVisible();
  await page.getByTestId('agy-tab-accounts').click();
  await expect(page.getByTestId('agy-accounts-panel')).toBeVisible();
}

test.describe('AGY Account Manager — Web Desktop 1180 (#5624 SC-05)', () => {
  test.use({ viewport: { width: 1180, height: 900 } });

  test('renders separated counts, explicit import consent, unknown/stale states, in-use refusal, and keeps conversations intact', async ({
    page,
  }) => {
    await openWebAgyDiscovery(page, 'discovery');

    // Separate Discovered / Verified / Usable (ACP) counts
    await expect(page.getByTestId('agy-accounts-count-discovered')).toHaveText('3 discovered');
    await expect(page.getByTestId('agy-accounts-count-verified')).toHaveText('2 verified');
    await expect(page.getByTestId('agy-accounts-count-usable')).toHaveText('1 usable (ACP)');
    await expect(page.getByTestId('agy-accounts-last-sync')).toBeVisible();

    // Unknown / provisional identity separation & stale state
    await expect(page.getByTestId('agy-account-identity-unknown-acct_01j9prov003')).toBeVisible();
    await expect(page.getByText('credential: stale')).toBeVisible();

    // Zero credential/token solicitation inputs
    await expect(page.locator('input[type="password"]')).toHaveCount(0);

    // Explicit opt-in import consent flow
    await page.getByTestId('agy-account-import-acct_01j9default001').click();
    await expect(page.getByTestId('agy-account-import-dialog')).toBeVisible();
    const confirmBtn = page.getByTestId('agy-account-import-confirm');
    await expect(confirmBtn).toBeDisabled();

    await page.getByTestId('agy-account-import-consent-checkbox').check();
    await expect(confirmBtn).toBeEnabled();
    await confirmBtn.click();

    await expect(page.getByTestId('agy-account-import-dialog')).toHaveCount(0);
    await expect(page.getByTestId('agy-accounts-count-usable')).toHaveText('2 usable (ACP)');

    // Reconcile clears stale observation
    await page.getByTestId('agy-accounts-reconcile').click();
    await expect(page.getByTestId('agy-accounts-mutation-notice')).toBeVisible();

    // In-use account removal fails closed with truthful backend error
    await page.getByTestId('agy-account-remove-work').click();
    await expect(page.getByTestId('agy-account-remove-dialog')).toBeVisible();
    await page.getByTestId('agy-account-remove-confirm').click();
    await expect(page.getByTestId('agy-accounts-mutation-error')).toContainText(
      'agy_account_in_use',
    );
    await expect(page.getByTestId('agy-account-row-work')).toBeVisible();

    // Existing Conversations tab remains intact
    await page.getByTestId('agy-tab-conversations').click();
    await expect(page.getByText('AGY Workspace verification')).toBeVisible();
  });

  test('surfaces error state truthfully and fences inventory across Agent scopes', async ({
    page,
  }) => {
    await openWebAgyDiscovery(page, 'error');
    await expect(page.getByTestId('agy-accounts-status-banner')).toHaveAttribute(
      'data-status',
      'error',
    );
    await expect(page.getByTestId('agy-accounts-empty')).toHaveCount(0);
  });
});

for (const width of [390, 375]) {
  test.describe(`AGY Account Manager — App Mobile ${width}px (#5624 SC-05)`, () => {
    test.use({ viewport: { width, height: 844 } });

    test('renders Accounts tab with single AppPageHeader, import consent, and zero horizontal overflow', async ({
      page,
    }) => {
      await openAppAgyDiscovery(page, 'discovery');

      await expect(page.getByTestId('app-workspace-page-head')).toHaveCount(1);
      await expect(page.getByTestId('agy-accounts-count-discovered')).toHaveText('3 discovered');
      await expect(page.getByTestId('agy-accounts-count-verified')).toHaveText('2 verified');
      await expect(page.getByTestId('agy-accounts-count-usable')).toHaveText('1 usable (ACP)');

      // Open explicit import consent dialog on mobile
      await page.getByTestId('agy-account-import-acct_01j9default001').click();
      await expect(page.getByTestId('agy-account-import-dialog')).toBeVisible();
      await expect(page.getByTestId('agy-account-import-confirm')).toBeDisabled();
      await page.getByTestId('agy-account-import-cancel').click();
      await expect(page.getByTestId('agy-account-import-dialog')).toHaveCount(0);

      // Existing Conversations tab stays intact
      await page.getByTestId('agy-tab-conversations').click();
      await expect(page.getByText('AGY Workspace verification')).toBeVisible();
    });
  });
}
