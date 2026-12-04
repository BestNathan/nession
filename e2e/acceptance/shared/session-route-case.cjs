'use strict';

const { command, countInBuffer } = require('./foreground-resume-browser.cjs');

function frame(raw) {
  try { return typeof raw === 'string' ? JSON.parse(raw) : null; }
  catch { return null; }
}

/**
 * Only the test fixture addresses and deliberate fault points are replaced.
 * The healthy P2P candidate and Relay forward the real Server/Agent frames.
 */
async function installRouteFixture(context, runtime) {
  const serverUrl = 'ws://127.0.0.1:' + runtime.server_port + '/ws';
  const agentUrl = 'ws://127.0.0.1:' + runtime.agent_port + '/ws';
  const state = {
    holdCandidates: false,
    holdInfo: false,
    infoReplies: [],
    holdRelayReady: false,
    holdAttachReply: false,
    holdDetachReply: false,
    candidateAuths: [],
    closedCandidates: [],
    routeCommits: [],
    staleFrames: [],
    roles: [],
    relayBegin: null,
    relaySocket: null,
    relayEndReply: null,
    heldAttach: null,
    detachConfirmed: false,
    heldDetach: null,
    heldRelay: null,
    latestWinner: null,
    attachInfo: null,
  };
  await context.route('**/nession-4991-probe', (route) => route.fulfill({
    status: 404,
    headers: { 'Access-Control-Allow-Origin': '*' },
  }));
  await context.routeWebSocket(serverUrl, (browser) => {
    const server = browser.connectToServer();
    browser.onMessage((raw) => {
      const message = frame(raw);
      if (message?.msg_type === 'server.session.relay.begin') {
        state.routeCommits.push('relay');
        state.relayBegin = message;
        state.relaySocket = server;
      }
      server.send(raw);
    });
    server.onMessage((raw) => {
      const message = frame(raw);
      if (message?.msg_type === 'server.session.relay.ready' && state.holdRelayReady) {
        state.heldRelay = () => browser.send(raw);
        return;
      }
      if (message?.msg_type === 'server.session.relay.end') { state.relayEndReply = message; }
      const payload = message?.payload;
      if (message?.msg_type === 'server.session.attach' && payload?.mode === 'p2p') {
        // Preserve the real Server's capability, credential and Session.
        state.attachInfo = payload;
        const addresses = [1, 2, 3].map((slot) => ({
          url: agentUrl + '?race_slot=' + slot,
          probe_url: 'http://127.0.0.1:' + runtime.agent_port + '/nession-4991-probe',
          label: 'Candidate ' + slot,
          network_type: 'lan',
          priority: slot,
          status: 'reachable',
        }));
        const send = () => browser.send(JSON.stringify({ ...message, payload: { ...payload, addresses } }));
        if (state.holdInfo) {
          state.infoReplies.push(send);
        } else {
          send();
        }
        return;
      }
      browser.send(raw);
    });
  });
  await context.routeWebSocket((url) => url.href.startsWith(agentUrl + '?race_slot='), (browser) => {
    const slot = Number(new URL(browser.url()).searchParams.get('race_slot'));
    const hold = slot !== 3 || state.holdCandidates;
    const server = hold ? null : browser.connectToServer();
    if (!server) { browser.onClose(() => { state.closedCandidates.push(slot); }); }
    if (server) { state.latestWinner = { browser, server }; }
    let attachId;
    let detachId;
    browser.onMessage((raw) => {
      const message = frame(raw);
      if (message?.msg_type === 'client.auth') { state.candidateAuths.push(slot); }
      if (detachId && [
        'agent.terminal.input', 'agent.terminal.resize', 'agent.terminal.output.applied',
        'client.terminal.output.progress',
      ].includes(message?.msg_type)) { state.staleFrames.push(message.msg_type); }
      if (message?.msg_type === 'agent.attach') {
        attachId = message.id;
        state.routeCommits.push('p2p');
      }
      if (message?.msg_type === 'agent.detach') {
        detachId = message.id;
        state.routeCommits.push('retire-p2p');
      }
      server?.send(raw);
    });
    server?.onMessage((raw) => {
      const message = frame(raw);
      if (detachId && message?.id === detachId && message?.msg_type === 'ok') {
        state.detachConfirmed = true;
        if (state.holdDetachReply) {
          state.heldDetach = () => browser.send(raw);
          return;
        }
      }
      if (message?.id === attachId && attachId && message?.msg_type === 'ok') {
        state.roles.push(message.payload.control_role);
      }
      if (message?.id === attachId && state.holdAttachReply && attachId) {
        state.heldAttach = () => browser.send(raw);
        return;
      }
      browser.send(raw);
    });
  });
  return state;
}

async function printMarker(page, expect, label) {
  await command(page, "printf '" + label + "-%s\\n' 4991");
  await expect.poll(() => countInBuffer(page, label + '-4991'), { timeout: 15000 }).toBe(1);
}

module.exports = { installRouteFixture, printMarker };
