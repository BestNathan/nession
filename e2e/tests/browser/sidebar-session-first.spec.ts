// #2851 — the Session-first Web sidebar.
//
// The fixture is the real Web composition with deterministic data. These tests
// measure the shipped geometry and drive the interactions the Requirement calls
// out: search/select/filter, the overflow actions, full tuck-away with the
// Terminal still mounted, the explicit narrow-Web drawer, and the separation
// between Agent context and Server status.
import { expect, test, type Page } from '@playwright/test';
import {
  freezeFixtureClock,
  gotoFixtureApp,
  gotoFixtureShell,
  waitForFixtureTerminal,
} from '../../helpers/fixtureVisual';

async function openSidebarFixture(
  page: Page,
  viewport: { width: number; height: number } = { width: 1440, height: 900 },
  search = '',
): Promise<void> {
  await freezeFixtureClock(page);
  await page.setViewportSize(viewport);
  await page.goto(`/#/fixture${search}`);
  await expect(page.getByTestId('session-item-row').first()).toBeVisible();
}

async function sidebarMetrics(page: Page) {
  return page.evaluate(() => {
    const rect = (selector: string) => {
      const element = document.querySelector(selector);
      if (!element) return null;
      const box = element.getBoundingClientRect();
      return { x: box.x, y: box.y, width: box.width, height: box.height };
    };
    const style = (selector: string, properties: string[]) => {
      const element = document.querySelector(selector);
      if (!element) return null;
      const computed = getComputedStyle(element);
      return Object.fromEntries(properties.map((property) => [property, computed.getPropertyValue(property)]));
    };
    const row = document.querySelector('[data-testid="session-item-row"]');
    return {
      column: rect('[data-testid="sidebar-column"]'),
      topActions: rect('[data-testid="sidebar-top-actions"]'),
      collapse: rect('[data-testid="sidebar-collapse"]'),
      create: rect('[data-testid="create-session"]'),
      search: rect('[data-testid="session-list-header"] input'),
      title: style('[data-testid="session-item-title"]', ['font-size', 'font-weight', 'line-height']),
      meta: style('[data-testid="session-item-meta"]', ['font-size', 'font-weight', 'line-height']),
      row: row
        ? {
            radius: getComputedStyle(row).borderRadius,
            padTop: getComputedStyle(row).paddingTop,
            padBottom: getComputedStyle(row).paddingBottom,
          }
        : null,
      statusDot: rect('[data-testid="sidebar-server-dot"]'),
      selected: document.querySelectorAll('[data-testid="session-item-row"][data-selected="true"]').length,
      agentsVisible: Boolean(document.querySelector('[data-testid="sidebar-agents"]')),
      overflow: document.documentElement.scrollWidth - window.innerWidth,
    };
  });
}

for (const viewport of [
  { width: 1280, height: 800 },
  { width: 1440, height: 900 },
]) {
  test(`Session-first composition and metrics at ${viewport.width}`, async ({ page }) => {
    await openSidebarFixture(page, viewport);
    const metrics = await sidebarMetrics(page);

    expect(metrics.column?.width).toBe(246);
    expect(metrics.topActions?.height).toBe(52);
    expect(metrics.collapse).toMatchObject({ width: 36, height: 36 });
    expect(metrics.create?.height).toBe(36);
    expect(metrics.search).toBeNull();
    await page.getByTestId('sidebar-search-toggle').click();
    await expect(page.getByRole('textbox', { name: 'Search sessions' })).toBeFocused();
    expect((await sidebarMetrics(page)).search?.height).toBe(36);
    await page.getByTestId('sidebar-search-toggle').click();
    expect(metrics.title).toEqual({
      'font-size': '14px',
      'font-weight': '550',
      'line-height': '18.2px',
    });
    expect(metrics.meta).toEqual({
      'font-size': '11.5px',
      'font-weight': '475',
      'line-height': '14.95px',
    });
    expect(metrics.row).toEqual({ radius: '7px', padTop: '0px', padBottom: '0px' });
    expect(metrics.statusDot).toMatchObject({ width: 5, height: 5 });
    expect(metrics.selected).toBe(1);
    expect(metrics.agentsVisible).toBe(false);
    expect(metrics.overflow).toBeLessThanOrEqual(1);

    // The top begins with the shell toggle and explicit creation, and the
    // Agent roster is not above the Session list.
    await expect(page.getByTestId('sidebar-top-actions').getByTestId('create-session')).toBeVisible();
    await expect(page.getByTestId('sidebar-top-actions').getByTestId('sidebar-collapse')).toBeVisible();
    await expect(page.getByTestId('sidebar-agents-entry')).toBeVisible();
    await expect(page.getByTestId('sidebar-agents')).toHaveCount(0);
    await expect(page.getByTestId('sidebar-session-count')).toHaveText('6');
    await expect(page.getByTestId('session-group-label')).toHaveText([
      'Today',
      'Previous 7 days',
      'Older',
    ]);
    await expect(page.getByTestId('create-session')).toBeEnabled();
  });
}

