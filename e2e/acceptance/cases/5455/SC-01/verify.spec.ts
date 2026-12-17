import { expect, test, type Locator } from '@playwright/test';
import { loadContracts } from '../../../../helpers/ui-assert/contracts';
import { verifiedRuntime } from '../../../shared/foreground-resume-browser.cjs';

async function expectSingleLineLabel(item: Locator) {
  await expect(item).toBeVisible();
  await expect.poll(() => item.evaluate((element) => {
    const bounds = element.getBoundingClientRect();
    const range = document.createRange();
    const lines = new Set<number>();
    let fits = true;
    for (const child of element.childNodes) {
      if (child.nodeType !== Node.TEXT_NODE || !child.textContent?.trim()) continue;
      range.selectNodeContents(child);
      for (const rect of range.getClientRects()) {
        lines.add(Math.round(rect.top));
        fits &&= rect.left >= bounds.left && rect.right <= bounds.right && rect.right <= innerWidth;
      }
    }
    return { lines: lines.size, fits };
  })).toEqual({ lines: 1, fits: true });
}

const viewports = loadContracts().viewports.filter(({ id }) =>
  ['web.standard-desktop', 'app.narrow-phone'].includes(id),
);

for (const { id, width, height } of viewports) {
  test(`sidebar action labels fit at ${id}`, async ({ page }) => {
    verifiedRuntime('SC-01');
    await page.setViewportSize({ width, height });
    await page.goto('/#/fixture?projects=canonical&agents=sidebar&sessions=sidebar&experience=web');

    const menu = page.getByRole('menu');
    await page.getByRole('button', { name: 'Session view' }).click();
    for (const name of ['List', 'By Project', 'By Agent']) {
      await expectSingleLineLabel(menu.getByRole('menuitemradio', { name, exact: true }));
    }
    await page.keyboard.press('Escape');
    await expect(menu).toBeHidden();

    await page.getByRole('button', { name: 'Agents actions' }).click();
    const refresh = menu.getByRole('menuitem', { name: 'Refresh agents' });
    await expect(refresh).toHaveText('Refresh');
    await expectSingleLineLabel(refresh);
    await page.keyboard.press('Escape');
    await expect(menu).toBeHidden();

    await page.getByRole('button', { name: 'Projects actions' }).click();
    const create = menu.getByRole('menuitem', { name: 'Create Project' });
    await expect(create).toHaveText('Create');
    await expectSingleLineLabel(create);
    await create.click();
    const dialog = page.getByTestId('create-project-dialog');
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole('button', { name: 'Create Project' })).toHaveText('Create');
  });
}
