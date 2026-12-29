'use strict';
// #4601 SC-04: in a real Server+Agent+multi-tmux stack, an existing legacy
// Session on an enrolled external server is attachable with unchanged tmux
// server/pane PIDs, native ids, cwd and scrollback, across an Agent restart.
// Create still defaults to the primary even when the external server holds the
// same Session name. Nothing restarts an implicit server or creates a Session
// on the discovered one.
const {
  assert,
  fs,
  path,
  mkdtempRoot,
  startTmuxServer,
  tmuxQuery,
  tmuxList,
  sendKeys,
  capturePane,
  stopTmux,
  discoveryConfigLines,
  emitCaseResult,
} = require('../../../shared/tmux-discovery-cases.cjs');
const {
  startEndpointStack,
  openFrames,
  authenticateServer,
  authenticateAgent,
  waitForAgentOnline,
} = require('../../../shared/endpoint-token-cases.cjs');

const SERVER_TOKEN = 'server-token-4601-sc04';
const AGENT_TOKEN = 'agent-token-4601-sc04';
const AGENT_ID = 'multi-tmux';

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitFor(check, label, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await check();
    if (last) return last;
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${label}; last=${JSON.stringify(last)}`);
}

(async () => {
  const world = mkdtempRoot('nession-mock-4601-sc04');
  const primarySocket = path.join(world, 'primary', 'tmux.sock');
  const externalSocket = path.join(world, 'external', 'tmux.sock');
  let stack;
  let server;
  try {
    startTmuxServer(primarySocket, 'primary-anchor', 'sleep 300');
    startTmuxServer(externalSocket, 'shared', 'bash');
    sendKeys(externalSocket, 'shared', 'printf "legacy-history-marker\\n"');
    await sleep(300);

    const externalPid = Number(tmuxQuery(externalSocket, '#{pid}'));
    const externalNative = tmuxQuery(externalSocket, '#{session_id}');
    const externalPanePid = tmuxQuery(externalSocket, '#{pane_pid}');
    const externalCwd = tmuxQuery(externalSocket, '#{pane_current_path}');
    const externalBefore = tmuxList(externalSocket);
    const scrollbackBefore = capturePane(externalSocket, 'shared');
    assert.ok(scrollbackBefore.includes('legacy-history-marker'));

    const discovery = discoveryConfigLines({
      scanStandardDirectories: false,
      extraSocketPaths: [externalSocket],
      allowSocketPaths: [externalSocket],
      admission: 'allowlist',
      scanIntervalSecs: 1,
    });
    stack = await startEndpointStack({
      serverToken: SERVER_TOKEN,
      agents: [{ agentId: AGENT_ID, agentToken: AGENT_TOKEN }],
      agentConfigExtra: discovery,
      tmuxSocket: primarySocket,
    });
    await waitForAgentOnline(stack, AGENT_ID);
    server = await openFrames(stack.serverUrl);
    const auth = await authenticateServer(server, SERVER_TOKEN, ['session.scoped_id.v1']);
    assert.equal(auth.status, 'success');

    const sessions = async () => {
      const reply = await server.request('server.session.list', {}, 20_000);
      return reply.payload.sessions || [];
    };
    const externalRow = (rows) =>
      rows.find(
        (row) =>
          row.server_instance_id &&
          row.session_name === 'shared' &&
          row.native_session_id === externalNative,
      );

    const firstRow = await waitFor(async () => externalRow(await sessions()), 'the scoped external row');
    assert.ok(firstRow.session_id.startsWith('s1_'));

    const attachInfo = async (row) => {
      // A restarted Agent re-registers asynchronously; the Server refuses a
      // direct attach until it has synchronized the Agent's durable token.
      // Retry the attach handshake rather than treating a registration beat
      // as a refusal.
      const deadline = Date.now() + 20_000;
      let last = null;
      while (Date.now() < deadline) {
        last = (
          await server.request(
            'server.session.attach',
            { session_id: row.session_id, preferred_mode: 'p2p' },
            20_000,
          )
        ).payload;
        if (last.status === 'success') return last;
        await sleep(250);
      }
      assert.fail(last ? last.message ?? JSON.stringify(last) : 'attach never answered');
    };

    const attachScoped = async (row) => {
      const info = await attachInfo(row);
      assert.equal(info.session_name, row.session_id, 'the Agent route is the opaque id');
      const agent = await openFrames(info.agent_address);
      const agentAuth = await authenticateAgent(agent, info.agent_token, 'case-client', ['session.scoped_id.v1']);
      assert.equal(agentAuth.payload.status, 'success');
      const attached = await agent.request(
        'agent.attach',
        {
          session_name: info.session_name,
          width: 120,
          height: 30,
          // Not measured: inherit the pane size so the attach is a geometry
          // no-op for this Case.
          size_known: false,
          needs_bootstrap: true,
        },
        20_000,
      );
      assert.equal(attached.msg_type, 'ok', JSON.stringify(attached.payload));
      assert.equal(attached.payload.session_name, row.session_id);
      return agent;
    };

    // Attach the existing external Session and type into it.
    let agentWs = await attachScoped(firstRow);
    const marker = `scoped-attach-${Date.now()}`;
    const input = await agentWs.request(
      'agent.terminal.input',
      { session_name: firstRow.session_id, data: Buffer.from(`${marker}\n`).toString('base64') },
      20_000,
    );
    assert.equal(input.msg_type, 'ok', JSON.stringify(input.payload));
    const sawMarker = await waitFor(async () => {
      try {
        const captured = capturePane(externalSocket, 'shared');
        return captured.includes(marker) ? captured : null;
      } catch {
        return null;
      }
    }, 'the typed marker in the external pane');
    assert.ok(sawMarker.includes('legacy-history-marker'), 'scrollback was preserved');
    // Let the backend settle before detaching.
    await sleep(200);
    await agentWs.request('agent.detach', { session_name: firstRow.session_id }, 15_000);
    agentWs.close();

    // The target identity survived the attach: same server, native id, pane
    // and cwd; the workload is still running.
    assert.equal(Number(tmuxQuery(externalSocket, '#{pid}')), externalPid);
    assert.equal(tmuxQuery(externalSocket, '#{session_id}'), externalNative);
    assert.equal(tmuxQuery(externalSocket, '#{pane_pid}'), externalPanePid);
    assert.equal(tmuxQuery(externalSocket, '#{pane_current_path}'), externalCwd);
    process.kill(externalPanePid, 0);

    // Create defaults to the primary even when the external server holds the
    // same name; the discovered server gains no Session.
    const created = await server.request(
      'server.session.create',
      { agent_id: AGENT_ID, name: 'shared' },
      30_000,
    );
    assert.equal(created.payload.success, true, created.payload.error ?? 'create refused');
    await waitFor(async () => {
      const names = tmuxList(primarySocket)
        .split('\n')
        .map((line) => line.split(':')[0]);
      return names.includes('shared');
    }, 'the created primary Session');
    assert.equal(tmuxList(externalSocket), externalBefore, 'the external server gained no Session');

    const bothRows = await waitFor(async () => {
      const rows = await sessions();
      const scoped = externalRow(rows);
      const primary = rows.find(
        (row) => row.session_name === 'shared' && !row.server_instance_id,
      );
      return scoped && primary ? { scoped, primary } : null;
    }, 'two same-name rows with distinct identities');
    assert.notEqual(bothRows.scoped.session_id, bothRows.primary.session_id);
    assert.equal(bothRows.scoped.session_id, firstRow.session_id);

    // Across an Agent restart the same scoped identity is republished and the
    // external Session is attachable again, unchanged.
    await stack.restartAgent(0);
    await waitForAgentOnline(stack, AGENT_ID);
    const afterRestart = await waitFor(
      async () => externalRow(await sessions()),
      'the scoped row after the Agent restart',
    );
    assert.equal(afterRestart.session_id, firstRow.session_id);
    assert.equal(afterRestart.instance_id, firstRow.instance_id);
    assert.equal(afterRestart.native_session_id, externalNative);

    agentWs = await attachScoped(afterRestart);
    await sleep(200);
    await agentWs.request('agent.detach', { session_name: afterRestart.session_id }, 15_000);
    agentWs.close();

    assert.equal(Number(tmuxQuery(externalSocket, '#{pid}')), externalPid);
    assert.equal(tmuxQuery(externalSocket, '#{session_id}'), externalNative);
    assert.equal(tmuxQuery(externalSocket, '#{pane_pid}'), externalPanePid);
    assert.equal(tmuxQuery(externalSocket, '#{pane_current_path}'), externalCwd);
    assert.ok(capturePane(externalSocket, 'shared').includes('legacy-history-marker'));

    emitCaseResult({
      cover: 'SC-04',
      summary: "A real Server+Agent stack attaches an existing external legacy Session with unchanged identity and scrollback across an Agent restart; create stays on the primary.",
        checks: [
          'external legacy Session attachable through the Server identity',
          'input reached the external pane; scrollback preserved',
          'server/native/pane/cwd unchanged across attach',
          'create with a colliding name went to the primary only',
          'same scoped identity and attachment survive an Agent restart',
        ],
    });
  } finally {
    if (server) server.close();
    if (stack) await stack.stop();
    stopTmux(primarySocket);
    stopTmux(externalSocket);
    fs.rmSync(world, { recursive: true, force: true });
  }
})().catch((error) => {
  // Emit the driver's failure envelope: an assertion failure is a Fail with a
  // single-line summary, not an unparseable verifier.
  const summary =
    'SC-04: ' + String(error && error.message ? error.message : error).split('\n')[0];
  process.stdout.write(JSON.stringify({ status: 'fail', summary, evidence: [] }) + '\n');
  console.error(error);
  process.exit(1);
});
