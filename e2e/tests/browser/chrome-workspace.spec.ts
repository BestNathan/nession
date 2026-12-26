import { expect, test, type Page } from '@playwright/test';

// Local runs are forbidden: the full-stack harness runs real Server/Agent/tmux
// processes. Trusted PR CI executes this spec with CI=true.
test.skip(!process.env.CI, 'local only — runs in CI workflow only');

/**
 * Requirement #5310: Chrome Workspace capability across Web and App viewports.
 *
 * Covers SC-01 (contextual provider/view binding, hidden when unsupported),
 * SC-02 (instance selection, managed creation validation, external safety),
 * SC-03 (remote <img> capture with zero <iframe>, observe-by-default, fenced input),
 * SC-04 (AI conflict takeover, permission revocation frame clearing),
 * SC-05 (App single AppPageHeader + push stack Instances -> Tabs -> Page at 430/390/375).
 */

async function openWebChrome(page: Page, scenario: string): Promise<void> {
  await page.goto(`/#/fixture/workspace?capability=chrome&chrome=${scenario}`);
  await expect(page.getByTestId('chrome-workspace-web')).toBeVisible();
}

async function openAppChrome(page: Page, scenario: string): Promise<void> {
  await page.goto(`/#/fixture/app?chrome=${scenario}`);
  await page.getByTestId('app-header-workspace').click();
  await page.getByTestId('workspace-tool-chrome').click();
  await expect(page.getByTestId('chrome-app-instances')).toBeVisible();
}

test.describe('Chrome Workspace — Web 1180 (#5310 SC-01..SC-04)', () => {
  test.use({ viewport: { width: 1180, height: 900 } });

  test('hides Chrome when unsupported and shows it when advertised (SC-01)', async ({ page }) => {
    await page.goto('/#/fixture/workspace?capability=files');
    await expect(page.getByTestId('workspace-tool-chrome')).toHaveCount(0);

    await page.goto('/#/fixture/workspace?capability=files&chrome=ready');
    await expect(page.getByTestId('workspace-tool-chrome')).toBeVisible();
  });

  test('renders remote capture without iframe, observes by default, and handles AI conflict takeover (SC-03, SC-04)', async ({
    page,
  }) => {
    await openWebChrome(page, 'conflict');
    await expect(page.getByTestId('chrome-remote-frame-img')).toBeVisible();
    await expect(page.locator('iframe')).toHaveCount(0);
    await expect(page.getByTestId('chrome-viewport-stage')).toHaveAttribute('data-input-allowed', 'false');

    await page.getByTestId('chrome-take-control-btn').click();
    await expect(page.getByTestId('chrome-lease-conflict-banner')).toBeVisible();
    await page.getByTestId('chrome-confirm-takeover-btn').click();
    await expect(page.getByTestId('chrome-viewport-stage')).toHaveAttribute('data-input-allowed', 'true');
  });

  test('enforces external disconnect-only safety (SC-02)', async ({ page }) => {
    await openWebChrome(page, 'external');
    await expect(page.getByTestId('chrome-instance-disconnect-btn')).toBeVisible();
    await expect(page.getByTestId('chrome-instance-stop-btn')).toHaveCount(0);
    await expect(page.getByTestId('chrome-instance-delete-btn')).toHaveCount(0);
  });

  test('clears frame on revocation (SC-04)', async ({ page }) => {
    await openWebChrome(page, 'revoked');
    await expect(page.getByTestId('chrome-revoked-state')).toBeVisible();
    await expect(page.getByTestId('chrome-remote-frame-img')).toHaveCount(0);
  });
});

for (const width of [430, 390, 375]) {
  test.describe(`Chrome Workspace — App ${width}px (#5310 SC-05)`, () => {
    test.use({ viewport: { width, height: 844 } });

    test('uses single AppPageHeader and push stack Instances -> Tabs -> Page', async ({ page }) => {
      await openAppChrome(page, 'ready');
      await expect(page.getByTestId('app-workspace-page-head')).toHaveCount(1);

      await page.getByTestId('chrome-app-instance-chr-managed-1').click();
      await expect(page.getByTestId('chrome-app-tabs')).toBeVisible();

      await page.getByTestId('chrome-app-tab-tab-1').click();
      await expect(page.getByTestId('chrome-app-page')).toBeVisible();
      await expect(page.getByTestId('chrome-remote-frame-img')).toBeVisible();
      await expect(page.locator('iframe')).toHaveCount(0);
    });
  });
}

for (const width of [1180, 1024]) {
  test.describe(`Chrome Remote Auth — Web ${width}px (#5712 SC-06)`, () => {
    test.use({ viewport: { width, height: 900 } });

    test('renders pending approval, persists policy, revokes, and reports local_setup_required', async ({ page }) => {
      await openWebChrome(page, 'auth-pending');
      await expect(page.getByTestId('chrome-auth-panel')).toBeVisible();
      await expect(page.getByTestId('chrome-auth-readiness')).toHaveText('Remote ready');
      await expect(page.getByTestId('chrome-auth-request-req-5712')).toBeVisible();
      await expect(page.getByText('Existing unshared tabs are never listed or exposed here.')).toBeVisible();
      await page.getByTestId('chrome-auth-always-allow-req-5712').click();
      await expect(page.getByTestId('chrome-auth-policy-https://fixture.example')).toBeVisible();
      await page.getByTestId('chrome-auth-revoke-https://fixture.example').click();
      await expect(page.getByTestId('chrome-auth-policy-https://fixture.example')).toHaveCount(0);

      await page.goto('about:blank');
      await openWebChrome(page, 'auth-setup');
      await expect(page.getByTestId('chrome-auth-readiness')).toHaveText('Local setup required');
    });
  });
}

for (const width of [390, 375]) {
  test.describe(`Chrome Remote Auth — App ${width}px (#5712 SC-06)`, () => {
    test.use({ viewport: { width, height: 844 } });

    test('keeps single AppPageHeader, zero overflow, and works for pending/revoke/setup states', async ({ page }) => {
      await openAppChrome(page, 'auth-pending');
      await expect(page.getByTestId('app-workspace-page-head')).toHaveCount(1);
      await page.getByTestId('chrome-app-instance-chr-ext-1').click();
      await expect(page.getByTestId('chrome-auth-panel')).toBeVisible();
      await expect(page.getByTestId('chrome-auth-readiness')).toHaveText('Remote ready');
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
      expect(overflow).toBe(false);
      await page.getByTestId('chrome-auth-always-allow-req-5712').click();
      await expect(page.getByTestId('chrome-auth-policy-https://fixture.example')).toBeVisible();
      await page.getByTestId('chrome-auth-revoke-https://fixture.example').click();
      await expect(page.getByTestId('chrome-auth-policy-https://fixture.example')).toHaveCount(0);

      await page.goto('about:blank');
      await openAppChrome(page, 'auth-setup');
      await page.getByTestId('chrome-app-instance-chr-ext-1').click();
      await expect(page.getByTestId('chrome-auth-readiness')).toHaveText('Local setup required');
    });
  });
}
