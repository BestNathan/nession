// e2e/tests/browser/timer-workspace.spec.ts
import { expect, test, type Page } from '@playwright/test';

// Local runs are forbidden: the webServer stack compiles and runs
// nession-server/agent (which operate tmux), and globalSetup executes
// `tmux kill-server` — disturbs the developer's local tmux. CI-only:
// .github/workflows/e2e.yml sets CI=true.
test.skip(!process.env.CI, 'local only — runs in CI workflow only');

async function openWebTimers(page: Page, query = ''): Promise<void> {
  await page.goto(`/#/fixture/workspace?capability=timers${query}`);
  await expect(page.getByTestId('timers-workspace')).toBeVisible();
}

async function openAppTimers(page: Page, query = ''): Promise<void> {
  await page.goto(`/#/fixture/app${query}`);
  await page.getByTestId('app-header-workspace').click();
  await page.getByTestId('workspace-tool-timers').click();
  await expect(page.getByTestId('timers-workspace')).toBeVisible();
}

test.describe('Web 1180', () => {
  test.use({ viewport: { width: 1180, height: 900 } });

  test('SC-01: browse, search, filter, empty states and detail depth', async ({ page }) => {
    await openWebTimers(page);
    await expect(page.getByTestId('timer-row-timer-01')).toBeVisible();
    await expect(page.getByTestId('timer-status-timer-02')).toContainText(/Pending/i);
    await expect(page.getByTestId('timer-detail-view')).toHaveCount(0);

    await page.getByTestId('timer-search-input').fill('nonexistent-xyz');
    await expect(page.getByTestId('timer-search-empty')).toBeVisible();
    await page.getByTestId('timer-search-input').fill('');
    await page.getByTestId('timer-filter-select').selectOption('new_session');
    await expect(page.getByTestId('timer-row-timer-02')).toBeVisible();
    await expect(page.getByTestId('timer-row-timer-01')).toHaveCount(0);

    await openWebTimers(page, '&timers=empty');
    await expect(page.getByTestId('timer-empty-state')).toBeVisible();
  });

  test('SC-02: create dialog locks session v1, validates draft, disables agy sandbox, and handles conflict', async ({ page }) => {
    await openWebTimers(page);
    await page.getByTestId('timer-create-button').click();
    await expect(page.getByTestId('timer-dialog')).toBeVisible();
    await expect(page.getByTestId('timer-draft-executor')).toBeDisabled();
    await expect(page.getByTestId('timer-draft-sandbox')).toBeEnabled();

    await page.getByTestId('timer-draft-provider').selectOption('agy');
    await expect(page.getByTestId('timer-draft-sandbox')).toBeDisabled();

    await page.getByTestId('timer-draft-name').fill('Offline Audit');
    await page.getByTestId('timer-draft-time').fill('99:99');
    await page.getByTestId('timer-form-submit').click();
    await expect(page.getByTestId('timer-form-error')).toContainText(/HH:MM/);
    await expect(page.getByTestId('timer-draft-name')).toHaveValue('Offline Audit');

    await page.getByTestId('timer-draft-time').fill('10:30');
    await page.getByTestId('timer-draft-project-id').fill('proj-demo');
    await page.getByTestId('timer-draft-prompt').fill('Inspect repo read-only');
    await page.getByTestId('timer-form-submit').click();
    await expect(page.getByTestId('timer-detail-view')).toBeVisible();

    await openWebTimers(page, '&timers=conflict');
    await page.getByTestId('timer-row-timer-01').click();
    await page.getByTestId('timer-edit-button').click();
    await page.getByTestId('timer-form-submit').click();
    await expect(page.getByTestId('timer-form-error')).toContainText(/Revision conflict/i);
  });

  test('SC-03: run history separates outcome vs business result, cancel, keep session and diagnostics', async ({ page }) => {
    await openWebTimers(page);
    await page.getByTestId('timer-row-timer-01').click();
    await expect(page.getByTestId('timer-diagnostics')).toBeVisible();
    await page.getByTestId('timer-tab-runs').click();
    await expect(page.getByTestId('timer-run-card-run-9102')).toBeVisible();
    await expect(page.getByTestId('timer-run-card-run-8811')).toContainText(/possible external effect/i);

    await page.getByTestId('timer-cancel-run-run-9102').click();
    await expect(page.getByTestId('timer-run-card-run-9102')).toContainText(/cancelled/i);

    await page.getByTestId('timer-keep-session-run-8811').click();
    await expect(page.getByTestId('timer-run-card-run-8811')).toContainText(/detached_keep_session/i);
  });
});

test.describe('Web 1024', () => {
  test.use({ viewport: { width: 1024, height: 800 } });

  test('SC-04: compact Web remains navigable with detail and diagnostics', async ({ page }) => {
    await openWebTimers(page);
    await page.getByTestId('timer-row-timer-01').click();
    await expect(page.getByTestId('timer-detail-view')).toBeVisible();
    await page.getByTestId('timer-tab-runs').click();
    await expect(page.getByTestId('timer-runs-panel')).toBeVisible();
  });
});

test.describe('App 390 / 375 and Web->App->Web round-trip', () => {
  test('SC-04 / 5675 SC-07: single App header/back, full-page form, and responsive round-trip', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openAppTimers(page);
    await page.getByTestId('timer-row-timer-01').click();
    await expect(page.getByTestId('timer-detail-view')).toBeVisible();
    await page.getByTestId('timer-edit-button').click();
    await expect(page.getByTestId('timer-dialog')).toHaveCount(0);
    await expect(page.getByTestId('timer-form-footer')).toBeVisible();

    await page.setViewportSize({ width: 375, height: 812 });
    await expect(page.getByTestId('timer-form')).toBeVisible();

    await page.setViewportSize({ width: 1180, height: 900 });
    await openWebTimers(page);
    await expect(page.getByTestId('timer-row-timer-01')).toBeVisible();
  });
});
