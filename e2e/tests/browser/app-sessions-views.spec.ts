// #5670 — App Sessions spatial layer views, on-demand search, filter bottom sheet,
// Current session locator, and symmetric collapsible footer resources.
import { expect, test, type Page } from '@playwright/test';
import { freezeFixtureClock, waitForFixtureTerminal } from '../../helpers/fixtureVisual';

test.skip(!process.env.CI, 'local only — runs in CI workflow only');

const FIXTURE =
  '/#/fixture/app?projects=canonical&agents=sidebar&sessions=sidebar&sessionProject=sidebar&sessionParent=relations';
const CURRENT_ROW = '[data-session-row][data-selected="true"]';

const VIEWPORTS = [
  { name: '375x812', width: 375, height: 812 },
  { name: '390x844', width: 390, height: 844 },
  { name: '430x932', width: 430, height: 932 },
  { name: '844x390-landscape', width: 844, height: 390 },
] as const;

async function openAppSessions(page: Page, url = FIXTURE) {
  await freezeFixtureClock(page);
  await page.goto(url);
  await waitForFixtureTerminal(page);
  await page.getByTestId('app-header-sessions').first().click();
  await expect(page.getByTestId('app-layer-sessions')).toBeInViewport();
  await expect(page.getByTestId('app-sessions-surface')).toBeVisible();
}

async function chooseView(page: Page, label: 'List' | 'By Project' | 'By Agent') {
  await page.getByTestId('app-sessions-view-trigger').click();
  const item = page.getByRole('menuitemradio', { name: label, exact: true });
  await item.click();
  await expect(item).toBeHidden();
}

function rowIds(page: Page) {
  return page.locator('[data-session-row]').evaluateAll((rows) =>
    rows.map((row) => row.getAttribute('data-session-row')).sort(),
  );
}

