// #5660 — Agent lifecycle management and server-fenced registry removal.
import { expect, test, type Page } from '@playwright/test';
import {
  freezeFixtureClock,
  waitForFixtureTerminal,
} from '../../helpers/fixtureVisual';

const WEB_FIXTURE =
  '/#/fixture?agentLifecycle=canonical&sessionAttention=canonical';
const APP_FIXTURE =
  '/#/fixture/app?agentLifecycle=canonical&sessionAttention=canonical';

async function assertNonModal(page: Page) {
  const backgroundInert = await page.evaluate(() => {
    const regions = document.querySelectorAll(
      '[data-testid="sidebar"], [data-testid="app-sessions-surface"], main',
    );
    return Array.from(regions).some((el) => (el as HTMLElement).inert);
  });
  expect(backgroundInert).toBe(false);
}

for (const viewport of [
  { width: 1180, height: 800 },
  { width: 1024, height: 768 },
]) {
  test(`Web Agent lifecycle menu, details, blockers and removal at ${viewport.width}px`, async ({
    page,
  }) => {
    await freezeFixtureClock(page);
    await page.setViewportSize(viewport);
    await page.goto(WEB_FIXTURE);
    await waitForFixtureTerminal(page);

    // Mark mounted terminal DOM node to prove Details / Back preserves it.
    const terminal = page.locator('[data-testid="fixture-terminal"]').first();
    await terminal.evaluate((el) => {
      (el as HTMLElement).dataset.lifecycleMarker = 'mounted';
    });

    await page.getByTestId('sidebar-agents-entry').click();
    await expect(page.getByTestId('sidebar-agents')).toBeVisible();

    // 1. Online agent: non-modal menu, Remove disabled with reason, Escape restores focus.
    const devboxTrigger = page.getByTestId('agent-row-menu-trigger-devbox-01');
    await devboxTrigger.click();
    const onlineMenu = page.getByTestId('agent-row-menu');
    await expect(onlineMenu).toBeVisible();
    await assertNonModal(page);
    await expect(onlineMenu.getByTestId('agent-menu-remove')).toBeDisabled();
    await expect(onlineMenu).toContainText('Online agents cannot be removed');
    await page.keyboard.press('Escape');
    await expect(onlineMenu).toHaveCount(0);
    await expect(devboxTrigger).toBeFocused();

    // 2. Stale/degraded agent: Remove disabled, Details shows stale notice & Unavailable metrics.
    const staleTrigger = page.getByTestId('agent-row-menu-trigger-macbook-pro');
    await staleTrigger.click();
    const staleMenu = page.getByTestId('agent-row-menu');
    await expect(staleMenu.getByTestId('agent-menu-remove')).toBeDisabled();
    await expect(staleMenu).toContainText('unknown/stale');
    await staleMenu.getByTestId('agent-menu-details').click();
    await expect(page.getByTestId('agent-row-menu')).toHaveCount(0);

    await expect(page.getByTestId('web-agent-detail')).toBeVisible();
    await expect(page.getByTestId('agent-detail-title')).toHaveText('macbook-pro');
    await expect(page.getByTestId('stale-snapshot-notice')).toBeVisible();
    await expect(page.getByTestId('metrics-status')).toHaveText('Unavailable');
    await expect(page.getByTestId('metrics-status')).not.toContainText('0%');

    // Back leaves the mounted terminal untouched.
    await page.getByTestId('agent-detail-back').click();
    await expect(page.getByTestId('web-agent-detail')).toHaveCount(0);
    expect(
      await terminal.evaluate(
        (el) => (el as HTMLElement).dataset.lifecycleMarker,
      ),
    ).toBe('mounted');

    // 3. View sessions filters ordinary Sessions by Agent without hiding Needs attention (#5658).
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');
    await staleTrigger.click();
    await page.getByTestId('agent-menu-view-sessions').click();
    await expect(page.getByTestId('agent-row-menu')).toHaveCount(0);
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');
    await expect(page.getByTestId('session-filter-clear')).toBeVisible();
    await page.getByTestId('session-filter-clear').click();

    // 4. Offline blocked agent: server-owned blockers incl. redacted entry keep confirm disabled.
    await page.getByTestId('agent-row-menu-trigger-gpu-remote-03').click();
    await page.getByTestId('agent-menu-remove').click();
    await expect(page.getByTestId('agent-row-menu')).toHaveCount(0);
    const blockerList = page.getByTestId('removal-blocker-list');
    await expect(blockerList).toBeVisible();
    await expect(blockerList.locator('li')).toHaveCount(4);
    await expect(blockerList).toContainText(
      'Restricted timer assignment (redacted)',
    );
    await expect(page.getByTestId('btn-confirm-remove')).toBeDisabled();
    await page.getByTestId('agent-detail-back').click();

    // 5. Offline removable agent: safe Cancel, then Confirm removes and shows tombstone summary.
    await page.getByTestId('agent-row-menu-trigger-retired-box').click();
    await page.getByTestId('agent-menu-remove').click();
    await expect(page.getByTestId('agent-row-menu')).toHaveCount(0);
    const confirmBtn = page.getByTestId('btn-confirm-remove');
    await expect(confirmBtn).toBeEnabled();
    await page.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(page.getByTestId('agent-removal-panel')).toHaveCount(0);
    await expect(page.getByTestId('sidebar-agent-retired-box')).toBeVisible();

    await page.getByTestId('agent-detail-remove').click();
    await expect(confirmBtn).toBeEnabled();
    await confirmBtn.click();
    await expect(page.getByTestId('removal-committed-banner')).toContainText(
      'retired-box removed from the Server registry',
    );
    await expect(page.getByTestId('sidebar-agent-retired-box')).toHaveCount(0);
    expect(
      await page.evaluate(
        () => document.documentElement.scrollWidth - window.innerWidth,
      ),
    ).toBeLessThanOrEqual(1);
  });
}

