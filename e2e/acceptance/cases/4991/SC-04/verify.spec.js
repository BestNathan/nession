'use strict';

const { test, expect } = require('@playwright/test');
const {
  createAndAttach, countInBuffer, verifiedRuntime,
} = require('../../../shared/foreground-resume-browser.cjs');
const { installRouteFixture, printMarker } = require('../../../shared/session-route-case.cjs');

for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
  test.describe('viewport ' + viewport.width, () => {
    test.use({ viewport, hasTouch: viewport.width < 500 });

    test('SC-04: recovery keeps the mounted terminal, and deep-link restore uses Auto', async ({ page, context }) => {
      const { runtime, sha } = verifiedRuntime('SC-04');
      const routes = await installRouteFixture(context, runtime);
      const experience = viewport.width < 500 ? 'app' : 'web';
      await createAndAttach(page, expect, runtime, 'route-browser', 'Auto', null, experience);
      await printMarker(page, expect, 'route-before');
      const terminal = page.locator('.xterm');
      const route = page.url();
      await expect(terminal).toHaveAttribute('data-1213-case-instance', 'original');

      await page.evaluate(() => {
        window.dispatchEvent(new Event('offline'));
        window.dispatchEvent(new Event('online'));
      });
      // Playwright closes this routed leg through Chromium's client WebSocket API.
      // Use an application close code so Chromium dispatches the close event.
      await routes.latestWinner.server.close({ code: 4011, reason: 'fixture-network-loss' });
      await expect.poll(() => routes.routeCommits.length, { timeout: 15000 }).toBe(2);
      await expect(page.getByTestId('terminal-connecting')).toBeHidden({ timeout: 15000 });
      await expect(terminal).toHaveAttribute('data-1213-case-instance', 'original');
      expect(page.url()).toBe(route);
      await printMarker(page, expect, 'route-after');
      expect(await countInBuffer(page, 'route-before-4991')).toBe(1);

      await page.reload();
      await expect(terminal).toBeVisible({ timeout: 20000 });
      await expect.poll(() => routes.routeCommits.length, { timeout: 20000 }).toBe(3);
      await expect(page.getByTestId('terminal-connecting')).toBeHidden({ timeout: 15000 });
      await printMarker(page, expect, 'route-deep-link');
      console.log('CASE_EVIDENCE ' + JSON.stringify({
        target_sha: sha, viewport: viewport.width, experience, same_renderer_after_loss: true,
        transport_commits: routes.routeCommits, rendered_new_input_after_restore: true,
      }));
    });
  });
}

test('SC-04: a bounded unavailable state keeps the terminal and manual Retry restores it', async ({ page, context }) => {
  const { runtime, sha } = verifiedRuntime('SC-04');
  const routes = await installRouteFixture(context, runtime);
  routes.holdCandidates = true;
  routes.holdRelayReady = true;
  await createAndAttach(page, expect, runtime, 'route-unavailable', 'Auto', null);
  await expect.poll(() => Boolean(routes.relayEndReply)).toBe(true);
  expect(routes.routeCommits).toEqual(['relay']);
  const terminal = page.locator('.xterm');
  await expect(terminal).toHaveAttribute('data-1213-case-instance', 'original');
  routes.holdCandidates = false;
  routes.holdRelayReady = false;
  await page.getByTestId('terminal-pane').getByRole('button', { name: 'Retry' }).click();
  await expect.poll(() => routes.routeCommits, { timeout: 20000 }).toEqual(['relay', 'p2p']);
  await printMarker(page, expect, 'route-online');
  await expect(terminal).toHaveAttribute('data-1213-case-instance', 'original');
  console.log('CASE_EVIDENCE ' + JSON.stringify({
    target_sha: sha, unavailable_exited_spinner: true,
    relay_retired_before_retry: true, same_renderer_after_manual_retry: true,
  }));
});

test('SC-04: saved-profile A→B→A ignores the earlier A discovery', async ({ page, context }) => {
  const { runtime, sha } = verifiedRuntime('SC-04');
  const routes = await installRouteFixture(context, runtime);
  const first = await createAndAttach(page, expect, runtime, 'switch-a', 'Auto', null);
  const second = await createAndAttach(page, expect, runtime, 'switch-b', 'Auto', null);
  const activeUrl = page.url();
  const oldCommitCount = routes.routeCommits.length;
  routes.holdInfo = true;
  const row = (name) =>
    page.locator('[data-testid="session-item-row"]', { hasText: name }).getByRole('button').first();

  await row(first.name).click();
  await expect.poll(() => routes.infoReplies.length).toBe(1);
  await row(second.name).click();
  await row(first.name).click();
  await expect.poll(() => routes.infoReplies.length).toBe(2);
  const [stale, current] = routes.infoReplies;
  stale();
  expect(page.url()).toBe(activeUrl);
  expect(routes.routeCommits).toHaveLength(oldCommitCount);
  current();
  await expect.poll(() => decodeURIComponent(page.url())).toContain(first.name);
  await expect.poll(() => routes.routeCommits.length).toBe(oldCommitCount + 1);
  await printMarker(page, expect, 'route-switch-current');
  console.log('CASE_EVIDENCE ' + JSON.stringify({
    target_sha: sha, saved_profile_fast_path: true,
    superseded_discovery_did_not_commit: true, new_commits: 1,
  }));
});
