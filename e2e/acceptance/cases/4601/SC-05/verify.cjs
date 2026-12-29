'use strict';
// #4601 SC-05: with two servers holding equal Session names and overlapping
// native ids ($0 on both), attach/input/resize/detach and the guarded kill
// act only on the resolved server/session incarnation. Cross-server streams
// and panes never change, a stale replaced id is refused before mutation,
// detach is not a kill, and an externally owned Session refuses env adoption.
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

const SERVER_TOKEN = 'server-token-4601-sc05';
const AGENT_TOKEN = 'agent-token-4601-sc05';
const AGENT_ID = 'multi-scope';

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
  const world = mkdtempRoot('nession-mock-4601-sc05');
  const primarySocket = path.join(world, 'primary', 'tmux.sock');
  const serverA = path.join(world, 'a', 'tmux.sock');
  const serverB = path.join(world, 'b', 'tmux.sock');
  let stack;
  let server;
  const sockets = [];
  try {
    startTmuxServer(primarySocket, 'primary-anchor', 'sleep 300');
    // Both external servers create "work" first, so both native ids are $0.
    startTmuxServer(serverA, 'work', 'bash');
    startTmuxServer(serverB, 'work', 'bash');
    // Keepers keep each server alive when "work" is killed.
    startTmuxServer(serverA, 'keeper-a', 'sleep 300');
    startTmuxServer(serverB, 'keeper-b', 'sleep 300');
    sockets.push(primarySocket, serverA, serverB);
    const pidA = Number(tmuxQuery(serverA, '#{pid}'));
    const pidB = Number(tmuxQuery(serverB, '#{pid}'));
    assert.equal(tmuxQuery(serverA, '#{session_id}', 'work'), '$0');
    assert.equal(tmuxQuery(serverB, '#{session_id}', 'work'), '$0');

    const discovery = discoveryConfigLines({
      scanStandardDirectories: false,
      extraSocketPaths: [serverA, serverB],
      allowSocketPaths: [serverA, serverB],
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
    const workRows = async () =>
      (await sessions()).filter(
        (row) => row.session_name === 'work' && row.server_instance_id,
      );
    const rows = await waitFor(async () => {
      const found = await workRows();
      return found.length === 2 ? found : null;
    }, 'both same-name scoped rows');
    assert.equal(rows[0].native_session_id, '$0');
    assert.equal(rows[1].native_session_id, '$0');
    assert.notEqual(rows[0].session_id, rows[1].session_id);
    assert.notEqual(rows[0].server_instance_id, rows[1].server_instance_id);
    const rowA = rows[0];
    const rowB = rows[1];
    // The row/server mapping is learned from the input destination below:
    // attach resolves one verified scope, which is what the Case proves.

    const attachInfo = async (row) => {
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
      const agent = await openFrames(info.agent_address);
      const agentAuth = await authenticateAgent(agent, info.agent_token, 'case-client', ['session.scoped_id.v1']);
      assert.equal(agentAuth.payload.status, 'success');
      const attached = await agent.request(
        'agent.attach',
        {
          session_name: info.session_name,
          width: 80,
          height: 24,
          size_known: false,
          needs_bootstrap: true,
        },
        20_000,
      );
      assert.equal(attached.msg_type, 'ok', JSON.stringify(attached.payload));
      return { agent, info, row };
    };

    const attachedA = await attachScoped(rowA);
    const attachedB = await attachScoped(rowB);
    const markerA = `scope-A-${Date.now()}`;
    const markerB = `scope-B-${Date.now()}`;
    // The row/server mapping is learned from the input destination, which is
    // exactly what this Case is proving: attach resolves one verified scope.
    await attachedA.agent.request(
      'agent.terminal.input',
      { session_name: rowA.session_id, data: Buffer.from(`printf "${markerA}\\n"\n`).toString('base64') },
      20_000,
    );
    await attachedB.agent.request(
      'agent.terminal.input',
      { session_name: rowB.session_id, data: Buffer.from(`printf "${markerB}\\n"\n`).toString('base64') },
      20_000,
    );
    const [captureA, captureB] = await waitFor(async () => {
      const a = capturePane(serverA, 'work');
      const b = capturePane(serverB, 'work');
      return a.includes(markerA) || b.includes(markerA) ? [a, b] : null;
    }, 'one pane to receive the first marker');
    await waitFor(async () => {
      const a = capturePane(serverA, 'work');
      const b = capturePane(serverB, 'work');
      return (a.includes(markerA) && b.includes(markerB)) ||
        (a.includes(markerB) && b.includes(markerA))
        ? true
        : null;
    }, 'each marker in exactly one pane');
    assert.notEqual(
      capturePane(serverA, 'work').includes(markerB),
      capturePane(serverB, 'work').includes(markerB),
      'a marker exists on exactly one server',
    );
    assert.notEqual(
      capturePane(serverA, 'work').includes(markerA),
      capturePane(serverB, 'work').includes(markerA),
      'the other marker is isolated too',
    );

    // Resolve which physical server rowA/rowB address from the output above.
    const rowAIsServerA = capturePane(serverA, 'work').includes(markerA);
    const targetSocket = rowAIsServerA ? serverA : serverB;
    const otherSocket = rowAIsServerA ? serverB : serverA;
    const targetMarker = markerA;
    const otherMarker = markerB;
    assert.ok(capturePane(targetSocket, 'work').includes(targetMarker));
    assert.ok(capturePane(otherSocket, 'work').includes(otherMarker));

    // Resize only rowA's session; the other server's pane keeps its geometry.
    const sizeTarget = `${tmuxQuery(targetSocket, '#{pane_width}', 'work')}x${tmuxQuery(targetSocket, '#{pane_height}', 'work')}`;
    const sizeOther = `${tmuxQuery(otherSocket, '#{pane_width}', 'work')}x${tmuxQuery(otherSocket, '#{pane_height}', 'work')}`;
    await attachedA.agent.request(
      'agent.terminal.resize',
      { session_name: rowA.session_id, cols: 100, rows: 30 },
      20_000,
    );
    const afterTarget = `${tmuxQuery(targetSocket, '#{pane_width}', 'work')}x${tmuxQuery(targetSocket, '#{pane_height}', 'work')}`;
    const afterOther = `${tmuxQuery(otherSocket, '#{pane_width}', 'work')}x${tmuxQuery(otherSocket, '#{pane_height}', 'work')}`;
    assert.notEqual(afterTarget, sizeTarget, 'the resize reached its target');
    assert.equal(afterOther, sizeOther, 'the other server was not resized');

    // Detach is not a kill: both servers and both Sessions survive.
    await attachedA.agent.request('agent.detach', { session_name: rowA.session_id }, 15_000);
    assert.equal(Number(tmuxQuery(serverA, '#{pid}')), pidA);
    assert.equal(Number(tmuxQuery(serverB, '#{pid}')), pidB);
    assert.ok(tmuxList(serverA).includes('work'));
    assert.ok(tmuxList(serverB).includes('work'));

    // An externally owned Session refuses environment adoption on attach.
    {
      const envAttach = await openFrames(attachedB.info.agent_address);
      await authenticateAgent(envAttach, attachedB.info.agent_token, 'case-client', ['session.scoped_id.v1']);
      const refused = await envAttach.request(
        'agent.attach',
        {
          session_name: rowB.session_id,
          width: 80,
          height: 24,
          size_known: false,
          env_snapshots: [
            { name: 'prod.env', source: 'server', vars: [['K', 'V']] },
          ],
        },
        20_000,
      );
      assert.equal(refused.msg_type, 'error');
      assert.match(refused.payload.message, /environment snapshots are not supported/);
      envAttach.close();
    }

    // A guarded kill requires the incarnation precondition, then removes only
    // the exact Session; the other server's equal name and both keepers stay.
    const unguarded = await server.request(
      'server.session.kill',
      { session_id: rowA.session_id },
      30_000,
    );
    assert.equal(unguarded.payload.success, false);
    assert.equal(unguarded.payload.error_kind, 'conflict');
    assert.ok(tmuxList(targetSocket).includes('work'));

    const killed = await server.request(
      'server.session.kill',
      { session_id: rowA.session_id, expected_instance_id: rowA.instance_id },
      30_000,
    );
    assert.equal(killed.payload.success, true, killed.payload.error ?? 'guarded kill refused');
    await waitFor(async () => {
      try {
        return !tmuxList(targetSocket)
          .split('\n')
          .some((line) => line.startsWith('work:'));
      } catch {
        return null;
      }
    }, 'the targeted Session to disappear');
    assert.ok(tmuxList(targetSocket).includes(rowAIsServerA ? 'keeper-a' : 'keeper-b'));
    assert.ok(tmuxList(otherSocket).includes('work'));
    assert.ok(tmuxList(otherSocket).includes(rowAIsServerA ? 'keeper-b' : 'keeper-a'));
    assert.ok(capturePane(otherSocket, 'work').includes(otherMarker));

    // A replacement on the targeted server is a new incarnation; the stale
    // scoped id is refused before any mutation, and it never reaches the other
    // server.
    startTmuxServer(targetSocket, 'work', 'bash');
    const stale = await openFrames(attachedA.info.agent_address);
    await authenticateAgent(stale, attachedA.info.agent_token, 'case-client', ['session.scoped_id.v1']);
    const staleAttach = await stale.request(
      'agent.attach',
      {
        session_name: rowA.session_id,
        width: 80,
        height: 24,
        size_known: false,
      },
      20_000,
    );
    assert.equal(staleAttach.msg_type, 'error', JSON.stringify(staleAttach.payload));
    stale.close();
    assert.ok(tmuxList(otherSocket).includes('work'));
    assert.ok(capturePane(otherSocket, 'work').includes(otherMarker));

    attachedB.agent.close();
    attachedA.agent.close();
    emitCaseResult({
      cover: 'SC-05',
      summary: "Two same-name $0 Sessions keep distinct opaque identities; input/resize/detach/env guard/kill/stale-id are scoped to the resolved incarnation.",
        checks: [
          'two same-name $0 Sessions keep distinct opaque identities',
          'input/resize are isolated to the attached server',
          'detach kills neither Session nor server',
          'external Session refuses env snapshots',
          'unguarded kill refused; guarded kill removes only the exact incarnation',
          'a replaced Session refuses the stale scoped id',
        ],
    });
  } finally {
    if (server) server.close();
    if (stack) await stack.stop();
    for (const socket of sockets) stopTmux(socket);
    fs.rmSync(world, { recursive: true, force: true });
  }
})().catch((error) => {
  // Emit the driver's failure envelope: an assertion failure is a Fail with a
  // single-line summary, not an unparseable verifier.
  const summary =
    'SC-05: ' + String(error && error.message ? error.message : error).split('\n')[0];
  process.stdout.write(JSON.stringify({ status: 'fail', summary, evidence: [] }) + '\n');
  console.error(error);
  process.exit(1);
});