test('search, selection, actions and empty states are operable (#2851 SC-02)', async ({ page }) => {
  await openSidebarFixture(page, { width: 1440, height: 900 }, '?sessionMetadata=normal');

  await page.getByTestId('sidebar-search-toggle').click();
  const search = page.getByRole('textbox', { name: 'Search sessions' });
  await search.fill('design');
  await expect(page.getByTestId('session-item-row')).toHaveCount(1);
  await expect(page.getByTestId('session-item-title')).toHaveText('Design system audit');

  await search.fill('no-such-session');
  await expect(page.getByTestId('session-search-miss')).toContainText('No sessions match “no-such-session”');
  await page.getByTestId('session-search-clear').click();
  await expect(page.getByTestId('session-item-row')).toHaveCount(6);

  await page.getByTestId('session-list-filters').click();
  await page.getByTestId('session-list-filters-panel').getByRole('button', { name: 'Offline', exact: true }).click();
  await page.getByTestId('session-filters-done').click();
  await expect(page.getByTestId('session-list-filter-chip')).toContainText('Offline');
  await expect(page.getByTestId('session-item-row')).toHaveCount(1);
  await expect(page.getByTestId('session-item-row')).toContainText('prod-shell');
  await page.getByTestId('session-list-filter-chip').click();
  await expect(page.getByTestId('session-item-row')).toHaveCount(6);

  await page.getByTestId('session-item-devbox-01:fix-terminal-reconnect').click();
  const selected = page.locator('[data-testid="session-item-row"][data-selected="true"]');
  await expect(selected).toHaveCount(1);
  await expect(selected.getByTestId('session-item-title')).toHaveText('Terminal reconnect reliability');
  await expect(page.getByTestId('session-item-devbox-01:fix-terminal-reconnect')).toHaveAttribute('aria-current', 'true');

  // The same four-action menu opens on a non-selected row. Opening it, and
  // viewing that Session's details, must not move the current selection.
  await page.getByTestId('session-item-devbox-01:design-system').hover();
  await page.getByTestId('session-actions-devbox-01:design-system').click();
  await expect(page.getByRole('menu')).toBeVisible();
  await expect(page.getByRole('menuitem').filter({ hasText: 'Session details' })).toBeVisible();
  await expect(page.getByRole('menuitem').filter({ hasText: 'Edit details' })).toBeVisible();
  await expect(page.getByRole('menuitem').filter({ hasText: 'Attach settings' })).toBeVisible();
  await expect(page.getByRole('menuitem').filter({ hasText: 'Kill session' })).toBeVisible();
  await page.getByTestId('session-actions-details-devbox-01:design-system').click();
  const detailsDialog = page.getByTestId('session-details-dialog');
  await expect(detailsDialog).toBeVisible();
  await expect(detailsDialog).toContainText('Design system audit');
  await expect(selected.getByTestId('session-item-title')).toHaveText('Terminal reconnect reliability');
  await page.keyboard.press('Escape');
  await expect(detailsDialog).toHaveCount(0);

  // Edit details opens the existing metadata editor. Saving changes the
  // display alias only; the immutable Session identity remains the row's key.
  await page.getByTestId('session-item-devbox-01:design-system').hover();
  await page.getByTestId('session-actions-devbox-01:design-system').click();
  await page.getByTestId('session-actions-edit-devbox-01:design-system').click();
  await expect(page.getByTestId('session-metadata-editor')).toBeVisible();
  await page.getByTestId('session-metadata-title-input').fill('Design system reviews');
  await page.getByTestId('session-metadata-save').click();
  await expect(page.getByTestId('session-metadata-notice')).toContainText(
    'Session ID are unchanged.',
  );
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('session-item-devbox-01:design-system')).toHaveCount(1);
  await expect(page.getByTestId('session-item-devbox-01:design-system')).toContainText(
    'Design system reviews',
  );

  // A scrolling list dismisses an open anchored menu.
  await page.setViewportSize({ width: 1440, height: 480 });
  await page.getByTestId('session-item-devbox-01:design-system').hover();
  await page.getByTestId('session-actions-devbox-01:design-system').click();
  await expect(page.getByRole('menu')).toBeVisible();
  await page.getByTestId('sidebar').locator('[data-slot="scroll-area-viewport"]').evaluate((element) => {
    element.scrollTop = 40;
    element.dispatchEvent(new Event('scroll'));
  });
  await expect(page.getByRole('menu')).toHaveCount(0);

  await page.goto('/#/fixture?sessions=none');
  await page.reload();
  await expect(page.getByTestId('session-item-row')).toHaveCount(0);
  await expect(page.getByText('No sessions yet. Select New Session to get started.')).toBeVisible();
  await expect(page.getByTestId('create-session')).toBeEnabled();

  await page.goto('/#/fixture?agents=offline');
  await page.reload();
  await expect(page.getByTestId('session-item-row')).toHaveCount(6);
  await page.getByTestId('session-list-filters').click();
  await page.getByTestId('session-list-filters-panel').getByRole('button', { name: 'Online', exact: true }).click();
  await page.getByTestId('session-filters-done').click();
  await expect(page.getByTestId('session-search-miss')).toContainText('No sessions match these filters.');
  await page.getByTestId('session-filter-clear').click();
  await expect(page.getByTestId('session-item-row')).toHaveCount(6);
  await expect(page.getByTestId('create-session')).toBeDisabled();
});

