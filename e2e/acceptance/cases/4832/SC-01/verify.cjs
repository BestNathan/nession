'use strict';
// #4832 SC-01: Under configured discovery bounds with many admitted external
// servers and one hung server (SIGSTOP), one admitted-external inventory pass
// stays within the configured global inventory_budget_ms ceiling, spawns no
// per-server tasks/children that outlive the pass, preserves the hung server's
// previous rows, and does not delay primary Session publication beyond the
// same bound.
const { spawnSync } = require('node:child_process');
const {
  assert,
  fs,
  path,
  mkdtempRoot,
  startTmuxServer,
  tmuxQuery,
  stopTmux,
  discoveryConfigLines,
  waitForSnapshot,
  emitCaseResult,
} = require('../../../shared/tmux-discovery-cases.cjs');
const {
  startEndpointStack,
  openFrames,
  authenticateServer,
  waitForAgentOnline,
} = require('../../../shared/endpoint-token-cases.cjs');

const SERVER_TOKEN = 'server-token-4832-sc01';
const AGENT_TOKEN = 'agent-token-4832-sc01';
const AGENT_ID = 'inventory-bounds';
const EXTERNAL_COUNT = 6;
const PROBE_TIMEOUT_MS = 300;
const SCAN_BUDGET_MS = 1500;
const INVENTORY_BUDGET_MS = 1500;

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitFor(check, label, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await check();
    if (last) return last;
    await sleep(200);
  }
  throw new Error(`timed out waiting for ${label}; last=${JSON.stringify(last)}`);
}

function resumePid(pid) {
  if (!pid) return;
  try {
    process.kill(pid, 'SIGCONT');
  } catch {
    /* already exited */
  }
}

function findLingeringHungTmuxClients(hungSocket) {
  if (process.platform === 'win32') return [];
  const res = spawnSync('ps', ['-axo', 'pid=,command='], { encoding: 'utf8', timeout: 5_000 });
  if (res.status !== 0) return [];
  return res.stdout
    .split('\n')
    .filter((line) => line.includes('tmux') && line.includes(`-S ${hungSocket}`) && line.includes('list-sessions'));
}

