// #5658 — Project Sidebar multi-select status filtering and persistent Needs attention section.
import { expect, test, type Page } from '@playwright/test';
import {
  freezeFixtureClock,
  waitForFixtureTerminal,
} from '../../helpers/fixtureVisual';

const WEB_FIXTURE =
  '/#/fixture?projects=canonical&sessionProject=sidebar&sessionAttention=canonical';
const APP_FIXTURE =
  '/#/fixture/app?projects=canonical&sessionProject=sidebar&sessionAttention=canonical';

async function assertNonModalPopoverGeometry(
  page: Page,
  viewport: { width: number; height: number },
) {
  const panel = page.getByTestId('session-list-filters-panel');
  await expect(panel).toBeVisible();
  const box = await panel.boundingBox();
  expect(box).not.toBeNull();
  expect(Math.round(box!.width)).toBeLessThanOrEqual(280);
  expect(Math.round(box!.width)).toBeGreaterThanOrEqual(240);
  expect(Math.round(box!.height)).toBeLessThanOrEqual(360);
  expect(box!.x).toBeGreaterThanOrEqual(0);
  expect(box!.y).toBeGreaterThanOrEqual(0);
  expect(box!.x + box!.width).toBeLessThanOrEqual(viewport.width + 1);
  expect(box!.y + box!.height).toBeLessThanOrEqual(viewport.height + 1);

  // Non-modal contract: no scrim/backdrop and background regions never become inert.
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
  test(`Web Sidebar multi-select popover, independent Needs attention queue, rail shortcut and lifecycle at ${viewport.width}px`, async ({
    page,
  }) => {
    await freezeFixtureClock(page);
    await page.setViewportSize(viewport);
    await page.goto(WEB_FIXTURE);
    await waitForFixtureTerminal(page);

    // 1. Needs attention orders Urgent -> longest waiting -> deterministic ID tie-break,
    //    aggregates multiple open requests per Session, and projects offline execution as Unknown.
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');
    const attentionIds = await page
      .getByTestId('attention-session-row')
      .evaluateAll((rows) =>
        rows.map((r) => r.getAttribute('data-attention-session-id')),
      );
    expect(attentionIds).toEqual([
      'devbox-01:fix-terminal-reconnect',
      'sg-prod:prod-shell',
      'macbook:review-pr-561',
    ]);
    await expect(
      page.locator(
        '[data-attention-session-id="devbox-01:fix-terminal-reconnect"]',
      ),
    ).toContainText('2 requests');
    await expect(
      page.locator('[data-attention-session-id="sg-prod:prod-shell"]'),
    ).toContainText('Unknown · Offline');

    // Project distinct-Session attention count badge (3 distinct Sessions, not 4 raw requests).
    await page.getByTestId('sidebar-projects-toggle').click();
    await expect(page.getByTestId('projects-attention-total')).toContainText('3');

    // 2. Anchored non-modal 280x360 Filters Popover: OR within dimension, AND across dimensions,
    //    leaving Needs attention completely unaffected.
    const filtersTrigger = page.getByTestId('session-list-filters');
    await filtersTrigger.click();
    await assertNonModalPopoverGeometry(page, viewport);

    const panel = page.getByTestId('session-list-filters-panel');
    await panel.getByRole('button', { name: 'Running', exact: true }).click();
    await panel.getByRole('button', { name: 'Completed', exact: true }).click();
    await expect(panel.getByTestId('session-filters-matching')).toHaveText(
      '2 matching',
    );
    await panel.getByRole('button', { name: 'Codex', exact: true }).click();
    await expect(panel.getByTestId('session-filters-matching')).toHaveText(
      '1 matching',
    );
    await expect(page.getByTestId('session-item-row')).toHaveCount(1);
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');

    // Escape dismisses popover and returns focus to Filters trigger without discarding filters.
    await page.keyboard.press('Escape');
    await expect(panel).toHaveCount(0);
    await expect(filtersTrigger).toBeFocused();
    await expect(page.getByTestId('session-list-filters-count')).toHaveText('3');

    // Outside click and Sidebar scroll also dismiss the non-modal popover cleanly.
    await filtersTrigger.click();
    await expect(panel).toBeVisible();
    await page
      .getByTestId('sidebar')
      .locator('[data-slot="scroll-area-viewport"]')
      .first()
      .evaluate((el) => {
        el.dispatchEvent(new Event('scroll', { bubbles: true }));
      });
    await expect(panel).toHaveCount(0);

    // Per-Project filter persistence across Project scope switches and reloads.
    await page.getByTestId('sidebar-project-scope').getByRole('combobox').click();
    await page.getByRole('option', { name: 'Ops notes', exact: true }).click();
    await expect(page.getByTestId('session-list-filters-count')).toHaveCount(0);
    await expect(page.getByTestId('needs-attention-count')).toHaveText('0');

    await page.getByTestId('sidebar-project-scope').getByRole('combobox').click();
    await page.getByRole('option', { name: 'All projects', exact: true }).click();
    await expect(page.getByTestId('session-list-filters-count')).toHaveText('3');
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');

    // Clear all resets ordinary filters.
    await filtersTrigger.click();
    await panel.getByTestId('session-filters-clear').click();
    await panel.getByTestId('session-filters-done').click();
    await expect(page.getByTestId('session-item-row')).toHaveCount(3);

    // Unified SessionItem activity projection matches canonical executionBySession (#5807).
    await expect(
      page.locator('[data-session-row="devbox-01:staging-deploy"]'),
    ).toHaveAttribute('data-activity', 'working');
    await expect(
      page.locator('[data-session-row="devbox-01:design-system"]'),
    ).toHaveAttribute('data-activity', 'idle');
    await expect(
      page.locator('[data-session-row="macbook:dotfiles"]'),
    ).toHaveAttribute('data-activity', 'idle');
    await expect(
      page
        .locator('[data-session-row="devbox-01:design-system"]')
        .locator('[data-testid="session-item-activity"] svg'),
    ).not.toHaveClass(/animate-spin/);
    await expect(
      page
        .locator('[data-session-row="macbook:dotfiles"]')
        .locator('[data-testid="session-item-activity"] svg'),
    ).not.toHaveClass(/animate-spin/);

    // 3. Collapsing Needs attention preserves live count; collapsing Web Sidebar to 56px rail
    //    exposes `! 3` attention shortcut that re-expands and focuses Needs attention.
    await page.getByTestId('needs-attention-toggle').click();
    await expect(page.getByTestId('needs-attention-list')).toHaveCount(0);
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');

    await page.getByTestId('sidebar-collapse').click();
    const railAttention = page.getByTestId('sidebar-rail-attention');
    await expect(railAttention).toBeVisible();
    await expect(railAttention).toHaveAccessibleName('Needs attention (3)');
    await railAttention.click();
    await expect(page.getByTestId('needs-attention-list')).toBeVisible();
    await expect(page.getByTestId('needs-attention-toggle')).toBeFocused();

    // 4. Mounted Terminal stability, Acknowledge vs authoritative source resolution,
    //    and disconnect/reconnect stale retention.
    const terminal = page.getByTestId('terminal-surface');
    await terminal.evaluate((el) => {
      (el as HTMLElement).dataset.attentionMarker = 'mounted';
    });

    await page.getByTestId('attention-ack-perm-1').click();
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');
    await expect(page.getByTestId('session-attention-context')).toContainText(
      'Acknowledged · still pending',
    );

    // Simulate stream disconnect -> open queue stays retained with stale/degraded notice!
    await page.evaluate(() => {
      window.nessionFixtureSessionAttention?.setStreamStale(true);
    });
    await expect(page.getByTestId('needs-attention-stale')).toBeVisible();
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');
    await page.evaluate(() => {
      window.nessionFixtureSessionAttention?.setStreamStale(false);
    });
    await expect(page.getByTestId('needs-attention-stale')).toHaveCount(0);

    // Resolving 1 of 2 requests leaves Session in Needs attention; resolving 2nd removes it.
    await page.evaluate(() => {
      window.nessionFixtureSessionAttention?.resolveRequest(
        'devbox-01:fix-terminal-reconnect',
        'perm-1',
      );
    });
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');
    await page.evaluate(() => {
      window.nessionFixtureSessionAttention?.resolveRequest(
        'devbox-01:fix-terminal-reconnect',
        'input-2',
      );
    });
    await expect(page.getByTestId('needs-attention-count')).toHaveText('2');
    expect(
      await terminal.evaluate(
        (el) => (el as HTMLElement).dataset.attentionMarker,
      ),
    ).toBe('mounted');
  });
}

