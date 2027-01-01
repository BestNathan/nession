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

  test('SC-01 / 5771 SC-08: browse, search, filter by execution type, lineage and empty states', async ({ page }) => {
    await openWebTimers(page);
    await expect(page.getByTestId('timer-row-timer-01')).toContainText(/worker-audit@r3/i);
    await expect(page.getByTestId('timer-status-timer-02')).toContainText(/Pending/i);
    await expect(page.getByTestId('timer-row-timer-03')).toContainText(/review@inst-rev-01/i);
    await expect(page.getByTestId('timer-detail-view')).toHaveCount(0);

    await page.getByTestId('timer-search-input').fill('nonexistent-xyz');
    await expect(page.getByTestId('timer-search-empty')).toBeVisible();
    await page.getByTestId('timer-search-input').fill('');
    await page.getByTestId('timer-filter-select').click();
    await page.getByRole('option', { name: 'Session Submit Execution' }).click();
    await expect(page.getByTestId('timer-row-timer-03')).toBeVisible();
    await expect(page.getByTestId('timer-row-timer-01')).toHaveCount(0);

    await openWebTimers(page, '&timers=empty');
    await expect(page.getByTestId('timer-empty-state')).toBeVisible();
  });

  test('SC-02 / 5771 SC-08: create dialog selects multi-execution type, omits model/account_ref, validates and handles conflict', async ({ page }) => {
    await openWebTimers(page);
    await page.getByTestId('timer-create-button').click();
    const timerDialog = page.getByTestId('timer-dialog');
    await expect(timerDialog).toBeVisible();
    await expect(timerDialog).toHaveAttribute('data-size', 'wide');
    await expect(page.getByTestId('timer-draft-executor-type')).toContainText(/Worker Execution/);

    // Verify viewport gutter, DialogBody horizontal padding, fixed header/footer, and scroll (#5831)
    for (const vp of [{ width: 390, height: 844 }, { width: 844, height: 390 }]) {
      await page.setViewportSize(vp);
      await expect
        .poll(() =>
          timerDialog.evaluate((el) => el.getAnimations().every((a) => a.playState !== 'running')),
        )
        .toBe(true);
      const metrics = await timerDialog.evaluate((el) => {
        const rect = el.getBoundingClientRect();
        const header = el.querySelector('[data-slot="dialog-header"]') as HTMLElement;
        const body = el.querySelector('[data-slot="dialog-body"]') as HTMLElement;
        const footer = el.querySelector('[data-slot="dialog-footer"]') as HTMLElement;
        const bodyStyle = getComputedStyle(body);
        const headerBefore = header.getBoundingClientRect().top;
        const footerBefore = footer.getBoundingClientRect().bottom;
        body.scrollTop = body.scrollHeight;
        return {
          left: rect.left,
          rightGap: window.innerWidth - rect.right,
          top: rect.top,
          bottomGap: window.innerHeight - rect.bottom,
          padLeft: parseFloat(bodyStyle.paddingLeft),
          padRight: parseFloat(bodyStyle.paddingRight),
          scrollHeight: body.scrollHeight,
          clientHeight: body.clientHeight,
          scrollTop: body.scrollTop,
          headerDelta: Math.abs(header.getBoundingClientRect().top - headerBefore),
          footerDelta: Math.abs(footer.getBoundingClientRect().bottom - footerBefore),
        };
      });
      expect(metrics.left).toBeGreaterThanOrEqual(15);
      expect(metrics.rightGap).toBeGreaterThanOrEqual(15);
      expect(metrics.top).toBeGreaterThanOrEqual(15);
      expect(metrics.bottomGap).toBeGreaterThanOrEqual(15);
      expect(metrics.padLeft).toBeGreaterThanOrEqual(16);
      expect(metrics.padRight).toBeGreaterThanOrEqual(16);
      expect(metrics.headerDelta).toBeLessThanOrEqual(1);
      expect(metrics.footerDelta).toBeLessThanOrEqual(1);
      if (metrics.scrollHeight > metrics.clientHeight + 1) {
        expect(metrics.scrollTop).toBeGreaterThan(0);
      }
    }
    await page.setViewportSize({ width: 1180, height: 900 });
    await expect(page.getByTestId('timer-draft-model')).toHaveCount(0);
    await expect(page.getByTestId('timer-draft-sandbox')).toHaveCount(0);

    await page.getByTestId('timer-draft-version-mode').click();
    await page.getByRole('option', { name: /pinned/i }).click();
    await expect(page.getByTestId('timer-draft-pinned-revision')).toBeVisible();

    await page.getByTestId('timer-draft-executor-type').click();
    await page.getByRole('option', { name: /Session Submit Execution/i }).click();
    await expect(page.getByTestId('timer-placement-preview')).toContainText(/SessionAffinity/i);

    await page.getByTestId('timer-draft-name').fill('Review Ping');
    await page.getByTestId('timer-draft-time').fill('99:99');
    await page.getByTestId('timer-form-submit').click();
    await expect(page.getByTestId('timer-form-error')).toContainText(/HH:MM/);
    await expect(page.getByTestId('timer-draft-name')).toHaveValue('Review Ping');

    await page.getByTestId('timer-draft-time').fill('10:30');
    await page.getByTestId('timer-draft-target-session').fill('review');
    await page.getByTestId('timer-draft-target-instance').fill('inst-rev-01');
    await page.getByTestId('timer-draft-prompt').fill('Inspect repo read-only');
    await page.getByTestId('timer-form-submit').click();
    await expect(page.getByTestId('timer-detail-view')).toBeVisible();

    await openWebTimers(page, '&timers=conflict');
    await page.getByTestId('timer-row-timer-01').click();
    await page.getByTestId('timer-edit-button').click();
    await page.getByTestId('timer-form-submit').click();
    await expect(page.getByTestId('timer-form-error')).toContainText(/Revision conflict/i);
  });

  test('SC-03: run history shows lineage, scheduled/unknown badges, cancel and keep session', async ({ page }) => {
    await openWebTimers(page);
    await page.getByTestId('timer-row-timer-01').click();
    await expect(page.getByTestId('timer-diagnostics')).toBeVisible();
    await page.getByTestId('timer-tab-runs').click();
    await expect(page.getByTestId('timer-run-card-run-9102')).toContainText(/rt-9102/i);
    await expect(page.getByTestId('timer-run-card-run-9103')).toContainText(/scheduled/i);
    await expect(page.getByTestId('timer-run-card-run-8811')).toContainText(/possible external effect/i);

    await page.getByTestId('timer-cancel-run-run-9102').click();
    await expect(page.getByTestId('timer-run-card-run-9102')).toContainText(/cancelled/i);

    await page.getByTestId('timer-keep-session-run-8811').click();
    await expect(page.getByTestId('timer-run-card-run-8811')).toContainText(/detached_keep_session/i);
  });

  test('5773 SC-06/SC-07: Run Detail timeline, on-demand log, offline 3-line summary, and pruned_locally', async ({ page }) => {
    await openWebTimers(page);
    await page.getByTestId('timer-row-timer-01').click();
    await page.getByTestId('timer-tab-runs').click();

    await page.getByTestId('timer-run-card-run-9100').click();
    await expect(page.getByTestId('timer-run-timeline-panel')).toBeVisible();
    await expect(page.getByTestId('timer-run-quiet-terminal-chip')).toContainText(/quiet_terminal/i);
    await expect(page.getByTestId('timer-run-view-conversation')).toBeVisible();

    await page.getByTestId('timer-run-tab-log').click();
    await expect(page.getByTestId('timer-run-log-lines')).toContainText(/\[REDACTED\]/);
    await page.getByTestId('timer-run-log-level-filter').click();
    await page.getByRole('option', { name: 'Error' }).click();
    await expect(page.getByTestId('timer-run-log-lines')).toContainText(/Transient retry warning/);

    await page.getByTestId('timer-run-detail-back').click();
    await page.getByTestId('timer-run-card-run-9099').click();
    await expect(page.getByTestId('timer-run-timeline-unavailable')).toContainText(/pruned_locally/i);

    await page.getByTestId('timer-run-detail-back').click();
    await page.getByTestId('timer-detail-back').click();
    await page.getByTestId('timer-row-timer-02').click();
    await page.getByTestId('timer-tab-runs').click();
    await page.getByTestId('timer-run-card-run-8201').click();
    await expect(page.getByTestId('timer-run-failure-summary')).toContainText(/provider enter refused/i);
    await expect(page.getByTestId('timer-run-timeline-unavailable')).toContainText(/agent_offline/i);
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
  test('SC-04 / 5675 SC-07 / 5771 SC-08: single App header/back, full-page form, and responsive round-trip', async ({ page }) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await openAppTimers(page);
    await page.getByTestId('timer-row-timer-01').click();
    await expect(page.getByTestId('timer-detail-view')).toBeVisible();
    await page.getByTestId('timer-tab-runs').click();
    await page.getByTestId('timer-run-card-run-9102').click();
    await expect(page.getByTestId('timer-run-detail-view')).toBeVisible();
    await expect(page.getByTestId('timer-run-detail-back')).toHaveCount(0);
    await page.getByTestId('app-page-back').click();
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
