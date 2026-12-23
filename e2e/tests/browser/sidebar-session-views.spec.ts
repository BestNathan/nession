import { expect, test, type Page } from '@playwright/test';
import { freezeFixtureClock, waitForFixtureTerminal } from '../../helpers/fixtureVisual';
import { waitForSettledBox } from '../../helpers/ui-assert/assertions';

const fixture = '/#/fixture?projects=canonical&agents=sidebar&sessions=sidebar&sessionProject=sidebar&sessionParent=relations';
const current = '[data-session-row][data-selected="true"]';

async function choose(page: Page, field: string, value: string) {
  if (field === 'Session view') {
    await page.getByRole('button', { name: field, exact: true }).click();
    const item = page.getByRole('menuitemradio', { name: value, exact: true });
    await item.click();
    await expect(item).toBeHidden();
    return;
  }
  const panel = page.getByTestId('session-list-filters-panel');
  if (field === 'Sort by' || field === 'Project') {
    await panel.getByRole('combobox', { name: field, exact: true }).click();
    await page.getByRole('option', { name: value, exact: true }).click();
    return;
  }
  await panel.getByRole('button', { name: value, exact: true }).click();
}

function rowIds(page: Page) {
  return page.locator('[data-session-row]').evaluateAll((rows) =>
    rows.map((row) => row.getAttribute('data-session-row')).sort(),
  );
}

for (const width of [1180, 1024]) {
  test(`Session queries and views share one selection at ${width}px`, async ({ page }) => {
    await freezeFixtureClock(page);
    await page.setViewportSize({ width, height: 800 });
    await page.goto(fixture);
    await waitForFixtureTerminal(page);
    await expect(page.getByTestId('sidebar-session-count')).toHaveText('7');
    const initial = await rowIds(page);
    const selection = await page.locator(current).getAttribute('data-session-row');
    await choose(page, 'Session view', 'By Agent');
    await expect(page.getByTestId('sidebar-session-group').filter({ hasText: 'Development · devbox-01' })).toBeVisible();
    await expect(page.getByTestId('sidebar-session-group').filter({ hasText: 'Development · macbook' })).toBeVisible();
    await expect(page.getByTestId('sidebar-session-group').filter({ hasText: 'retired-node' })).toContainText('Unknown');
    expect(await rowIds(page)).toEqual(initial);
    await choose(page, 'Session view', 'By Project');
    const nession = page.getByTestId('sidebar-session-group').filter({ hasText: /^Nession/ });
    await expect(nession).toContainText('3');
    await expect(page.getByTestId('sidebar-session-group').filter({ hasText: 'No project' })).toBeVisible();
    await expect(page.getByTestId('sidebar-session-group').filter({ hasText: 'Project unavailable' })).toBeVisible();
    expect(await rowIds(page)).toEqual(initial);
    await nession.click();
    await expect(page.getByTestId('sidebar-current-session')).toContainText('fix-terminal-reconnect');

    const search = page.getByRole('textbox', { name: 'Search sessions' });
    await expect(search).toBeHidden();
    await page.getByRole('button', { name: 'Search sessions' }).click();
    await expect(search).toBeFocused();
    await search.fill('  Nession development  ');
    await expect(page.getByTestId('sidebar-session-count')).toHaveText('2 of 7');
    const filtered = await rowIds(page);
    for (const view of ['By Agent', 'List', 'By Project']) {
      await choose(page, 'Session view', view);
      expect(await rowIds(page)).toEqual(filtered);
      await expect(page.locator(current)).toHaveAttribute('data-session-row', selection!);
    }
    await page.getByRole('textbox', { name: 'Search sessions' }).clear();
    await expect(nession).toHaveAttribute('aria-expanded', 'false');
    await page.getByTestId('sidebar-current-session').click();
    await expect(page.locator(current).getByTestId(`session-item-${selection}`)).toBeFocused();

    await page.getByRole('button', { name: 'Filters' }).click();
    await choose(page, 'Agent status', 'Offline');
    await expect(page.getByTestId('sidebar-session-count')).toHaveText('1 of 7');
    await expect(page.getByTestId('sidebar-current-session')).toContainText('fix-terminal-reconnect');
    expect(await rowIds(page)).toEqual(['sg-prod:prod-shell']);
    const offlineRow = page.getByTestId('session-item-sg-prod:prod-shell');
    await expect(offlineRow).toHaveAccessibleDescription(/Agent offline/);
    await expect(offlineRow.getByTestId('session-item-activity')).toHaveAttribute('data-activity', 'unknown');
    await expect(offlineRow.getByTitle('Agent offline', { exact: true })).toBeVisible();
    await search.fill('no match');
    await page.getByRole('button', { name: 'Close search' }).click();
    await expect(search).toBeHidden();
    await expect(page.getByTestId('sidebar-session-count')).toHaveText('1 of 7');
    await page.getByRole('button', { name: 'Search sessions' }).click();
    await expect(search).toHaveValue('');
    await search.fill('no match');
    await page.getByRole('button', { name: 'Clear search and filters' }).click();
    await expect(page.getByTestId('sidebar-session-count')).toHaveText('7');
    await choose(page, 'Session view', 'List');
    await page.getByRole('button', { name: 'Filters' }).click();
    await page.getByRole('checkbox', { name: 'Show session relationships' }).check();
    await page.getByTestId('session-filters-done').click();
    await expect(page.getByRole('button', { name: /Expand children/ }).first()).toBeVisible();
  });
}

