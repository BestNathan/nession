'use strict';
// #4711 SC-05: the open Environment surfaces converge on another client's
// identity-only invalidation without a remount; unavailable is explicit and
// disables mutation; Cancel changes nothing; a late binding answer from Session
// A cannot close or toast into Session B's draft.
const { test, expect } = require('@playwright/test');
const { verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');

const STAGING_ROW = 'env-profile-row-server::staging.env';
const PROD_KEY = 'agent:devbox-01:prod.env';

async function openPeek(page) {
  await page.getByTestId('capsule-capability-more').click();
  await page.getByTestId('capsule-capability-picker-env').click();
  await expect(page.getByTestId('env-peek')).toBeVisible();
}

test('SC-05: invalidation converges in place; unavailable is explicit; Cancel and Session switch are safe', async ({
  page,
}) => {
  test.setTimeout(180_000);
  const { sha } = verifiedRuntime('SC-05');
  await page.setViewportSize({ width: 1440, height: 900 });

  // Another client commits a revision while the Peek is open.
  await page.goto('/#/fixture');
  await page.getByTestId('capsule-shell').waitFor();
  await openPeek(page);
  await expect(page.getByTestId('env-peek-status-title')).toHaveText('In sync');
  await page.getByTestId('capsule-capability-projection').evaluate((element) => {
    element.dataset.stableProbe = 'kept';
  });
  await page.evaluate(() => {
    window.fixtureEnv?.applyExternalBinding(
      [{ name: 'staging.env', source: 'server' }],
      5,
      'pending_shell',
    );
  });
  await expect(page.getByTestId('env-peek-status-title')).toHaveText(
    'Waiting for the next shell prompt',
  );
  await expect(page.getByTestId('env-peek-managed')).toContainText(
    'Applied revision 5',
  );
  // The same Peek host element survived: an in-place invalidation, not a
  // remount of the projection.
  await expect(page.getByTestId('capsule-capability-projection')).toHaveAttribute(
    'data-stable-probe',
    'kept',
  );

  // Unavailable is explicit, offers recovery, and mutation is disabled. A
  // fixture scenario switch reloads so the scenario is installed before the
  // capability reads it (a query-only hash change does not remount).
  await page.goto('/#/fixture?env=unavailable');
  await page.reload();
  await page.getByTestId('capsule-shell').waitFor();
  await openPeek(page);
  await expect(page.getByTestId('env-peek-status-title')).toHaveText(
    'Status unavailable',
  );
  await expect(page.getByTestId('env-peek-retry')).toBeEnabled();
  await expect(page.getByTestId('env-peek-manage')).toBeDisabled();

  // Cancel sends nothing and leaves the Session binding as it was.
  await page.goto('/#/fixture/workspace?capability=env');
  await page.reload();
  await page.getByTestId('env-profile-list').waitFor();
  await expect(page.getByTestId('env-session-status')).toHaveAttribute(
    'data-status',
    'in_sync',
  );
  await page.getByTestId('env-manage-binding').click();
  await page.getByTestId(`env-draft-add-${PROD_KEY}`).click();
  await page.getByTestId('env-draft-cancel').click();
  await expect(page.getByTestId('env-session-environment')).toBeVisible();
  await expect(page.getByTestId('env-session-status')).toHaveAttribute(
    'data-status',
    'in_sync',
  );
  await expect(page.getByTestId('env-session-profiles')).toContainText('staging.env');

  // An answer that belongs to Session A must never toast or close Session B's
  // draft. The fixture holds A's reply while the active Session changes.
  await page.goto(
    '/#/fixture/workspace?capability=env&env=deferred-binding&git=selection-overlap',
  );
  await page.reload();
  await page.getByTestId('env-profile-list').waitFor();
  await page.getByTestId('env-manage-binding').click();
  await page.getByTestId(`env-draft-add-${PROD_KEY}`).click();
  await page.getByTestId('env-draft-apply').click();
  await expect
    .poll(() =>
      page.evaluate(() => window.fixtureEnvBinding?.isHeld() ?? false),
    )
    .toBe(true);
  await page.evaluate(() => {
    window.fixtureGitSelectSession?.('devbox-01:design-system');
  });
  await expect(page.getByTestId('env-binding-draft')).toHaveCount(0);
  await page.getByTestId('env-manage-binding').click();
  await page.getByTestId(`env-draft-add-${PROD_KEY}`).click();
  await expect(page.getByTestId('env-draft-apply')).toBeEnabled();
  await page.evaluate(() => {
    window.fixtureEnvBinding?.releaseBinding();
  });
  await expect(page.getByTestId('env-binding-draft')).toBeVisible();
  await expect(page.getByTestId('env-draft-apply')).toBeEnabled();
  await expect(page.getByText('A-only late warning')).toHaveCount(0);

  test.info().annotations.push({
    type: 'evidence',
    description:
      'exact SHA ' + sha + ': Web 1440x900 — an external revision invalidation moved the open ' +
      'Peek from in_sync/revision 3 to pending_shell/revision 5 on the SAME projection host ' +
      'element; unavailable was explicit with Retry and disabled Manage; Cancel left the ' +
      'in-sync binding and staging.env selection unchanged; Session A\'s held binding reply ' +
      'did not close Session B\'s dirty draft, enable it early, or surface A\'s late warning',
  });
});
