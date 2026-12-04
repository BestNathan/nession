'use strict';

const { test, expect } = require('@playwright/test');
const { createAndAttach, verifiedRuntime } = require('../../../shared/foreground-resume-browser.cjs');
const { installRouteFixture, printMarker } = require('../../../shared/session-route-case.cjs');

test('SC-03: only the authenticated winner commits on the real Agent', async ({ page, context }) => {
  const { runtime, sha } = verifiedRuntime('SC-03');
  const routes = await installRouteFixture(context, runtime);
  await createAndAttach(page, expect, runtime, 'route-commit', 'Auto', null);
  expect(routes.candidateAuths).toEqual([1, 2, 3]);
  expect(routes.routeCommits).toEqual(['p2p']);
  await expect.poll(() => [...routes.closedCandidates].sort()).toEqual([1, 2]);
  await printMarker(page, expect, 'route-commit');
  console.log('CASE_EVIDENCE ' + JSON.stringify({
    target_sha: sha, auth_candidates: routes.candidateAuths,
    commits: routes.routeCommits, terminal_output_count: 1,
  }));
});

test('SC-03: early Relay waits for the exact Agent readiness receipt', async ({ page, context }) => {
  const { runtime, sha } = verifiedRuntime('SC-03');
  const routes = await installRouteFixture(context, runtime);
  routes.holdCandidates = true;
  routes.holdRelayReady = true;
  const attaching = createAndAttach(page, expect, runtime, 'route-relay', 'Auto', null);
  await expect.poll(() => Boolean(routes.heldRelay), { timeout: 20000 }).toBe(true);
  expect(routes.routeCommits).toEqual(['relay']);
  await expect(page.getByTestId('terminal-connecting')).toBeVisible();
  routes.holdRelayReady = false;
  routes.heldRelay();
  await attaching;
  await printMarker(page, expect, 'route-relay');
  const begin = routes.relayBegin;
  const end = {
    msg_type: 'server.session.relay.end', id: 'case-retire-relay', timestamp: Date.now(),
    payload: { session_id: begin.payload.session_id, relay_request_id: begin.id },
  };
  routes.relaySocket.send(JSON.stringify({
    ...end, id: 'case-stale-end', payload: { ...end.payload, relay_request_id: 'older-begin' },
  }));
  await printMarker(page, expect, 'route-after-stale-end');
  expect(routes.relayEndReply).toBeNull();
  routes.relaySocket.send(JSON.stringify(end));
  await expect.poll(() => routes.relayEndReply?.id).toBe(end.id);
  expect(routes.relayEndReply.payload).toEqual(end.payload);
  console.log('CASE_EVIDENCE ' + JSON.stringify({
    target_sha: sha, commits: routes.routeCommits, terminal_waited_for_agent_ready: true,
    stale_end_ignored: true, scoped_retirement_acknowledged: true,
  }));
});

test('SC-03: a delayed attach receipt cannot overwrite correlated P2P retirement', async ({ page, context }) => {
  const { runtime, sha } = verifiedRuntime('SC-03');
  const routes = await installRouteFixture(context, runtime);
  routes.holdAttachReply = true;
  routes.holdDetachReply = true;
  const attaching = createAndAttach(page, expect, runtime, 'route-ambiguous', 'Auto', null);
  await expect.poll(() => Boolean(routes.heldAttach), { timeout: 20000 }).toBe(true);
  await expect.poll(() => routes.routeCommits, { timeout: 6000 }).toEqual(['p2p', 'retire-p2p']);
  await expect.poll(() => Boolean(routes.heldDetach)).toBe(true);
  routes.heldAttach();
  await attaching;
  expect(routes.routeCommits).toEqual(['p2p', 'retire-p2p']);
  expect(routes.detachConfirmed).toBe(true);
  expect(routes.staleFrames).toEqual([]);
  routes.heldDetach();
  console.log('CASE_EVIDENCE ' + JSON.stringify({
    target_sha: sha, mutation_order: routes.routeCommits, no_stale_recommit: true,
  }));
});

test('SC-03: preparations and observer attachment preserve a competing controller', async ({ page, context, browser }) => {
  const { runtime, sha } = verifiedRuntime('SC-03');
  await installRouteFixture(context, runtime);
  const { name } = await createAndAttach(page, expect, runtime, 'route-controller', 'Auto', null);
  await printMarker(page, expect, 'route-controller-before');
  const observer = await browser.newContext();
  try {
    const routes = await installRouteFixture(observer, runtime);
    const observerPage = await observer.newPage();
    await observerPage.goto('/?token=e2e-test-token&server_url=' + encodeURIComponent(
      'ws://127.0.0.1:' + runtime.server_port + '/ws',
    ));
    const row = observerPage.locator('[data-testid="session-item-row"]', { hasText: name });
    await row.getByRole('button').first().click();
    const dialog = observerPage.getByRole('dialog');
    await dialog.getByRole('button', { name: /^Auto\b/ }).click();
    await dialog.getByRole('button', { name: 'Attach' }).click();
    await expect(observerPage.locator('.xterm')).toBeVisible({ timeout: 20000 });
    await expect.poll(() => routes.roles).toEqual(['observer']);
    expect(routes.routeCommits).toEqual(['p2p']);
    expect(routes.roles).toEqual(['observer']);
    await printMarker(page, expect, 'route-controller-after');
    console.log('CASE_EVIDENCE ' + JSON.stringify({
      target_sha: sha, observer_role: 'observer', incumbent_output_after_prepare_cleanup: true,
    }));
  } finally {
    await observer.close();
  }
});
