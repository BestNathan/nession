'use strict';
// #4711 SC-01: Web and App offer Environment in the Context Capsule for a
// focused Session (including an empty binding); selecting it opens the
// host-owned Peek with the observed status, ordered profiles, applied revision
// and managed-key count; Manage binding lands on the same Session's existing
// Workspace editor and returning preserves the Terminal. A Session-less route
// offers no Environment projection.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');

const SESSION_NAME = 'fix-terminal-reconnect';

async function openEnvironmentPeek(page) {
  await page.getByTestId('capsule-capability-more').click();
  const row = page.getByTestId('capsule-capability-picker-env');
  await expect(row).toBeVisible();
  await row.click();
  await expect(page.getByTestId('capsule-capability-projection')).toHaveAttribute(
    'data-capability',
    'env',
  );
  await expect(page.getByTestId('env-peek')).toBeVisible();
}

function boxOf(locator) {
  return locator.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    return [rect.left, rect.top, rect.width, rect.height].map((value) =>
      Math.round(value),
    );
  });
}

test('SC-01: Environment Peek preserves the Session, Terminal and resting Capsule', async ({
  page,
}) => {
  test.setTimeout(120_000);
  const { sha } = verifiedRuntime('SC-01');

  // Web ---------------------------------------------------------------
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/fixture');
  await page.getByTestId('capsule-shell').waitFor();
  const capsule = page.getByTestId('capsule-shell');
  const capsuleBefore = await boxOf(capsule);
  const selectedSession = page.getByTestId(
    'session-item-devbox-01:' + SESSION_NAME,
  );
  if ((await selectedSession.count()) > 0) {
    await expect(selectedSession).toHaveAttribute('aria-current', 'true');
  }

  await openEnvironmentPeek(page);
  await expect(page.getByTestId('env-peek-status-title')).toHaveText('In sync');
  await expect(page.getByTestId('env-peek')).toContainText('1 profile');
  await expect(page.getByTestId('env-peek-managed')).toContainText(
    'Applied revision 3',
  );
  await expect(page.getByTestId('env-peek-managed')).toContainText('6 managed keys');
  await expect(page.getByTestId('capsule-shell')).toBeVisible();
  // Opening the upper surface does not move the resting composer.
  expect(await boxOf(capsule)).toEqual(capsuleBefore);

  await page.getByTestId('env-peek-manage').click();
  await expect(page.getByTestId('env-workspace')).toBeVisible();
  await expect(page.getByTestId('env-binding-draft')).toBeVisible();
  // The Session overview's profile selection is replaced by the ordered draft;
  // the Workspace itself (and its profile navigator) is the existing Session
  // Environment surface, not a duplicate editor.
  await expect(page.getByTestId('env-session-profiles')).toHaveCount(0);
  await expect(page.getByTestId('env-profile-editor')).toHaveCount(0);

  await page.getByTestId('surface-action-open-terminal').click();
  await expect(capsule).toBeVisible();
  expect(await boxOf(capsule)).toEqual(capsuleBefore);

  // Empty binding is still configurable. A fixture scenario switch reloads so
  // the scenario is installed before the capability reads it.
  await page.goto('/#/fixture?env=empty');
  await page.reload();
  await page.getByTestId('capsule-shell').waitFor();
  await openEnvironmentPeek(page);
  await expect(page.getByTestId('env-peek-empty')).toBeVisible();
  await expect(page.getByTestId('env-peek-manage')).toBeEnabled();
  await page.getByTestId('env-peek-manage').click();
  await expect(page.getByTestId('env-binding-draft')).toBeVisible();
  await expect(page.getByTestId('env-draft-empty')).toBeVisible();

  // App ---------------------------------------------------------------
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/fixture/app');
  await page.reload();
  await page.getByTestId('app-layer-root').waitFor();
  await expect(page.getByTestId('session-header-line')).toContainText(SESSION_NAME);
  await openEnvironmentPeek(page);
  await expect(page.getByTestId('env-peek-status-title')).toHaveText('In sync');
  await page.getByTestId('env-peek-manage').click();
  await expect(page.getByTestId('env-binding-draft')).toBeVisible();
  await expect(page.getByTestId('app-page-header')).toContainText('Manage binding');
  await expect(page.getByTestId('app-page-header')).toHaveCount(1);
  await page.getByTestId('app-page-back').click();
  await expect(page.getByTestId('capsule-shell')).toBeVisible();
  await expect(page.getByTestId('session-header-line')).toContainText(SESSION_NAME);

  // No Session, no Session Environment projection.
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/fixture?sessions=none');
  await page.reload();
  const trigger = page.getByTestId('capsule-capability-more');
  if ((await trigger.count()) > 0) {
    await trigger.click();
    await expect(page.getByTestId('capsule-capability-picker-env')).toHaveCount(0);
  } else {
    await expect(trigger).toHaveCount(0);
  }

  test.info().annotations.push({
    type: 'evidence',
    description:
      'exact SHA ' + sha + ': Web 1440x900 + -> Environment opened the host-owned Peek ' +
      '(in sync, 1 profile, applied revision 3, 6 managed keys) without moving the resting ' +
      'Capsule; Manage binding opened the Session draft with no profile navigator and Terminal ' +
      'return restored the same capsule box; the empty binding was configurable; App 390x844 ' +
      'kept one page header/Back across Manage binding and returned to the same Session/Terminal; ' +
      'a Session-less route offered no Environment projection',
  });
});
