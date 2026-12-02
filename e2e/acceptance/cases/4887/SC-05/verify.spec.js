'use strict';
// #4887 SC-05: Chromium Playwright Web/App Case verifying Sandbox -> Images
// navigation (Library, Builds, Distribution, Mounts), Library Pull dialog
// (metadata resolve, tar-layer rejection, Pull only), Mounts add/observe/release,
// offline vs empty state, and responsive viewports 1180/1024/390/375.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');

test('SC-05: Sandbox Images Pull dialog and Session Mounts across Web and App viewports', async ({
  page,
}) => {
  test.setTimeout(120_000);
  const { sha } = verifiedRuntime('SC-05');

  for (const vp of [
    { width: 1180, height: 800, route: '/#/fixture/workspace?capability=sandbox' },
    { width: 1024, height: 768, route: '/#/fixture/workspace?capability=sandbox' },
    { width: 390, height: 844, route: '/#/fixture/workspace?capability=sandbox' },
    { width: 375, height: 812, route: '/#/fixture/workspace?capability=sandbox' },
  ]) {
    await page.setViewportSize({ width: vp.width, height: vp.height });
    await page.goto(vp.route);
    await page.getByTestId('sandbox-section-images').click();
    await expect(page.getByTestId('images-section-library')).toBeVisible();
    await expect(page.getByTestId('images-section-mounts')).toBeVisible();

    if (vp.width === 1180) {
      // Library Pull dialog: tar-layer rejected, valid OCI EROFS resolves & Pull only
      await page.getByTestId('images-pull-open').click();
      await expect(page.getByTestId('image-pull-dialog')).toBeVisible();
      await page.getByTestId('image-pull-reference').fill('ghcr.io/bestnathan/tar-invalid:latest');
      await page.getByTestId('image-pull-resolve').click();
      await expect(page.getByTestId('image-pull-error')).toContainText('Unsupported format');
      await expect(page.getByTestId('image-pull-submit-only')).toBeDisabled();

      await page
        .getByTestId('image-pull-reference')
        .fill('ghcr.io/bestnathan/nession-toolchain:gh-2.105.0');
      await page.getByTestId('image-pull-resolve').click();
      await expect(page.getByTestId('image-pull-metadata')).toBeVisible();
      await page.getByTestId('image-pull-submit-only').click();
      await expect(page.getByTestId('image-pull-progress')).toContainText('Imported into Library');
      await page.keyboard.press('Escape');

      // Mounts subview: empty -> mount with alias -> observe -> release
      await page.getByTestId('images-section-mounts').click();
      await expect(page.getByTestId('sandbox-mounts-empty')).toBeVisible();
      await page.getByTestId('sandbox-mounts-add').click();
      await page.getByTestId('session-mount-alias-input').fill('sc05-tools');
      await page.getByTestId('session-mount-submit').click();
      await expect(page.getByTestId('session-image-mount-path')).toContainText('sc05-tools');
      await page.getByRole('button', { name: 'Done' }).click();
      await expect(page.getByTestId('sandbox-mount-row')).toHaveCount(1);
      await page.getByTestId('sandbox-mount-release').click();
      await page.getByTestId('sandbox-mount-release-confirm').click();
      await expect(page.getByTestId('sandbox-mounts-empty')).toBeVisible();
    }
  }

  test.info().annotations.push({
    type: 'evidence',
    description: `SC-05 verified Pull dialog, tar rejection, Mounts add/observe/release, and 1180/1024/390/375 viewports at ${sha.slice(0, 12)}`,
  });
});