for (const viewport of [
  { width: 390, height: 844 },
  { width: 375, height: 812 },
]) {
  test(`App Agent lifecycle single-header details, blockers and removal at ${viewport.width}px`, async ({
    page,
  }) => {
    await freezeFixtureClock(page);
    await page.setViewportSize(viewport);
    await page.goto(APP_FIXTURE);
    await waitForFixtureTerminal(page);

    await page.getByTestId('app-header-sessions').first().click();
    await expect(page.getByTestId('app-layer-sessions')).toBeInViewport();

    await page.getByTestId('app-agents-disclosure').click();
    await expect(page.getByTestId('sidebar-agents')).toBeVisible();

    const trigger = page.getByTestId('agent-row-menu-trigger-retired-box');
    const triggerBox = await trigger.boundingBox();
    expect(triggerBox).not.toBeNull();
    expect(Math.round(triggerBox!.height)).toBeGreaterThanOrEqual(44);

    // Details opens pushed single-header view inside Sessions layer.
    await trigger.click();
    await assertNonModal(page);
    await page.getByTestId('agent-menu-details').click();
    await expect(page.getByTestId('agent-row-menu')).toHaveCount(0);
    await expect(page.getByTestId('app-agent-detail')).toBeVisible();
    await expect(page.getByTestId('app-agent-detail').locator('header')).toHaveCount(1);
    await expect(page.getByTestId('stale-snapshot-notice')).toBeVisible();
    await expect(page.getByTestId('metrics-status')).toHaveText('Unavailable');

    // Confirm removal converges App Agents list and displays tombstone banner.
    await page.getByTestId('agent-detail-remove').click();
    const confirmBtn = page.getByTestId('btn-confirm-remove');
    await expect(confirmBtn).toBeEnabled();
    await confirmBtn.click();
    await expect(page.getByTestId('removal-committed-banner')).toContainText(
      'retired-box removed from the Server registry',
    );

    // Return to Sessions layer cleanly.
    await page.getByTestId('app-agent-detail').getByTestId('app-page-back').click();
    await expect(page.getByTestId('app-agent-detail')).toHaveCount(0);
    await expect(page.getByTestId('sidebar-agent-retired-box')).toHaveCount(0);
    expect(
      await page.evaluate(
        () => document.documentElement.scrollWidth - window.innerWidth,
      ),
    ).toBeLessThanOrEqual(1);
  });
}