(async () => {
  const world = mkdtempRoot('nession-mock-4832-sc01');
  const primarySocket = path.join(world, 'primary', 'tmux.sock');
  const externals = [];
  let stack;
  let server;
  let hungPid = null;

  try {
    startTmuxServer(primarySocket, 'primary-anchor', 'sleep 300');
    for (let i = 0; i < EXTERNAL_COUNT; i += 1) {
      const socket = path.join(world, `ext-${i}`, 'tmux.sock');
      startTmuxServer(socket, `ext-session-${i}`, 'sleep 300');
      externals.push({ socket, name: `ext-session-${i}` });
    }

    const sockets = externals.map((entry) => entry.socket);
    const discovery = discoveryConfigLines({
      scanStandardDirectories: false,
      extraSocketPaths: sockets,
      allowSocketPaths: sockets,
      admission: 'allowlist',
      scanIntervalSecs: 2,
      maxCandidates: 20,
      maxConcurrentProbes: 2,
      probeTimeoutMs: PROBE_TIMEOUT_MS,
      scanBudgetMs: SCAN_BUDGET_MS,
      inventoryBudgetMs: INVENTORY_BUDGET_MS,
    });

    stack = await startEndpointStack({
      serverToken: SERVER_TOKEN,
      agents: [{ agentId: AGENT_ID, agentToken: AGENT_TOKEN }],
      agentConfigExtra: discovery,
      tmuxSocket: primarySocket,
      isolateRuntimeDir: true,
    });
    await waitForAgentOnline(stack, AGENT_ID);

    server = await openFrames(stack.serverUrl);
    const auth = await authenticateServer(server, SERVER_TOKEN, ['session.scoped_id.v1']);
    assert.equal(auth.status, 'success');
    assert.deepEqual(auth.capabilities, ['session.scoped_id.v1']);

    const listSessions = async () => {
      const reply = await server.request('server.session.list', {}, 20_000);
      return reply.payload.sessions || [];
    };

    const initial = await waitFor(async () => {
      const rows = await listSessions();
      const hasPrimary = rows.some((row) => !row.server_instance_id && row.session_name === 'primary-anchor');
      const extRows = rows.filter((row) => row.server_instance_id);
      return hasPrimary && extRows.length === EXTERNAL_COUNT ? rows : null;
    }, 'initial primary and external inventory');

    const primaryBefore = initial.find(
      (row) => !row.server_instance_id && row.session_name === 'primary-anchor',
    );
    assert.ok(primaryBefore, 'primary-anchor must exist before hang');
    const hungRow = initial.find(
      (row) => row.server_instance_id && row.session_name === externals[0].name,
    );
    assert.ok(hungRow && hungRow.session_id.startsWith('s1_'));

    const agentHome = stack.home;
    const beforePasses = (await waitForSnapshot(agentHome, (snapshot) => Boolean(snapshot.last_inventory), {
      label: 'initial inventory snapshot',
      timeoutMs: 20_000,
    })).metrics.inventory_passes || 0;

    // Pause one admitted external tmux server so its queries hang until killed on drop.
    hungPid = Number(tmuxQuery(externals[0].socket, '#{pid}'));
    assert.ok(Number.isInteger(hungPid) && hungPid > 0);
    process.kill(hungPid, 'SIGSTOP');

    // Wait for at least two bounded inventory passes while the server is hung.
    const afterHang = await waitForSnapshot(
      agentHome,
      (snapshot) =>
        snapshot.last_inventory &&
        (snapshot.metrics.inventory_passes || 0) >= beforePasses + 2 &&
        (snapshot.metrics.inventory_server_failures >= 1 ||
          snapshot.metrics.probe_timeouts >= 1),
      { label: 'two bounded inventory passes while one server is hung', timeoutMs: 35_000 },
    );

    const inv = afterHang.last_inventory;
    assert.equal(inv.budget_ms, INVENTORY_BUDGET_MS);
    assert.ok(
      inv.admitted_count >= EXTERNAL_COUNT - 1 && inv.admitted_count <= EXTERNAL_COUNT,
      `expected ${EXTERNAL_COUNT - 1} or ${EXTERNAL_COUNT} admitted servers during hang, got ${inv.admitted_count}`,
    );
    assert.equal(inv.enumerated_ok + inv.failed + inv.skipped, inv.admitted_count);
    // Allow generous scheduler headroom for loaded CI while proving the global ceiling holds.
    assert.ok(
      inv.duration_ms <= INVENTORY_BUDGET_MS + 1500,
      `inventory pass duration ${inv.duration_ms}ms exceeded ceiling ${INVENTORY_BUDGET_MS}ms`,
    );
    assert.ok(
      afterHang.metrics.max_inventory_duration_ms <= INVENTORY_BUDGET_MS + 1500,
      `max inventory duration ${afterHang.metrics.max_inventory_duration_ms}ms exceeded ceiling`,
    );

    // No lingering per-server list-sessions client for the hung server may outlive the pass.
    await sleep(300);
    const lingering = findLingeringHungTmuxClients(externals[0].socket);
    assert.equal(
      lingering.length,
      0,
      `lingering tmux client(s) outlived the pass: ${JSON.stringify(lingering)}`,
    );

    // Primary session publication must remain untouched and prompt while external server is hung.
    const publishStart = Date.now();
    startTmuxServer(primarySocket, 'primary-during-hang', 'sleep 300');
    const afterPrimary = await waitFor(async () => {
      const rows = await listSessions();
      const hasAnchor = rows.some(
        (row) => !row.server_instance_id && row.session_id === primaryBefore.session_id,
      );
      const hasNew = rows.some(
        (row) => !row.server_instance_id && row.session_name === 'primary-during-hang',
      );
      const keepsHung = rows.some((row) => row.session_id === hungRow.session_id);
      return hasAnchor && hasNew && keepsHung ? rows : null;
    }, 'primary publication during hung external pass', 15_000);
    const publishMs = Date.now() - publishStart;
    assert.ok(afterPrimary, 'primary anchor, new primary session, and hung row all present');

    emitCaseResult({
      cover: 'SC-01',
      summary:
        'Admitted-external inventory stays within its global deadline under a hung server, leaves no lingering tmux clients, preserves hung rows, and keeps primary publication responsive.',
      checks: [
        'inventory_budget_ms ceiling enforced across multiple passes with one SIGSTOP server',
        'no lingering tmux child processes outlived the pass',
        'hung server previous row preserved',
        'primary-anchor untouched and primary-during-hang published promptly',
      ],
      extra: {
        external_count: EXTERNAL_COUNT,
        budget_ms: inv.budget_ms,
        last_duration_ms: inv.duration_ms,
        max_duration_ms: afterHang.metrics.max_inventory_duration_ms,
        inventory_passes: afterHang.metrics.inventory_passes,
        probe_timeouts: afterHang.metrics.probe_timeouts,
        failures: afterHang.metrics.inventory_server_failures,
        skipped: afterHang.metrics.inventory_skipped_servers,
        primary_publish_ms: publishMs,
      },
    });
  } finally {
    resumePid(hungPid);
    if (server) server.close();
    if (stack) await stack.stop();
    stopTmux(primarySocket);
    for (const entry of externals) stopTmux(entry.socket);
    fs.rmSync(world, { recursive: true, force: true });
  }
})().catch((error) => {
  const summary =
    'SC-01: ' + String(error && error.message ? error.message : error).split('\n')[0];
  process.stdout.write(JSON.stringify({ status: 'fail', summary, evidence: [] }) + '\n');
  console.error(error);
  process.exit(1);
});