test('collapse returns 246px to the work surface and preserves state (#2851 SC-03)', async ({ page }) => {
  await openSidebarFixture(page, { width: 1440, height: 400 });
  await waitForFixtureTerminal(page);

  await page.getByTestId('session-item-devbox-01:design-system').click();
  await expect(page.locator('[data-testid="session-item-row"][data-selected="true"]')).toContainText(
    'design-system',
  );

  // A short viewport makes the history genuinely scrollable; collapsing and
  // reopening must leave the same scroll offset, not reset the list.
  const viewport = page.locator('[data-testid="sidebar"] [data-slot="scroll-area-viewport"]').first();
  await expect(viewport).toBeVisible();
  const scrollable = await viewport.evaluate((element) => ({
    clientHeight: element.clientHeight,
    scrollHeight: element.scrollHeight,
  }));
  expect(scrollable.scrollHeight).toBeGreaterThan(scrollable.clientHeight);
  await viewport.evaluate((element) => {
    element.scrollTop = 40;
  });
  const scrollBefore = await viewport.evaluate((element) => element.scrollTop);
  expect(scrollBefore).toBeGreaterThan(0);

  const column = page.getByTestId('sidebar-column');
  const main = page.getByTestId('main-content');
  const terminal = page.locator('.xterm').first();
  const expanded = (await column.boundingBox())?.width ?? 0;
  const expandedMain = (await main.boundingBox())?.width ?? 0;
  await main.evaluate((element) => {
    (element as HTMLElement).dataset.marker = 'kept';
  });

  await page.getByTestId('sidebar-collapse').click();
  const railWidth = await page.evaluate(() =>
    parseFloat(
      getComputedStyle(document.documentElement).getPropertyValue('--nession-shell-rail-width'),
    ),
  );
  expect(railWidth).toBe(56);
  await expect.poll(async () => (await column.boundingBox())?.width ?? -1).toBe(railWidth);
  const rail = page.getByTestId('sidebar-rail');
  await expect(rail).toBeVisible();
  await expect(page.getByTestId('sidebar-open')).toHaveCount(0);
  await expect(rail.getByTestId('sidebar-rail-expand')).toHaveAccessibleName('Expand sidebar');
  await expect.poll(async () => (await main.boundingBox())?.width ?? 0).toBeGreaterThan(
    expandedMain + (expanded - railWidth) * 0.9,
  );
  // The rail is a flex sibling: Main starts at its right edge, never behind it.
  const railBox = await rail.boundingBox();
  const mainBox = await main.boundingBox();
  expect(mainBox?.x ?? 0).toBeGreaterThanOrEqual((railBox?.x ?? 0) + (railBox?.width ?? 0) - 0.5);
  const marker = await main.evaluate((element) => (element as HTMLElement).dataset.marker);
  expect(marker).toBe('kept');
  await expect(terminal).toBeVisible();

  await rail.getByTestId('sidebar-rail-expand').click();
  await expect.poll(async () => (await column.boundingBox())?.width ?? 0).toBe(expanded);
  await expect(page.locator('[data-testid="session-item-row"][data-selected="true"]')).toContainText(
    'design-system',
  );
  expect(await viewport.evaluate((element) => element.scrollTop)).toBe(scrollBefore);

  await page.getByTestId('sidebar-search-toggle').click();
  const search = page.getByRole('textbox', { name: 'Search sessions' });
  await search.fill('design');
  await expect(page.getByTestId('session-item-row')).toHaveCount(1);
  await page.getByTestId('sidebar-collapse').click();
  await expect(page.getByTestId('sidebar-rail')).toBeVisible();
  // Search is one state: the rail shortcut expands and focuses the same field.
  await page.getByTestId('sidebar-rail-search').click();
  await expect.poll(async () => (await column.boundingBox())?.width ?? 0).toBe(expanded);
  await expect(page.getByRole('textbox', { name: 'Search sessions' })).toBeFocused();
  await expect(page.getByRole('textbox', { name: 'Search sessions' })).toHaveValue('design');
  await expect(page.getByTestId('session-item-row')).toHaveCount(1);
});

