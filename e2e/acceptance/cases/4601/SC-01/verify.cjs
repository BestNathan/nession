'use strict';
// #4601 SC-01: read-only discovery uses explicit absolute socket targets and
// discovers the configured primary, a legacy-default server in a standard
// same-UID directory, and a named custom server. Aliases deduplicate by the
// verified process/socket identity. Nothing is created or healed on a foreign
// server, and partial/unsupported coverage is reported instead of claimed
// complete.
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
  coverageIs,
} = require('../../../shared/tmux-discovery-cases.cjs');

(async () => {
  const world = mkdtempRoot('nession-mock-4601-sc01');
  const primarySocket = path.join(world, 'primary', 'tmux.sock');
  const externalSocket = path.join(world, 'external', 'tmux.sock');
  const mockTmp = path.join(world, 'tmp');
  const uid = process.getuid();
  const legacySocket = path.join(mockTmp, `tmux-${uid}`, 'default');
  const home = path.join(world, 'agent-home');
  const aliasParent = path.join(world, 'external-alias');
  let primaryPid;
  let externalPid;
  let legacyPid;
  let agent;

  try {
    startTmuxServer(primarySocket, 'case-primary');
    startTmuxServer(externalSocket, 'case-shared');
    startTmuxServer(legacySocket, 'case-legacy');
    primaryPid = Number(tmuxQuery(primarySocket, '#{pid}'));
    externalPid = Number(tmuxQuery(externalSocket, '#{pid}'));
    legacyPid = Number(tmuxQuery(legacySocket, '#{pid}'));

    // A parent-directory alias resolves to the same canonical socket and the
    // same server instance. The final component is not a symlink.
    fs.symlinkSync(path.join(world, 'external'), aliasParent);

    agent = await startDiscoveryAgent({
      home,
      primarySocket,
      discovery: {
        scanStandardDirectories: true,
        extraSocketPaths: [externalSocket, path.join(aliasParent, 'tmux.sock')],
        scanIntervalSecs: 1,
      },
      env: { TMPDIR: mockTmp },
    });

    const snapshot = await waitForSnapshot(
      home,
      (candidate) =>
        candidate.servers.some((server) => server.pid === primaryPid) &&
        candidate.servers.some((server) => server.pid === externalPid) &&
        candidate.servers.some((server) => server.pid === legacyPid),
      { label: 'the three mock servers to be discovered' },
    );

    assert.equal(snapshot.primary_socket, primarySocket);
    assert.equal(snapshot.admission, 'none');

    const byPid = (pid) => snapshot.servers.filter((server) => server.pid === pid);
    assert.equal(byPid(primaryPid).length, 1, 'the configured primary is one record');
    assert.equal(byPid(externalPid).length, 1, 'aliases deduplicate to one instance');
    assert.equal(byPid(legacyPid).length, 1, 'the legacy-default server is one record');

    const primary = byPid(primaryPid)[0];
    assert.equal(primary.class, 'configured_primary');
    assert.equal(primary.state, 'available');
    assert.match(primary.instance_id, /^srv_[0-9a-f]{32}$/);

    const external = byPid(externalPid)[0];
    assert.equal(external.class, 'discovered_external');
    assert.equal(
      external.state,
      'verified',
      'admission=none means an external server is diagnostic only',
    );
    assert.match(external.instance_id, /^srv_[0-9a-f]{32}$/);
    assert.notEqual(primary.instance_id, external.instance_id);

    const legacy = byPid(legacyPid)[0];
    assert.equal(legacy.class, 'discovered_external');
    assert.match(legacy.instance_id, /^srv_[0-9a-f]{32}$/);
    assert.ok(
      legacy.socket_aliases.some((alias) => alias.endsWith(`/tmux-${uid}/default`)),
      'the legacy default is reported at its standard-directory address',
    );

    assert.ok(coverageIs(snapshot, 'complete'), 'the pass reports complete coverage');
    assert.equal(
      external.socket_aliases.length,
      1,
      'the alias resolves to the one canonical address of the verified instance',
    );

    // Nothing was created beside the foreign servers' own socket files. (The
    // primary is Nession's own endpoint; it may carry the Agent's config.)
    const externalEntries = fs.readdirSync(path.join(world, 'external')).sort();
    assert.deepEqual(externalEntries, ['tmux.sock']);
    const legacyEntries = fs.readdirSync(path.join(mockTmp, `tmux-${uid}`)).sort();
    assert.deepEqual(legacyEntries, ['default']);

    // Identity is stable across a later pass, and the foreign servers were
    // never restarted or killed.
    const later = await waitForSnapshot(
      home,
      (candidate) => candidate.metrics.scans >= 2,
      { label: 'a second discovery pass' },
    );
    const externalLater = later.servers.find((server) => server.pid === externalPid);
    assert.equal(externalLater.instance_id, external.instance_id);
    assert.equal(Number(tmuxQuery(externalSocket, '#{pid}')), externalPid);
    assert.equal(Number(tmuxQuery(legacySocket, '#{pid}')), legacyPid);
    assert.equal(Number(tmuxQuery(primarySocket, '#{pid}')), primaryPid);
    assert.ok(tmuxList(externalSocket).includes('case-shared'));

    emitCaseResult({
      cover: 'SC-01',
      summary: "Read-only discovery finds the configured primary, a legacy-default and a named external server, deduplicates aliases, and leaves foreign servers untouched.",
        checks: [
          'primary discovered with srv_ identity',
          'aliases deduplicated to one external instance',
          'legacy-default standard-directory server discovered',
          'no file created beside foreign servers',
          'identity stable across passes; servers unchanged',
        ],
    });
  } finally {
    await stopDiscoveryAgent(agent);
    stopTmux(primarySocket);
    stopTmux(externalSocket);
    stopTmux(legacySocket);
    fs.rmSync(world, { recursive: true, force: true });
  }
})().catch((error) => {
  // Emit the driver's failure envelope: an assertion failure is a Fail with a
  // single-line summary, not an unparseable verifier.
  const summary =
    'SC-01: ' + String(error && error.message ? error.message : error).split('\n')[0];
  process.stdout.write(JSON.stringify({ status: 'fail', summary, evidence: [] }) + '\n');
  console.error(error);
  process.exit(1);
});