test('Projects and Agents remember independent collapse preferences', async ({ page }) => {
  await page.setViewportSize({ width: 1180, height: 800 });
  await page.goto(fixture);
  const projects = page.getByTestId('sidebar-projects-toggle');
  const agents = page.getByTestId('sidebar-agents-entry');
  await expect(projects).toHaveAttribute('aria-expanded', 'false');
  await expect(agents).toHaveAttribute('aria-expanded', 'false');
  const create = page.getByRole('button', { name: 'Projects actions', exact: true });
  const refresh = page.getByRole('button', { name: 'Agents actions', exact: true });
  for (const [toggle, action] of [[projects, create], [agents, refresh]]) {
    const [icon, name, chevron, operation] = await Promise.all([
      toggle.locator('svg').first().boundingBox(),
      toggle.locator('[title]').boundingBox(),
      toggle.locator('svg').last().boundingBox(),
      action.boundingBox(),
    ]);
    expect(icon!.x).toBeLessThan(name!.x);
    expect(name!.x).toBeLessThan(operation!.x);
    expect(operation!.x).toBeLessThan(chevron!.x);
    await toggle.focus();
    await page.keyboard.press('Tab');
    await expect(action).toBeFocused();
  }
  await page.keyboard.press('Enter');
  await page.getByRole('menuitem', { name: 'Refresh agents' }).click();
  await expect(agents).toHaveAttribute('aria-expanded', 'false');
  await projects.click();
  await page.reload();
  await expect(projects).toHaveAttribute('aria-expanded', 'true');
  await expect(agents).toHaveAttribute('aria-expanded', 'false');
  const selection = await page.locator(current).getAttribute('data-session-row');
  await page.getByTestId('project-item-row').first().click();
  await expect(page.getByTestId('project-detail')).toBeVisible();
  await page.getByTestId(`session-item-${selection}`).click();
  await expect(page.getByTestId('project-detail')).toBeHidden();
  await expect(page.locator(current)).toHaveAttribute('data-session-row', selection!);
  await agents.click();
  await projects.click();
  await page.reload();
  await expect(projects).toHaveAttribute('aria-expanded', 'false');
  await expect(agents).toHaveAttribute('aria-expanded', 'true');
  await expect(page.getByTestId('sidebar-server-status')).toHaveText('Server connected');
});

for (const width of [390, 375]) {
  test(`compact Web drawer keeps keyboard focus at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 812 });
    await page.goto(`${fixture}&experience=web`);
    const dialog = page.getByRole('dialog', { name: 'Sessions' });
    await expect(dialog).toBeVisible();
    await waitForSettledBox(dialog);
    for (const action of ['Projects actions', 'Agents actions', 'Session view', 'Filters', 'Search sessions', 'New Session']) {
      const target = await dialog.getByRole('button', { name: action, exact: true }).boundingBox();
      expect(target!.width).toBeGreaterThanOrEqual(44);
      expect(target!.height).toBeGreaterThanOrEqual(44);
    }
    await choose(page, 'Session view', 'By Agent');
    for (const key of ['Tab', 'Shift+Tab']) {
      for (let step = 0; step < 24; step++) {
        await page.keyboard.press(key);
        await expect(dialog.locator(':focus')).toHaveCount(1);
      }
    }
    await dialog.getByTestId('sidebar-search-toggle').click();
    const search = dialog.getByRole('textbox', { name: 'Search sessions' });
    await expect(search).toBeFocused();
    await search.fill('review');
    await expect(dialog.getByTestId('sidebar-session-count')).toHaveText('1 of 7');
    await dialog.getByTestId('sidebar-drawer-close').focus();
    await page.keyboard.press('Escape');
    const trigger = page.getByTestId('session-drawer-open');
    await expect(dialog).toBeHidden();
    await expect(trigger).toBeFocused();
    await trigger.click();
    await expect(page.getByRole('button', { name: 'Session view' })).toHaveAttribute('data-view', 'agent');
    await expect(search).toHaveValue('review');
    await page.getByTestId('session-item-macbook:review-pr-561').click();
    await expect(dialog).toBeHidden();
    await expect(page.locator('main:focus')).toHaveCount(1);
  });
}