test('narrow Web uses the overlay drawer and App stays spatial (#2851 SC-04)', async ({ page }) => {
  await freezeFixtureClock(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/fixture?experience=web');
  await expect(page.getByTestId('session-drawer-panel')).toBeVisible();
  await page.waitForTimeout(350);
  await expect(page.getByTestId('sidebar-column')).toHaveCount(0);
  await expect(page.getByTestId('sidebar-rail')).toHaveCount(0);
  expect(
    await page.getByTestId('session-drawer-panel').evaluate((element) => element.getBoundingClientRect().x),
  ).toBe(0);

  await page.getByTestId('sidebar-drawer-close').click();
  await expect(page.getByTestId('session-drawer')).toBeHidden();
  const open = page.getByTestId('session-drawer-open');
  await expect(open).toBeVisible();
  const openBox = await open.boundingBox();
  expect(openBox?.width).toBe(36);
  expect(openBox?.height).toBe(36);

  await open.click();
  await expect(page.getByTestId('session-drawer-panel')).toBeVisible();
  const narrowActions = page.getByTestId('session-actions-devbox-01:design-system');
  expect(await narrowActions.boundingBox()).toMatchObject({ width: 44, height: 44 });
  await narrowActions.click();
  await expect(page.getByRole('menu')).toBeVisible();
  await expect(page.getByRole('menuitem')).toHaveCount(5);
  for (const label of [
    'Session details',
    'Edit details',
    'Attach settings',
    'Project…',
    'Kill session',
  ]) {
    await expect(page.getByRole('menuitem', { name: label })).toBeVisible();
  }
  await page.keyboard.press('Escape');
  await page.getByTestId('session-item-devbox-01:design-system').click();
  await expect(page.getByTestId('session-drawer')).toBeHidden();
  await open.click();
  await expect(page.getByTestId('session-item-devbox-01:design-system')).toHaveAttribute('aria-current', 'true');
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('session-drawer')).toBeHidden();

  await gotoFixtureApp(page);
  await expect(page.getByTestId('app-layer-root')).toBeVisible();
  await expect(page.getByTestId('sidebar-column')).toHaveCount(0);
  await expect(page.getByTestId('session-drawer')).toBeHidden();
});

test('Agent detail and Server status stay separate dimensions (#2851 SC-05)', async ({ page }) => {
  await openSidebarFixture(page, { width: 1440, height: 900 }, '?agents=offline');
  await expect(page.getByTestId('session-item-row')).toHaveCount(6);
  await expect(page.getByTestId('create-session')).toBeDisabled();
  await expect(page.getByTestId('sidebar-agents')).toHaveCount(0);
  await expect(page.getByTestId('sidebar-server-status')).toHaveText('Server connected');
  await expect(page.getByTestId('sidebar-server-dot')).not.toHaveClass(/destructive/);
  await expect(page.getByTestId('session-item-devbox-01:fix-terminal-reconnect')).toContainText(
    'Agent offline',
  );

  await page.getByTestId('sidebar-agents-entry').click();
  await expect(page.getByTestId('sidebar-agents-panel')).toBeVisible();
  await expect(page.getByTestId('sidebar-agents')).toBeVisible();
  await expect(page.getByTestId('sidebar-agent-sg-prod')).toBeVisible();
  await expect(page.getByTestId('sidebar-server-status')).toHaveText('Server connected');
});

