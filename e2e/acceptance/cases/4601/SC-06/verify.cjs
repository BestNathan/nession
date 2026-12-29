'use strict';
// #4601 SC-06: one server's failure, timeout, socket unlink or rebind never
// publishes another server's Sessions as gone. Only verified retirement or
// unenrollment removes visibility, and unenrollment is not a Session kill.
// Reconnect and re-enrollment are idempotent: the same scoped identity returns.
const {
  assert,
  fs,
  path,
  mkdtempRoot,
  startTmuxServer,
  tmuxQuery,
  tmuxList,
  stopTmux,
  discoveryConfigLines,
  emitCaseResult,
} = require('../../../shared/tmux-discovery-cases.cjs');
const {
  startEndpointStack,
  openFrames,
  authenticateServer,
  waitForAgentOnline,
} = require('../../../shared/endpoint-token-cases.cjs');

const SERVER_TOKEN = 'server-token-4601-sc06';
const AGENT_TOKEN = 'agent-token-4601-sc06';
const AGENT_ID = 'inventory-isolation';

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

function enrollment(socketPaths) {
  return discoveryConfigLines({
    scanStandardDirectories: false,
    extraSocketPaths: socketPaths,
    allowSocketPaths: socketPaths,
    admission: socketPaths.length ? 'allowlist' : 'none',
    scanIntervalSecs: 1,
  });
}

(async () => {
  const world = mkdtempRoot('nession-mock-4601-sc06');
  const primarySocket = path.join(world, 'primary', 'tmux.sock');
  const socketA = path.join(world, 'a', 'tmux.sock');
  const socketB = path.join(world, 'b', 'tmux.sock');
  let stack;
  let server;
  let pidA;
  let pidB;
  try {
    startTmuxServer(primarySocket, 'primary-anchor', 'sleep 300');
    startTmuxServer(socketA, 'alpha', 'sleep 300');
    startTmuxServer(socketB, 'shared', 'sleep 300');
    pidA = Number(tmuxQuery(socketA, '#{pid}'));
    pidB = Number(tmuxQuery(socketB, '#{pid}'));

    stack = await startEndpointStack({
      serverToken: SERVER_TOKEN,
      agents: [{ agentId: AGENT_ID, agentToken: AGENT_TOKEN }],
      agentConfigExtra: enrollment([socketA, socketB]),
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
    const scoped = async (name) =>
      (await sessions()).find(
        (row) => row.session_name === name && row.server_instance_id,
      );

    const alpha = await waitFor(() => scoped('alpha'), 'the alpha row');
    const shared = await waitFor(() => scoped('shared'), 'the shared row');
    assert.ok(alpha.session_id.startsWith('s1_'));
    assert.ok(shared.session_id.startsWith('s1_'));
    assert.notEqual(alpha.server_instance_id, shared.server_instance_id);

    // One server dies: its row is retired, while the other server's row is
    // present in every observation (never published gone by the failure).
    assert.equal(spawnKillServer(socketB), 0);
    await waitFor(async () => !(await scoped('shared')), 'the shared row to retire', 30_000);
    for (let sample = 0; sample < 20; sample += 1) {
      const current = await scoped('alpha');
      assert.ok(current, `alpha must survive sample ${sample}`);
      assert.equal(current.session_id, alpha.session_id);
      await sleep(250);
    }
    process.kill(pidA, 0);
    assert.ok(tmuxList(socketA).includes('alpha'));

    // Unenrollment removes visibility without touching the Session.
    await stack.restartAgent(0, { agentConfigExtra: enrollment([]) });
    await waitForAgentOnline(stack, AGENT_ID);
    await waitFor(async () => !(await scoped('alpha')), 'the unenrolled row to disappear');
    assert.ok(tmuxList(socketA).includes('alpha'), 'unenrollment did not kill the Session');
    assert.equal(Number(tmuxQuery(socketA, '#{pid}')), pidA);

    // Re-enrollment republishes the same identity (no new incarnation).
    await stack.restartAgent(0, { agentConfigExtra: enrollment([socketA]) });
    await waitForAgentOnline(stack, AGENT_ID);
    const reenrolled = await waitFor(() => scoped('alpha'), 'the re-enrolled row');
    assert.equal(reenrolled.session_id, alpha.session_id);
    assert.equal(reenrolled.instance_id, alpha.instance_id);
    assert.equal(reenrolled.native_session_id, alpha.native_session_id);

    // A vanished socket under a live process is unavailable, not absent: the
    // row must stay, and nothing is cleaned up.
    fs.rmSync(socketA);
    await sleep(4000); // at least two scan intervals
    const stillThere = await scoped('alpha');
    assert.ok(stillThere, 'an unavailable server keeps its previous rows');
    assert.equal(stillThere.session_id, alpha.session_id);
    assert.equal(stillThere.instance_id, alpha.instance_id);
    // The server process was never restarted or cleaned up by discovery.
    process.kill(pidA, 0);

    // An Agent process restart while the server is unobservable must not drop
    // the row. The Server registry is emptied (stop the Server and delete its
    // recovered DB), so the row can only return from the Agent's own durable
    // published scope, restated on the reconnect full sync.
    await stack.stopServer();
    fs.rmSync(path.join(stack.home, 'nession.db'), { force: true });
    await stack.restartServer();
    server.close();
    server = await openFrames(stack.serverUrl);
    const reauth = await authenticateServer(server, SERVER_TOKEN, ['session.scoped_id.v1']);
    assert.equal(reauth.status, 'success');
    await waitForAgentOnline(stack, AGENT_ID);
    const afterRestart = await waitFor(
      () => scoped('alpha'),
      'the unavailable row restated after the Server lost its registry',
      30_000,
    );
    assert.equal(afterRestart.session_id, stillThere.session_id);
    process.kill(pidA, 0);

    emitCaseResult({
      cover: 'SC-06',
      summary: "A server failure retires only its own rows; unavailable rows persist, unenrollment removes visibility without killing, and re-enrolment restores the same identity.",
        checks: [
          'a dead server retires only its own rows',
          'the surviving server row is stable in every sample',
          'unenrollment removes visibility without killing the Session',
          're-enrollment restores the same scoped identity',
          'a live server with an unlinked socket keeps its rows',
          'the unavailable row returns after the Server lost its registry',
        ],
    });
  } finally {
    if (server) server.close();
    if (stack) await stack.stop();
    stopTmux(primarySocket);
    if (pidA) {
      try {
        process.kill(pidA, 'SIGTERM');
      } catch {
        /* already gone */
      }
    }
    fs.rmSync(world, { recursive: true, force: true });
  }
})().catch((error) => {
  // Emit the driver's failure envelope: an assertion failure is a Fail with a
  // single-line summary, not an unparseable verifier.
  const summary =
    'SC-06: ' + String(error && error.message ? error.message : error).split('\n')[0];
  process.stdout.write(JSON.stringify({ status: 'fail', summary, evidence: [] }) + '\n');
  console.error(error);
  process.exit(1);
});

function spawnKillServer(socket) {
  const { spawnSync } = require('node:child_process');
  return spawnSync('tmux', ['-S', socket, 'kill-server'], {
    encoding: 'utf8',
    timeout: 10_000,
  }).status;
}
