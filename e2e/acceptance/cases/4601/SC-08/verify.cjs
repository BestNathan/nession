'use strict';
// #4601 SC-08: bounded discovery under many candidate sockets and one hung
// server. The pass reports partial coverage and a probe timeout, the
// configured concurrency/budget ceilings hold, primary P2P operations stay
// responsive, an excluded candidate is never probed, and the local diagnostic
// snapshot is owner-only and carries no credentials.
const {
  assert,
  fs,
  path,
  mkdtempRoot,
  startTmuxServer,
  stopTmux,
  startHungSocket,
  startDiscoveryAgent,
  stopDiscoveryAgent,
  waitForSnapshot,
  emitCaseResult,
  readSnapshot,
  snapshotPath,
  coverageIs,
  coverageReasons,
} = require('../../../shared/tmux-discovery-cases.cjs');
const {
  openFrames,
  authenticateAgent,
} = require('../../../shared/endpoint-token-cases.cjs');

const AGENT_TOKEN = 'acceptance-discovery-agent-token';
const SERVER_COUNT = 12;
const SCAN_BUDGET_MS = 4000;
const PROBE_TIMEOUT_MS = 300;

(async () => {
  const world = mkdtempRoot('nession-mock-4601-sc08');
  const primarySocket = path.join(world, 'primary', 'tmux.sock');
  const excludedSocket = path.join(world, 'excluded', 'tmux.sock');
  const hungSocket = path.join(world, 'hung', 'never-answers.sock');
  const home = path.join(world, 'agent-home');
  const servers = [];
  let agent;
  let hung;
  let p2p;

  try {
    startTmuxServer(primarySocket, 'case-primary');
    startTmuxServer(excludedSocket, 'case-excluded');
    for (let index = 0; index < SERVER_COUNT; index += 1) {
      const socket = path.join(world, `server-${index}`, 'tmux.sock');
      startTmuxServer(socket, `case-load-${index}`);
      servers.push(socket);
    }
    hung = await startHungSocket(hungSocket);

    agent = await startDiscoveryAgent({
      home,
      primarySocket,
      discovery: {
        scanStandardDirectories: false,
        extraSocketPaths: [...servers, hungSocket, excludedSocket],
        excludeSocketPaths: [excludedSocket],
        scanIntervalSecs: 1,
        maxCandidates: 20,
        maxConcurrentProbes: 2,
        probeTimeoutMs: PROBE_TIMEOUT_MS,
        scanBudgetMs: SCAN_BUDGET_MS,
      },
    });

    // The P2P listener is a separate resource: authentication and a primary
    // inventory query must answer while discovery is probing the hung peer.
    p2p = await openFrames(`ws://127.0.0.1:${agent.listenPort}/ws`);
    const auth = await authenticateAgent(p2p, AGENT_TOKEN);
    assert.equal(auth.payload.status, 'success');
    const started = Date.now();
    const listed = await p2p.request('client.sessions.list', {});
    assert.ok(
      Date.now() - started < 3000,
      'primary operations are not blocked by a hung discovery probe',
    );
    assert.ok(Array.isArray(listed.payload.sessions));

    const firstScan = await waitForSnapshot(
      home,
      (candidate) =>
        candidate.metrics.probe_timeouts >= 1 &&
        candidate.servers.filter((server) => server.class !== 'excluded_test').length >=
          SERVER_COUNT + 1,
      { label: 'a bounded pass with a probe timeout', timeoutMs: 40_000 },
    );

    assert.ok(coverageIs(firstScan, 'partial'), 'a timed-out candidate is partial coverage');
    assert.ok(
      coverageReasons(firstScan).includes('probe_timeout'),
      `coverage names the timeout: ${JSON.stringify(coverageReasons(firstScan))}`,
    );

    const summary = firstScan.last_scan;
    assert.equal(summary.candidate_count, SERVER_COUNT + 2, 'every named candidate is considered');
    assert.equal(summary.probed, summary.candidate_count, 'the budget covered the whole set');
    assert.equal(summary.unprobed, 0);
    assert.equal(summary.budget_exhausted, false);
    assert.ok(
      summary.duration_ms <= SCAN_BUDGET_MS + 2000,
      `pass duration ${summary.duration_ms}ms stays near the configured budget`,
    );
    assert.equal(summary.excluded.length, 1, 'the configured exclusion is applied');
    assert.equal(summary.excluded[0].reason, 'configured');
    const excludedCanonical = fs.realpathSync(excludedSocket);
    assert.ok(
      firstScan.servers.every(
        (server) =>
          path.resolve(server.preferred_socket) !== excludedCanonical &&
          !server.socket_aliases.some(
            (alias) => path.resolve(alias) === excludedCanonical,
          ),
      ),
      'an excluded candidate is never registered',
    );
    assert.equal(
      firstScan.servers.filter((server) => server.class === 'discovered_external').length,
      SERVER_COUNT,
      'every live external server is one record; the hung socket is not a server',
    );

    // A second pass keeps the same ceiling and settles; no worker leak keeps a
    // pass from completing.
    const secondScan = await waitForSnapshot(
      home,
      (candidate) => candidate.metrics.scans >= 2,
      { label: 'a second bounded pass', timeoutMs: 40_000 },
    );
    assert.equal(secondScan.last_scan.unprobed, 0);
    assert.ok(
      secondScan.metrics.max_scan_duration_ms <= SCAN_BUDGET_MS + 2000,
      `max pass duration ${secondScan.metrics.max_scan_duration_ms}ms is bounded`,
    );
    assert.equal(secondScan.metrics.verified_servers, SERVER_COUNT + 1);

    // The local snapshot is owner-only and contains no credential material.
    if (process.platform !== 'win32') {
      const mode = fs.statSync(snapshotPath(home)).mode & 0o777;
      assert.equal(mode, 0o600, 'the diagnostic snapshot is owner-only');
    }
    const raw = fs.readFileSync(snapshotPath(home), 'utf8');
    for (const secret of [AGENT_TOKEN, 'auth_token', 'password', 'Bearer ']) {
      assert.ok(!raw.includes(secret), `snapshot must not carry ${secret}`);
    }
    const reread = readSnapshot(home);
    assert.ok(Array.isArray(reread.servers));

    emitCaseResult({
      cover: 'SC-08',
      summary: "A bounded discovery pass under many candidates and a hung peer reports partial coverage, stays within its ceiling, and keeps primary operations responsive.",
        checks: [
          'partial coverage with probe_timeout under a hung peer',
          'candidate/concurrency/budget ceiling keeps probed == candidate_count',
          'primary P2P auth and inventory stay responsive',
          'excluded candidate never registered',
          'second pass bounded; snapshot 0600 without credentials',
        ],
        extra: {
          scans: secondScan.metrics.scans,
          probe_timeouts: secondScan.metrics.probe_timeouts,
          max_scan_duration_ms: secondScan.metrics.max_scan_duration_ms,
        },
    });
  } finally {
    if (p2p) p2p.close();
    await stopDiscoveryAgent(agent);
    if (hung) await new Promise((resolve) => hung.close(resolve));
    stopTmux(primarySocket);
    stopTmux(excludedSocket);
    for (const socket of servers) stopTmux(socket);
    fs.rmSync(world, { recursive: true, force: true });
  }
})().catch((error) => {
  // Emit the driver's failure envelope: an assertion failure is a Fail with a
  // single-line summary, not an unparseable verifier.
  const summary =
    'SC-08: ' + String(error && error.message ? error.message : error).split('\n')[0];
  process.stdout.write(JSON.stringify({ status: 'fail', summary, evidence: [] }) + '\n');
  console.error(error);
  process.exit(1);
});