// ── App Sessions action parity (#2875) ─────────────────────────────────────
//
// The App keeps its own spatial Sessions layer (#2851 preserved it); these
// tests drive the shared four-action row menu at the two native App widths and
// prove the action owners stay the existing details/edit/configure/kill
// surfaces. The real-stack acceptance Cases additionally drive configure and
// the typed-name kill against live Server/Agent.

const APP_ACTION_TARGET = 'devbox-01:design-system';

async function openAppSessions(
  page: Page,
  viewport: { width: number; height: number } = { width: 390, height: 844 },
  search = '?sessionMetadata=normal',
): Promise<void> {
  await freezeFixtureClock(page);
  await page.setViewportSize(viewport);
  await gotoFixtureApp(page, search);
  // A same-hash navigation does not reload the document, so a page that is
  // already on the Sessions layer keeps that layer open and its surface
  // intercepts the header trigger. Only open it when it is not already up.
  if ((await page.getByTestId('app-layer-root').getAttribute('data-layer')) !== 'sessions') {
    await page.getByTestId('app-header-sessions').first().click();
  }
  await expect(page.getByTestId('app-layer-sessions')).toBeInViewport();
  await expect(page.getByTestId('app-sessions-surface')).toBeVisible();
}

async function openRowMenu(page: Page): Promise<void> {
  await page.getByTestId(`session-actions-${APP_ACTION_TARGET}`).click();
  await expect(page.getByRole('menu')).toBeVisible();
}

for (const viewport of [
  { width: 390, height: 844 },
  { width: 375, height: 812 },
]) {
  test(`App rows expose all row actions without selecting or remounting Terminal at ${viewport.width}x${viewport.height} (#2875 SC-01)`, async ({ page }) => {
    await openAppSessions(page, viewport);

    const selectedRow = page.locator('[data-testid="session-item-row"][data-selected="true"]');
    const selectedBefore = await selectedRow.getAttribute('data-session-row');
    await page.getByTestId('app-layer-terminal').evaluate((element) => {
      (element as HTMLElement).dataset.kept = '2875';
    });

    const trigger = page.getByTestId(`session-actions-${APP_ACTION_TARGET}`);
    const triggerBox = await trigger.boundingBox();
    expect(triggerBox?.width).toBe(44);
    expect(triggerBox?.height).toBe(44);

    await openRowMenu(page);
    const menu = page.getByRole('menu');
    await expect(menu.getByRole('menuitem')).toHaveCount(5);
    for (const label of [
      'Session details',
      'Edit details',
      'Attach settings',
      'Project…',
      'Kill session',
    ]) {
      await expect(menu.getByRole('menuitem', { name: label })).toBeVisible();
    }
    await expect(menu.getByRole('separator')).toHaveCount(1);

    // One anchored overlay, not a replacement screen: the App stays on its
    // Sessions layer, the selected Session is unchanged, and the Terminal
    // layer was not remounted under it.
    await expect(page.getByTestId('app-layer-root')).toHaveAttribute('data-layer', 'sessions');
    expect(await selectedRow.getAttribute('data-session-row')).toBe(selectedBefore);
    expect(
      await page.getByTestId('app-layer-terminal').evaluate(
        (element) => (element as HTMLElement).dataset.kept,
      ),
    ).toBe('2875');

    // The App-owned list is the menu's scroll owner: scrolling it dismisses
    // the overlay, and focus returns to the row's trigger.
    const appViewport = page
      .getByTestId('app-sessions-list')
      .locator('[data-slot="scroll-area-viewport"]')
      .first();
    await appViewport.evaluate((element) => {
      element.scrollTop = 40;
      element.dispatchEvent(new Event('scroll'));
    });
    await expect(menu).toHaveCount(0);
    await expect(trigger).toBeFocused();

    // Search toggle, history grouping and the creation action remain the App's.
    await expect(page.getByTestId('app-sessions-search-toggle')).toBeVisible();
    await expect(page.getByPlaceholder('Search sessions...')).toHaveCount(0);
    await expect(page.getByTestId('session-group-label').first()).toBeVisible();
    await expect(page.getByTestId('create-session')).toBeVisible();
    // No Web sidebar/rail/drawer controls leaked into the App composition.
    await expect(page.getByTestId('sidebar-column')).toHaveCount(0);
    await expect(page.getByTestId('sidebar-rail')).toHaveCount(0);
    await expect(page.getByTestId('session-drawer')).toBeHidden();
    await expect(page.getByTestId('sidebar-collapse')).toHaveCount(0);
  });
}

