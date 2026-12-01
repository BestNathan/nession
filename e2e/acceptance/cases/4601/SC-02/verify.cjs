'use strict';
// #4601 SC-02: mandatory test-root, legacy test-path and Test Runtime
// ownership exclusions run before any discovery probe, cannot be overridden by
// configuration, and block servers whose Session names look like production
// work. Nothing is cleaned up: the protected canaries stay byte/PID-identical.
const {
  assert,
  fs,
  path,
  mkdtempRoot,
  startTmuxServer,
  tmuxQuery,
  tmuxList,
  stopTmux,
  startDiscoveryAgent,
  stopDiscoveryAgent,
  waitForSnapshot,
  emitCaseResult,
} = require('../../../shared/tmux-discovery-cases.cjs');
const { spawnSync } = require('node:child_process');
const { binary } = require('../../../shared/endpoint-token-cases.cjs');

const uid = process.getuid();

function fingerprint(socket) {
  const stat = fs.statSync(socket, { bigint: true });
  return {
    pid: Number(tmuxQuery(socket, '#{pid}')),
    ino: stat.ino.toString(),
    size: stat.size.toString(),
    sessions: tmuxList(socket),
  };
}

async function expectExcluded({ world, tmpRoot, label }) {
  const canarySocket = path.join(tmpRoot, `tmux-${uid}`, 'canary.sock');
  const home = path.join(world, `home-${label}`);
  startTmuxServer(canarySocket, 'prod-looking-workload');
  const canaryCanonical = fs.realpathSync(canarySocket);
  const before = fingerprint(canarySocket);
  let agent;
  try {
    agent = await startDiscoveryAgent({
      home,
      // A mock production primary outside every test root; only the standard
      // directory under TMPDIR is reserved.
      primarySocket: path.join(world, `primary-${label}`, 'tmux.sock'),
      discovery: { scanStandardDirectories: true, scanIntervalSecs: 1 },
      env: { TMPDIR: tmpRoot },
    });
    startTmuxServer(
      path.join(world, `primary-${label}`, 'tmux.sock'),
      `case-primary-${label}`,
    );

    const snapshot = await waitForSnapshot(
      home,
      (candidate) =>
        candidate.last_scan &&
        candidate.last_scan.excluded.some(
          (entry) => path.resolve(entry.path) === canaryCanonical,
        ),
      { label: `${label} exclusion evidence` },
    );

    const entry = snapshot.last_scan.excluded.find(
      (excluded) => path.resolve(excluded.path) === canaryCanonical,
    );
    assert.equal(entry.reason, 'test_run');
    assert.ok(
      snapshot.metrics.excluded_candidates >= 1,
      'the exclusion is counted in the bounded metrics',
    );
    assert.equal(
      snapshot.servers.filter((server) => server.pid === before.pid).length,
      0,
      'an excluded server is never registered',
    );

    const after = fingerprint(canarySocket);
    assert.deepEqual(after, before, 'the protected canary is unchanged');

    // A configuration attempt to name a reserved path as a candidate is
    // refused before the Agent starts, so it cannot lift the exclusion.
    const overrideHome = path.join(world, `override-${label}`);
    fs.mkdirSync(overrideHome, { recursive: true });
    const configPath = path.join(overrideHome, 'agent.toml');
    const { renderAgentConfig } = require('../../../shared/endpoint-token-cases.cjs');
    fs.writeFileSync(
      configPath,
      renderAgentConfig({
        agentId: `override-${label}`,
        serverPort: null,
        authToken: '',
        agentToken: 'acceptance-discovery-agent-token',
        listenPort: 1,
        home: overrideHome,
      }) +
        '\n[tmux.discovery]\nextra_socket_paths = [' +
        JSON.stringify(canarySocket) +
        ']\n',
    );
    const refused = spawnSync(binary('nession-agent'), [configPath], {
      encoding: 'utf8',
      timeout: 15_000,
      env: {
        ...process.env,
        HOME: overrideHome,
        NESSION_RUNTIME_DIR: path.join(overrideHome, 'runtime'),
        NESSION_TMUX_SOCKET: path.join(overrideHome, 'primary.sock'),
        TMPDIR: tmpRoot,
      },
    });
    assert.notEqual(refused.status, 0, 'a reserved configured candidate must refuse startup');
    const output = `${refused.stdout || ''}${refused.stderr || ''}`;
    assert.match(output, /mandatory test exclusion cannot be overridden/);
    assert.deepEqual(fingerprint(canarySocket), before, 'the refused config changed nothing');

    return {
      label,
      canary: canarySocket,
      sessions: before.sessions.trim(),
    };
  } finally {
    await stopDiscoveryAgent(agent);
    stopTmux(canarySocket);
    stopTmux(path.join(world, `primary-${label}`, 'tmux.sock'));
  }
}

(async () => {
  const world = mkdtempRoot('nession-mock-4601-sc02');
  // Both families are named by the repository's canonical test-root contract;
  // neither is created by this Case's own acceptance run root.
  const canonicalRoot = path.join(world, 'nession-test-runtime.case-4601-canary');
  const legacyRoot = path.join(world, 'nession-e2e-tmux-case-4601-canary');
  fs.mkdirSync(canonicalRoot, { recursive: true });
  fs.mkdirSync(legacyRoot, { recursive: true });

  try {
    const canonical = await expectExcluded({
      world,
      tmpRoot: canonicalRoot,
      label: 'canonical',
    });
    const legacy = await expectExcluded({
      world,
      tmpRoot: legacyRoot,
      label: 'legacy',
    });
    emitCaseResult({
      cover: 'SC-02',
      summary: "Mandatory test-run and legacy test-path exclusions run before registration, cannot be overridden by configuration, and leave the canaries identical.",
        checks: [
          'canonical test-run root excluded before registration',
          'legacy nession-e2e test path excluded before registration',
          'misleading production Session name does not matter',
          'configured override refused at startup',
          'canary PID/inode/sessions unchanged for both roots',
        ],
        extra: [canonical, legacy].map((item) => ({
          label: item.label,
          socket: item.canary,
          sessions: item.sessions,
        })),
    });
  } finally {
    fs.rmSync(world, { recursive: true, force: true });
  }
})().catch((error) => {
  // Emit the driver's failure envelope: an assertion failure is a Fail with a
  // single-line summary, not an unparseable verifier.
  const summary =
    'SC-02: ' + String(error && error.message ? error.message : error).split('\n')[0];
  process.stdout.write(JSON.stringify({ status: 'fail', summary, evidence: [] }) + '\n');
  console.error(error);
  process.exit(1);
});
