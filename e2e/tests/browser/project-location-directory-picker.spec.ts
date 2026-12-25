import { expect, test, type Locator, type Page } from '@playwright/test';

// Fixture route only; browser execution is CI-owned by repository policy.
test.skip(!process.env.CI, 'local only — runs in CI workflow only');
test.use({ viewport: { width: 1440, height: 900 } });

type DirectoryWindow = {
  fixtureDirectoriesRelease?: () => void;
};

async function releaseDirectories(page: Page) {
  await page.evaluate(() => {
    (window as unknown as DirectoryWindow).fixtureDirectoriesRelease?.();
  });
}

async function chooseAgent(page: Page, scope: Locator, agent: string) {
  const trigger = scope.locator('#project-create-location-agent-0');
  await trigger.click();
  await page.getByRole('option', { name: new RegExp(agent) }).click();
}

async function openWebCreate(page: Page, query = '') {
  await page.goto(`/#/fixture?projects=canonical${query}`);
  await page.getByTestId('sidebar-projects-actions').click();
  await page.getByTestId('project-create').click();
  const dialog = page.getByRole('dialog').filter({ hasText: 'Create Project' });
  await expect(dialog).toBeVisible();
  return dialog;
}

test.describe('Project Agent directory picker (#4869)', () => {
  test('autocomplete, keyboard selection and Browse write one absolute path', async ({
    page,
  }) => {
    const dialog = await openWebCreate(page);
    await dialog.locator('#project-create-name').fill('Directory Picker');
    await dialog.getByTestId('project-location-add').click();
    await chooseAgent(page, dialog, 'macbook');

    const path = dialog.locator('#project-create-location-path-0');
    const status = dialog.getByTestId('project-location-status-0');
    await path.fill('/Users/nathan/code/ne');
    const suggestion = dialog.getByTestId('project-location-suggestion-0-0');
    await expect(suggestion).toContainText('nession');
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');

    await expect(path).toHaveValue('/Users/nathan/code/nession');
    await expect(status).toContainText('Verified directory on macbook');

    // Browse starts at the verified folder, walks up one level and can be
    // cancelled without touching the declaration.
    await dialog.getByTestId('project-location-browse-0').click();
    const browser = dialog.getByTestId('project-location-browser-0');
    await expect(browser).toBeVisible();
    await expect(browser.getByTestId('project-location-browse-entry-0-0')).toBeVisible();
    await dialog.getByTestId('project-location-browse-up-0').click();
    await expect(
      dialog.getByTestId('project-location-browse-entry-0-1'),
    ).toContainText('scratch');
    await dialog.getByTestId('project-location-browse-cancel-0').click();
    await expect(path).toHaveValue('/Users/nathan/code/nession');

    // Explicit confirmation writes the canonical directory the Agent listed.
    await dialog.getByTestId('project-location-browse-0').click();
    await dialog.getByTestId('project-location-browse-up-0').click();
    await dialog.getByTestId('project-location-browse-entry-0-1').click();
    await dialog.getByTestId('project-location-browse-use-0').click();
    await expect(path).toHaveValue('/Users/nathan/code/scratch');
    await expect(status).toContainText('Verified directory on macbook');

    await dialog.getByTestId('project-create-submit').click();
    await expect(page.getByTestId('project-detail-title')).toHaveText('Directory Picker');
    await expect(page.getByTestId('project-location-row')).toContainText(
      '/Users/nathan/code/scratch',
    );
  });

  test('the same absolute path is scoped to the selected Agent', async ({ page }) => {
    const dialog = await openWebCreate(page);
    await dialog.locator('#project-create-name').fill('Agent Scoped');
    await dialog.getByTestId('project-location-add').click();
    await chooseAgent(page, dialog, 'macbook');

    const path = dialog.locator('#project-create-location-path-0');
    const status = dialog.getByTestId('project-location-status-0');
    await path.fill('/shared/');
    await expect(dialog.getByTestId('project-location-suggestion-0-0')).toContainText(
      'macbook-project',
    );

    // Same text, another Agent: candidates are that Agent's own entries.
    await chooseAgent(page, dialog, 'devbox-01');
    await path.click();
    await expect(dialog.getByTestId('project-location-suggestion-0-0')).toContainText(
      'devbox-project',
    );
    await expect(
      dialog.getByTestId('project-location-suggestion-0-0'),
    ).not.toContainText('macbook-project');

    await dialog.getByTestId('project-location-suggestion-0-0').click();
    await expect(path).toHaveValue('/shared/devbox-project');
    await expect(status).toContainText('Verified directory on devbox-01');

    await dialog.getByTestId('project-create-submit').click();
    await expect(page.getByTestId('project-detail-title')).toHaveText('Agent Scoped');
  });

  test('a known-unreadable new path blocks save until corrected', async ({ page }) => {
    const dialog = await openWebCreate(page);
    await dialog.locator('#project-create-name').fill('Denied Path');
    await dialog.getByTestId('project-location-add').click();
    await chooseAgent(page, dialog, 'macbook');

    const path = dialog.locator('#project-create-location-path-0');
    const status = dialog.getByTestId('project-location-status-0');
    await path.fill('/Users/nathan/restricted');
    await dialog.locator('#project-create-name').click();
    await expect(status).toContainText('cannot be read on macbook');

    await dialog.getByTestId('project-create-submit').click();
    await expect(dialog.getByTestId('project-dialog-error')).toContainText(
      'cannot be read',
    );
    await expect(dialog).toBeVisible();

    await path.fill('/Users/nathan/code/nession');
    await page.keyboard.press('Enter');
    await expect(status).toContainText('Verified directory on macbook');
    await dialog.getByTestId('project-create-submit').click();
    await expect(page.getByTestId('project-detail-title')).toHaveText('Denied Path');
  });

  test('an offline Agent permits an explicitly unverified declaration', async ({
    page,
  }) => {
    const dialog = await openWebCreate(page, '&directories=offline');
    await dialog.locator('#project-create-name').fill('Offline Location');
    await dialog.getByTestId('project-location-add').click();
    await chooseAgent(page, dialog, 'macbook');

    const path = dialog.locator('#project-create-location-path-0');
    await path.fill('/Users/nathan/code/nession');
    await path.press('Enter');
    const status = dialog.getByTestId('project-location-status-0');
    await expect(status).toContainText('offline');
    await expect(status).toContainText('can still be saved');

    await dialog.getByTestId('project-create-submit').click();
    await expect(page.getByTestId('project-detail-title')).toHaveText(
      'Offline Location',
    );
    await expect(page.getByTestId('project-location-row')).toContainText(
      '/Users/nathan/code/nession',
    );
  });

  test('a delayed answer cannot settle a row that switched Agent', async ({ page }) => {
    const dialog = await openWebCreate(page, '&directories=delayed');
    await dialog.locator('#project-create-name').fill('Delayed Answers');
    await dialog.getByTestId('project-location-add').click();
    await chooseAgent(page, dialog, 'macbook');

    const path = dialog.locator('#project-create-location-path-0');
    const status = dialog.getByTestId('project-location-status-0');
    await path.fill('/Users/nathan/code/nession');
    await dialog.locator('#project-create-name').click();
    await expect(status).toContainText('Checking this directory on macbook');

    // The row now names another Agent; the MacBook answer is still in flight.
    await chooseAgent(page, dialog, 'devbox-01');
    await expect(status).toContainText('Not checked yet');
    await releaseDirectories(page);
    await expect(status).toContainText('Not checked yet');
    await expect(status).not.toContainText('Verified directory on macbook');

    // The current Agent's own answer is the only one that can settle the row.
    await path.click();
    await page.keyboard.press('Enter');
    await releaseDirectories(page);
    await expect(status).toContainText('does not exist on devbox-01');
    await dialog.getByTestId('project-create-submit').click();
    await expect(dialog.getByTestId('project-dialog-error')).toContainText(
      'does not exist',
    );
    await expect(dialog).toBeVisible();

    await path.fill('/shared');
    await path.press('Enter');
    await releaseDirectories(page);
    await expect(status).toContainText('Verified directory on devbox-01');
    await dialog.getByTestId('project-create-submit').click();
    await expect(page.getByTestId('project-detail-title')).toHaveText(
      'Delayed Answers',
    );
  });

  for (const width of [390, 375]) {
    test(`App keeps one page owner and touch-sized picker controls at ${width}`, async ({
      page,
    }) => {
      await page.setViewportSize({ width, height: 844 });
      await page.goto('/#/fixture/app?projects=canonical');
      await page.getByTestId('app-header-sessions').first().click();
      await page.getByTestId('app-projects-actions').click();
      await page.getByTestId('project-create').click();
      const formPage = page.getByTestId('app-project-create-page');
      await expect(formPage).toBeVisible();
      await expect(formPage.getByTestId('app-page-header')).toHaveCount(1);

      await formPage.locator('#project-create-name').fill(`App Picker ${width}`);
      await formPage.getByTestId('project-location-add').click();
      await chooseAgent(page, formPage, 'macbook');

      const browseButton = formPage.getByTestId('project-location-browse-0');
      const browseBox = await browseButton.boundingBox();
      expect(browseBox?.height ?? 0).toBeGreaterThanOrEqual(44);

      const path = formPage.locator('#project-create-location-path-0');
      await path.fill('/Users/nathan/code/ne');
      const suggestion = formPage.getByTestId('project-location-suggestion-0-0');
      await expect(suggestion).toContainText('nession');
      const suggestionBox = await suggestion.boundingBox();
      expect(suggestionBox?.height ?? 0).toBeGreaterThanOrEqual(44);
      await suggestion.click();
      await expect(path).toHaveValue('/Users/nathan/code/nession');
      await expect(
        formPage.getByTestId('project-location-status-0'),
      ).toContainText('Verified directory on macbook');

      await expect(formPage.getByTestId('project-location-status-0')).toBeVisible();
      expect(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= window.innerWidth + 1,
        ),
        'the narrow page never scrolls horizontally',
      ).toBe(true);

      await formPage.getByTestId('project-location-browse-0').click();
      await expect(formPage.getByTestId('project-location-browser-0')).toBeVisible();
      await formPage.getByTestId('project-location-browse-cancel-0').click();
      await expect(path).toHaveValue('/Users/nathan/code/nession');

      await formPage.getByTestId('project-create-submit').click();
      await expect(page.getByTestId('project-detail-title')).toHaveText(
        `App Picker ${width}`,
      );
    });
  }
});