test('App details and edit target the chosen Session without selection side effects (#2875 SC-02)', async ({ page }) => {
  await openAppSessions(page);

  const target = APP_ACTION_TARGET;
  const selectedRow = page.locator('[data-testid="session-item-row"][data-selected="true"]');
  const selectedBefore = await selectedRow.getAttribute('data-session-row');

  // Session details: the target's metadata and immutable identity, while the
  // active selection stays where it was.
  await openRowMenu(page);
  await page.getByTestId(`session-actions-details-${target}`).click();
  const details = page.getByTestId('session-details-dialog');
  await expect(details).toBeVisible();
  await expect(page.getByTestId('session-title')).toHaveText('Design system audit');
  await expect(page.getByTestId('session-details')).toContainText(target);
  expect(await selectedRow.getAttribute('data-session-row')).toBe(selectedBefore);
  await page.keyboard.press('Escape');
  await expect(details).toHaveCount(0);
  await expect(page.getByTestId('app-layer-root')).toHaveAttribute('data-layer', 'sessions');

  // Edit details: the existing metadata editor, not a second one. The display
  // alias/description/tags change; the tmux name (Session id) does not.
  await openRowMenu(page);
  await page.getByTestId(`session-actions-edit-${target}`).click();
  await expect(page.getByTestId('session-metadata-editor')).toBeVisible();
  await page.getByTestId('session-metadata-title-input').fill('App parity review');
  await page.getByTestId('session-metadata-description-input').fill('Four-action App menu');
  await page.getByTestId('session-metadata-tag-input').fill('parity');
  await page.getByTestId('session-metadata-add-tag').click();
  await page.getByTestId('session-metadata-save').click();
  await expect(page.getByTestId('session-metadata-notice')).toContainText('Session ID are unchanged.');
  await page.keyboard.press('Escape');
  await expect(page.getByTestId(`session-item-${target}`)).toContainText('App parity review');
  await expect(page.getByTestId(`session-item-${target}`)).toHaveCount(1);
  await expect(page.getByTestId('app-layer-root')).toHaveAttribute('data-layer', 'sessions');
});

test('App metadata shows offline read-only and revision conflict truthfully (#2875 SC-02)', async ({ page }) => {
  // Offline Agent: details remain readable; editing is explicitly unavailable.
  await openAppSessions(
    page,
    { width: 390, height: 844 },
    '?sessionMetadata=normal&agents=offline',
  );
  await openRowMenu(page);
  await page.getByTestId(`session-actions-details-${APP_ACTION_TARGET}`).click();
  await expect(page.getByTestId('session-details-dialog')).toBeVisible();
  await expect(page.getByTestId('session-metadata-editing-unavailable')).toContainText(
    'Editing is unavailable while the Agent is offline.',
  );
  await expect(page.getByTestId('session-metadata-edit')).toBeDisabled();
  await page.keyboard.press('Escape');

  // Conflict: the first save is rejected and points at the reload action;
  // the stored title in the row is not overwritten.
  await openAppSessions(page, { width: 390, height: 844 }, '?sessionMetadata=conflict');
  await openRowMenu(page);
  await page.getByTestId(`session-actions-edit-${APP_ACTION_TARGET}`).click();
  await page.getByTestId('session-metadata-title-input').fill('Conflicting edit');
  await page.getByTestId('session-metadata-save').click();
  await expect(page.getByTestId('session-metadata-conflict')).toBeVisible();
  await expect(page.getByTestId('session-metadata-reload')).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByTestId(`session-item-${APP_ACTION_TARGET}`)).toContainText(
    'Design system audit',
  );
});
