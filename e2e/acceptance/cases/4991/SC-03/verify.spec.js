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

test('SC-03: same-principal preparations and an observer preserve a competing controller', async ({ page, context }) => {
  const { runtime, sha } = verifiedRuntime('SC-03');
  const routes = await installRouteFixture(context, runtime);
  await createAndAttach(page, expect, runtime, 'route-controller', 'Auto', null);
  await printMarker(page, expect, 'route-controller-before');
  const info = routes.attachInfo;
  expect(info?.p2p_preparation_safe).toBe(true);
  const observed = await page.evaluate(async ({ url, token, sessionName }) => {
    async function open() {
      const socket = new WebSocket(url);
      await new Promise((resolve, reject) => {
        socket.addEventListener('open', resolve, { once: true });
        socket.addEventListener('error', reject, { once: true });
      });
      return socket;
    }
    function request(socket, msg_type, payload) {
      const id = crypto.randomUUID();
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          socket.removeEventListener('message', onMessage);
          reject(new Error('Agent response timed out'));
        }, 5000);
        function onMessage(event) {
          if (typeof event.data !== 'string') return;
          const envelope = JSON.parse(event.data);
          if (envelope.id !== id) return;
          clearTimeout(timer);
          socket.removeEventListener('message', onMessage);
          resolve(envelope.payload);
        }
        socket.addEventListener('message', onMessage);
        socket.send(JSON.stringify({ msg_type, id, timestamp: Date.now(), payload }));
      });
    }
    const peers = await Promise.all([open(), open(), open()]);
    try {
      const sameClient = 'case-competing-browser';
      const auth = await Promise.all(peers.map((socket) => request(socket, 'client.auth', {
        auth_token: token, client_id: sameClient,
      })));
      const attach = await request(peers[2], 'agent.attach', {
        session_name: sessionName, subscription_id: crypto.randomUUID(),
        size_known: false, needs_bootstrap: false,
      });
      peers[0].close();
      peers[1].close();
      const detached = await request(peers[2], 'agent.detach', { session_name: sessionName });
      return { auth: auth.map((reply) => reply.status), role: attach.control_role, detached: detached.session_name };
    } finally {
      for (const socket of peers) socket.close();
    }
  }, {
    url: 'ws://127.0.0.1:' + runtime.agent_port + '/ws',
    token: info.agent_token,
    sessionName: info.session_name,
  });
  expect(observed.auth).toEqual(['success', 'success', 'success']);
  expect(observed.role).toBe('observer');
  expect(observed.detached).toBe(info.session_name);
  await printMarker(page, expect, 'route-controller-after');
  console.log('CASE_EVIDENCE ' + JSON.stringify({
    target_sha: sha, auth_preparations: observed.auth.length, observer_role: observed.role,
    incumbent_output_after_prepare_cleanup: true,
  }));
});