for (const viewport of [
  { width: 390, height: 844 },
  { width: 375, height: 812 },
]) {
  test(`App Sessions layer non-modal Filters Popover, >=44px touch targets and single-Back attention navigation at ${viewport.width}px`, async ({
    page,
  }) => {
    await freezeFixtureClock(page);
    await page.setViewportSize(viewport);
    await page.goto(APP_FIXTURE);
    await waitForFixtureTerminal(page);

    await page.getByTestId('app-header-sessions').first().click();
    await expect(page.getByTestId('app-layer-sessions')).toBeInViewport();
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');

    // Touch target >= 44px on Needs attention toggle, attention row and Filters trigger.
    for (const locator of [
      page.getByTestId('needs-attention-toggle'),
      page.getByTestId('attention-session-row').first(),
      page.getByTestId('session-list-filters'),
    ]) {
      const box = await locator.boundingBox();
      expect(box).not.toBeNull();
      expect(Math.round(box!.height)).toBeGreaterThanOrEqual(44);
    }

    // Open Bottom Sheet filters on App (#5670) and verify bounds + multi-select filtering.
    await page.getByTestId('session-list-filters').click();
    const panel = page.getByTestId('session-list-filters-panel');
    await expect(panel).toBeVisible();
    const sheetBox = await panel.boundingBox();
    expect(sheetBox).not.toBeNull();
    expect(Math.round(sheetBox!.width)).toBeGreaterThanOrEqual(viewport.width - 2);
    expect(Math.round(sheetBox!.y + sheetBox!.height)).toBeGreaterThanOrEqual(
      viewport.height - 2,
    );
    await panel.getByRole('button', { name: 'Completed', exact: true }).click();
    await expect(panel.getByTestId('session-filters-matching')).toHaveText(
      '1 matching',
    );
    await panel.getByTestId('session-filters-done').click();
    await expect(panel).toHaveCount(0);
    await expect(page.getByTestId('session-list-filter-chip')).toContainText(
      'Completed',
    );
    await expect(page.getByTestId('needs-attention-count')).toHaveText('3');

    // Tapping an attention row transitions to the Session work surface with a single Back header.
    await page
      .locator('[data-attention-session-id="macbook:review-pr-561"]')
      .click();
    await expect(page.getByTestId('app-layer-terminal')).toBeInViewport();
    await expect(page.getByTestId('session-attention-context')).toContainText(
      'Release approval',
    );
    await expect(page.getByTestId('app-header-sessions')).toHaveCount(1);
    expect(
      await page.evaluate(
        () => document.documentElement.scrollWidth - window.innerWidth,
      ),
    ).toBeLessThanOrEqual(1);
  });
}