for (const vp of VIEWPORTS) {
  test(`App Sessions icon-first header, views, filter sheet, locator & footer resources at ${vp.name} (#5670)`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await openAppSessions(page);

    // SC-01: Full-width spatial layer, no rail/collapse, 4 >=44px header icons, no resting search/view bar.
    await expect(page.getByTestId('sidebar-rail')).toHaveCount(0);
    await expect(page.getByTestId('sidebar-collapse')).toHaveCount(0);
    await expect(page.getByTestId('session-list-view-toggle')).toHaveCount(0);
    await expect(page.getByPlaceholder('Search sessions...')).toHaveCount(0);
    await expect(page.getByTestId('app-sessions-problem')).toHaveCount(0);

    for (const id of [
      'app-sessions-search-toggle',
      'app-sessions-view-trigger',
      'session-list-filters',
      'create-session',
    ]) {
      const box = await page.getByTestId(id).boundingBox();
      expect(box, id).not.toBeNull();
      expect(box!.width, `${id} width`).toBeGreaterThanOrEqual(44);
      expect(box!.height, `${id} height`).toBeGreaterThanOrEqual(44);
    }

    // No horizontal overflow and list preserves >=30% floor in landscape.
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - window.innerWidth,
    );
    expect(overflow).toBeLessThanOrEqual(1);
    const listBox = await page.getByTestId('app-sessions-list').boundingBox();
    expect(listBox?.height ?? 0).toBeGreaterThan(100);

    // Mark Terminal root to assert persistence across views, filters, locator & Project detail.
    await page.getByTestId('app-layer-terminal').evaluate((el) => {
      (el as HTMLElement).dataset.kept5670 = 'mounted';
    });

    // SC-02: Three views share identical Session ID set with zero duplicates.
    const initialIds = await rowIds(page);
    expect(new Set(initialIds).size).toBe(initialIds.length);
    const selectedId = await page.locator(CURRENT_ROW).getAttribute('data-session-row');
    expect(selectedId).toBeTruthy();

    await chooseView(page, 'By Agent');
    await expect(
      page.getByTestId('sidebar-session-group').filter({ hasText: 'Development · devbox-01' }),
    ).toBeVisible();
    await expect(
      page.getByTestId('sidebar-session-group').filter({ hasText: 'Development · macbook' }),
    ).toBeVisible();
    await expect(
      page.getByTestId('sidebar-session-group').filter({ hasText: 'retired-node' }),
    ).toContainText('Unknown');
    expect(await rowIds(page)).toEqual(initialIds);

    await chooseView(page, 'By Project');
    const nessionGroup = page
      .getByTestId('sidebar-session-group')
      .filter({ hasText: /^Nession/ });
    await expect(nessionGroup).toContainText('3');
    await expect(
      page.getByTestId('sidebar-session-group').filter({ hasText: 'No project' }),
    ).toBeVisible();
    await expect(
      page.getByTestId('sidebar-session-group').filter({ hasText: 'Project unavailable' }),
    ).toBeVisible();
    expect(await rowIds(page)).toEqual(initialIds);

    // SC-04: Collapsing active group reveals >=44px Current session locator; tapping restores & focuses row.
    await nessionGroup.click();
    await expect(nessionGroup).toHaveAttribute('aria-expanded', 'false');
    const locatorBar = page.getByTestId('app-current-session-hint');
    await expect(locatorBar).toBeVisible();
    await expect(locatorBar).toContainText('fix-terminal-reconnect');
    const locatorBox = await locatorBar.boundingBox();
    expect(locatorBox!.height).toBeGreaterThanOrEqual(44);
    await locatorBar.click();
    await expect(nessionGroup).toHaveAttribute('aria-expanded', 'true');
    await expect(page.getByTestId(`session-item-${selectedId}`)).toBeFocused();

    // SC-03: On-demand 16px cross-field search narrows identically across views.
    await page.getByTestId('app-sessions-search-toggle').click();
    const search = page.getByRole('textbox', { name: 'Search sessions' });
    await expect(search).toBeFocused();
    const fontSize = await search.evaluate((el) => getComputedStyle(el).fontSize);
    expect(fontSize).toBe('16px');
    await search.fill('  Nession development  ');
    await expect(page.getByTestId('app-sessions-count')).toHaveText('2 of 7');
    const filteredIds = await rowIds(page);
    for (const label of ['By Agent', 'List', 'By Project'] as const) {
      await chooseView(page, label);
      expect(await rowIds(page)).toEqual(filteredIds);
      await expect(page.locator(CURRENT_ROW)).toHaveAttribute('data-session-row', selectedId!);
    }

    // Bottom sheet filters + refresh + Escape focus return + close search preserves filter chip.
    const filterTrigger = page.getByTestId('session-list-filters');
    await filterTrigger.click();
    const sheet = page.getByTestId('session-list-filters-panel');
    await expect(sheet).toBeVisible();
    await expect(sheet.getByTestId('app-sessions-sheet-refresh')).toBeVisible();
    await sheet.getByRole('button', { name: 'Offline', exact: true }).click();
    await page.keyboard.press('Escape');
    await expect(sheet).toHaveCount(0);
    await expect(filterTrigger).toBeFocused();

    const chip = page.getByTestId('session-list-filter-chip').filter({ hasText: 'Offline' });
    await expect(chip).toBeVisible();
    expect((await chip.boundingBox())!.height).toBeGreaterThanOrEqual(44);

    await page.getByTestId('app-sessions-search-close').click();
    await expect(search).toHaveCount(0);
    await expect(chip).toBeVisible();
    await expect(page.getByTestId('app-sessions-count')).toHaveText('1 of 7');
    expect(await rowIds(page)).toEqual(['sg-prod:prod-shell']);

    // Clear via search miss recovery.
    await page.getByTestId('app-sessions-search-toggle').click();
    await page.getByRole('textbox', { name: 'Search sessions' }).fill('no-such-session');
    await expect(page.getByTestId('app-sessions-search-miss')).toBeVisible();
    await page.getByTestId('app-sessions-clear-search').click();
    await expect(page.getByTestId('app-sessions-count')).toHaveText('7');

    // SC-02 (#4729 relationship tree inside List view via Bottom Sheet).
    await chooseView(page, 'List');
    await filterTrigger.click();
    await expect(sheet).toBeVisible();
    await sheet.getByRole('checkbox', { name: 'Show session relationships' }).check();
    await sheet.getByTestId('session-filters-done').click();
    await expect(
      page.getByTestId('session-list-filter-chip').filter({ hasText: 'Relationships' }),
    ).toBeVisible();
    await expect(page.getByRole('button', { name: /Expand children/ }).first()).toBeVisible();
    await page.getByTestId('session-list-filter-chip').filter({ hasText: 'Relationships' }).click();

    // SC-05: Symmetric footer resources start collapsed, >=44px touch targets & menus reachable closed.
    const projectsToggle = page.getByTestId('app-projects-disclosure');
    const agentsToggle = page.getByTestId('app-agents-disclosure');
    await projectsToggle.scrollIntoViewIfNeeded();
    await expect(projectsToggle).toHaveAttribute('aria-expanded', 'false');
    await expect(agentsToggle).toHaveAttribute('aria-expanded', 'false');
    expect((await projectsToggle.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    expect((await agentsToggle.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    expect((await page.getByTestId('app-projects-actions').boundingBox())!.height).toBeGreaterThanOrEqual(44);
    expect((await page.getByTestId('app-agents-actions').boundingBox())!.height).toBeGreaterThanOrEqual(44);

    // Terminal root remained mounted throughout all interactions.
    expect(
      await page.getByTestId('app-layer-terminal').evaluate(
        (el) => (el as HTMLElement).dataset.kept5670,
      ),
    ).toBe('mounted');
  });
}

test('Projects and Agents persist independent collapse state and keep Project detail round-trip (#5670 SC-05)', async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await openAppSessions(page);

  await page.getByTestId('app-layer-terminal').evaluate((el) => {
    (el as HTMLElement).dataset.kept5670 = 'mounted';
  });

  const projectsToggle = page.getByTestId('app-projects-disclosure');
  const agentsToggle = page.getByTestId('app-agents-disclosure');
  await projectsToggle.scrollIntoViewIfNeeded();

  // Trigger Refresh agents while Agents stays collapsed.
  await page.getByTestId('app-agents-actions').click();
  await page.getByRole('menuitem', { name: 'Refresh agents' }).click();
  await expect(agentsToggle).toHaveAttribute('aria-expanded', 'false');

  // Expand Projects only and verify persistence across reload.
  await projectsToggle.click();
  await expect(projectsToggle).toHaveAttribute('aria-expanded', 'true');
  await expect(agentsToggle).toHaveAttribute('aria-expanded', 'false');

  await page.reload();
  await waitForFixtureTerminal(page);
  await page.getByTestId('app-header-sessions').first().click();
  await expect(page.getByTestId('app-projects-disclosure')).toHaveAttribute('aria-expanded', 'true');
  await expect(page.getByTestId('app-agents-disclosure')).toHaveAttribute('aria-expanded', 'false');

  // Open Project detail and return via single Back without losing mounted Terminal.
  await page.getByTestId('app-layer-terminal').evaluate((el) => {
    (el as HTMLElement).dataset.kept5670 = 'mounted';
  });
  await page.getByTestId('project-item-row').first().click();
  await expect(page.getByTestId('app-project-detail')).toBeVisible();
  await expect(page.getByTestId('app-page-header')).toHaveCount(1);
  await page.getByTestId('app-page-back').click();
  await expect(page.getByTestId('app-sessions-surface')).toBeVisible();
  expect(
    await page.getByTestId('app-layer-terminal').evaluate(
      (el) => (el as HTMLElement).dataset.kept5670,
    ),
  ).toBe('mounted');
});
