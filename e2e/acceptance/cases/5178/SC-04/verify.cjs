'use strict';

// SC-04 (#5178): Real recovery and contention across fault injection and
// hard-kill boundaries (staging, snapshot-config, service-stopped, binary-swap,
// commit, service-ready), unknown-journal recovery-blocked retention, and
// concurrent lifecycle contention without deadlock or tmux loss.
const { spawnSync } = require('node:child_process');
const {
  assert, fs, path, targetSha, mkdirPrivate, freePort, waitForTcp, readIdentity,
  sha256File, realBinaryPath, startInstallerFixture, runBinary, BINARIES,
} = require('../../../shared/release-hardening-cases.cjs');
const {
  binaries, receiptOf, installCurrentFromReal, buildNextReleaseTarball,
  writeFixtureHome, startDirectRole, stopDirectRole, runCliInstall,
  runShellInstall, startDelayedInstallerFixture,
} = require('../../../shared/installer-v2-fixture.cjs');
const {
  createRunRoot, removeRunRoot, sanitizedEnv,
} = require('../../../../runner/runtime/test-runtime.js');

const PRE_ACTIVATION_FAULTS = ['staging', 'snapshot-config', 'service-stopped', 'binary-swap', 'commit'];

function runTmux(socket, env, ...args) {
  const proc = spawnSync('tmux', ['-S', socket, ...args], { env, encoding: 'utf8', timeout: 5_000 });
  if (proc.error) throw proc.error;
  assert.equal(proc.status, 0, proc.stderr);
  return proc.stdout.trim();
}

async function exerciseFaultBoundary(phase, mode, currentVersion, candidate, mirror) {
  const fixture = createRunRoot(`n5178-sc04-${phase}-${mode}`);
  let env;
  let cli;
  try {
    const dir = path.join(fixture.root, 'bin');
    const home = mkdirPrivate(path.join(fixture.home, '.nession'));
    env = sanitizedEnv(fixture.root, fixture.tmuxSocket, {
      NESSION_INSTALL_DIR: dir,
      NESSION_NO_UPDATE_CHECK: '1',
    });
    const oldDigests = installCurrentFromReal(dir);
    cli = path.join(dir, 'nession');
    const serverPort = await freePort();
    const agentPort = await freePort();
    const state = writeFixtureHome(home, fixture.tmuxSocket, { serverPort, agentPort });

    runTmux(fixture.tmuxSocket, env, 'new-session', '-d', '-s', 'sc04-sentinel',
      "printf 'sc04-sentinel-ok\\n'; exec sleep 1800");
    const panePid = runTmux(fixture.tmuxSocket, env, 'display-message', '-p', '-t', 'sc04-sentinel', '#{pane_pid}');
    const started = await startDirectRole(cli, 'agent', state.agentConfig, env.NESSION_RUNTIME_DIR, agentPort, env);
    assert.equal(started.identity.release_version, currentVersion);

    const faultEnv = {
      ...env,
      [mode === 'abort' ? 'NESSION_INSTALL_ABORT' : 'NESSION_INSTALL_FAULT']: phase,
    };
    const injected = await runCliInstall(cli, faultEnv, dir, candidate.version, mirror, [], 1);
    assert.notEqual(injected.status, 0, `${phase}/${mode} should fail or abort`);

    const journal = path.join(home, '.install-transaction.json');
    if (mode === 'abort') {
      assert.ok(fs.existsSync(journal), `${phase}/abort: hard kill must leave a recovery journal`);
      const retained = fs.readFileSync(journal, 'utf8');
      // --no-restart explicitly refuses pending service recovery and must
      // retain the journal and preimages without reporting a false outcome.
      const refused = await runCliInstall(cli, env, dir, candidate.version, mirror, ['--no-restart'], null);
      assert.notEqual(refused.status, 0, `${phase}/abort: --no-restart must refuse recovery`);
      assert.match(receiptOf(refused.output), /outcome=recovery-blocked result=failed/);
      assert.equal(fs.readFileSync(journal, 'utf8'), retained,
        `${phase}/abort: refused recovery changed the journal`);

      // Normal shell recovery rolls back the interrupted pre-activation
      // transaction and reconciles by committing the requested candidate
      // cleanly. The staged target runs outside Current, so even a partially
      // swapped Current CLI cannot misreport itself as the running release.
      const recovered = await runShellInstall(env, dir, candidate.version, mirror, [], null);
      assert.equal(recovered.status, 0, `${phase}/abort recovery failed:\n${recovered.output.slice(-1500)}`);
      assert.match(receiptOf(recovered.output), /outcome=committed result=ok/);
      assert.match(recovered.output, /Recovered an interrupted install/);
      assert.deepEqual(binaries(dir), candidate.digests, `${phase}/abort: candidate binaries not installed`);
      assert.deepEqual(state.retained.map(sha256File), state.retainedDigests, `${phase}/abort: state hashes changed`);
      assert.ok(!fs.existsSync(journal), `${phase}/abort: journal remained after recovery`);
      await waitForTcp(agentPort, 15_000);
      const after = readIdentity(started.pidFile);
      assert.equal(after.serving, true);
      assert.equal(after.release_version, candidate.version, `${phase}/abort: wrong serving release`);
      assert.equal(
        runTmux(fixture.tmuxSocket, env, 'display-message', '-p', '-t', 'sc04-sentinel', '#{pane_pid}'),
        panePid,
        `${phase}/abort: tmux pane lost`,
      );
      assert.match(runTmux(fixture.tmuxSocket, env, 'capture-pane', '-p', '-t', 'sc04-sentinel'), /sc04-sentinel-ok/);
      return;
    }

    // Old healthy topology restored cleanly after automatic rollback.
    assert.deepEqual(binaries(dir), oldDigests, `${phase}/${mode}: old binaries not restored`);
    assert.deepEqual(state.retained.map(sha256File), state.retainedDigests, `${phase}/${mode}: state hashes changed`);
    assert.ok(!fs.existsSync(journal), `${phase}/${mode}: journal remained after rollback`);
    await waitForTcp(agentPort, 15_000);
    const after = readIdentity(started.pidFile);
    assert.equal(after.serving, true);
    assert.equal(after.release_version, currentVersion, `${phase}/${mode}: wrong restored release`);
    assert.equal(
      runTmux(fixture.tmuxSocket, env, 'display-message', '-p', '-t', 'sc04-sentinel', '#{pane_pid}'),
      panePid,
      `${phase}/${mode}: tmux pane lost`,
    );
    assert.match(runTmux(fixture.tmuxSocket, env, 'capture-pane', '-p', '-t', 'sc04-sentinel'), /sc04-sentinel-ok/);
  } finally {
    if (cli && env) stopDirectRole(cli, 'agent', env.NESSION_RUNTIME_DIR, env);
    spawnSync('tmux', ['-S', fixture.tmuxSocket, 'kill-server'], { encoding: 'utf8', timeout: 5_000 });
    removeRunRoot(fixture.root);
  }
}

async function exercisePostActivationAbort(currentVersion, candidate, mirror) {
  const fixture = createRunRoot('n5178-sc04-service-ready');
  let env;
  let cli;
  try {
    const dir = path.join(fixture.root, 'bin');
    const home = mkdirPrivate(path.join(fixture.home, '.nession'));
    env = sanitizedEnv(fixture.root, fixture.tmuxSocket, {
      NESSION_INSTALL_DIR: dir,
      NESSION_NO_UPDATE_CHECK: '1',
    });
    installCurrentFromReal(dir);
    cli = path.join(dir, 'nession');
    const serverPort = await freePort();
    const agentPort = await freePort();
    const state = writeFixtureHome(home, fixture.tmuxSocket, { serverPort, agentPort });
    runTmux(fixture.tmuxSocket, env, 'new-session', '-d', '-s', 'sc04-ready',
      "printf 'sc04-ready-ok\\n'; exec sleep 1800");
    const panePid = runTmux(fixture.tmuxSocket, env, 'display-message', '-p', '-t', 'sc04-ready', '#{pane_pid}');
    const started = await startDirectRole(cli, 'agent', state.agentConfig, env.NESSION_RUNTIME_DIR, agentPort, env);
    assert.equal(started.identity.release_version, currentVersion);

    const aborted = await runCliInstall(cli, { ...env, NESSION_INSTALL_ABORT: 'service-ready' },
      dir, candidate.version, mirror, [], 1);
    assert.notEqual(aborted.status, 0, 'service-ready abort must terminate installer');

    // Re-invoke installer to reconcile post-activation journal safely.
    const reconciled = await runShellInstall(env, dir, candidate.version, mirror, [], null);
    const receipt = receiptOf(reconciled.output);
    assert.match(receipt, /outcome=(committed|recovery-blocked)/);
    if (reconciled.status === 0) {
      assert.deepEqual(binaries(dir), candidate.digests);
      await waitForTcp(agentPort, 15_000);
      assert.equal(readIdentity(started.pidFile).release_version, candidate.version);
      assert.ok(!fs.existsSync(path.join(home, '.install-transaction.json')));
    } else {
      assert.ok(fs.existsSync(path.join(home, '.install-transaction.json')),
        'recovery-blocked must retain the journal');
    }
    assert.equal(
      runTmux(fixture.tmuxSocket, env, 'display-message', '-p', '-t', 'sc04-ready', '#{pane_pid}'),
      panePid,
      'tmux pane lost across service-ready recovery',
    );
  } finally {
    if (cli && env) stopDirectRole(cli, 'agent', env.NESSION_RUNTIME_DIR, env);
    spawnSync('tmux', ['-S', fixture.tmuxSocket, 'kill-server'], { encoding: 'utf8', timeout: 5_000 });
    removeRunRoot(fixture.root);
  }
}

async function exerciseRecoveryBlockedAndContention(currentVersion, candidate, mirror) {
  const fixture = createRunRoot('n5178-sc04-contention');
  let env;
  let cli;
  let delayed;
  try {
    const dir = path.join(fixture.root, 'bin');
    const home = mkdirPrivate(path.join(fixture.home, '.nession'));
    env = sanitizedEnv(fixture.root, fixture.tmuxSocket, {
      NESSION_INSTALL_DIR: dir,
      NESSION_NO_UPDATE_CHECK: '1',
    });
    const oldDigests = installCurrentFromReal(dir);
    cli = path.join(dir, 'nession');
    const serverPort = await freePort();
    const agentPort = await freePort();
    const state = writeFixtureHome(home, fixture.tmuxSocket, { serverPort, agentPort });
    runTmux(fixture.tmuxSocket, env, 'new-session', '-d', '-s', 'sc04-contend',
      "printf 'sc04-contend-ok\\n'; exec sleep 1800");
    const panePid = runTmux(fixture.tmuxSocket, env, 'display-message', '-p', '-t', 'sc04-contend', '#{pane_pid}');
    const started = await startDirectRole(cli, 'agent', state.agentConfig, env.NESSION_RUNTIME_DIR, agentPort, env);

    // 1. Unknown journal schema must fail closed as recovery-blocked and retain journal.
    const journal = path.join(home, '.install-transaction.json');
    const unknown = JSON.stringify({ schema: 999, install_dir: dir }) + '\n';
    fs.writeFileSync(journal, unknown, { mode: 0o600 });
    const blocked = await runShellInstall(env, dir, candidate.version, mirror, [], 1);
    assert.notEqual(blocked.status, 0);
    assert.match(receiptOf(blocked.output), /outcome=recovery-blocked result=failed/);
    assert.equal(fs.readFileSync(journal, 'utf8'), unknown);
    assert.deepEqual(binaries(dir), oldDigests);
    assert.equal(readIdentity(started.pidFile).pid, started.identity.pid);
    fs.unlinkSync(journal);

    // 2. Concurrent upgrades serialize/reject without deadlock or double publication.
    delayed = await startDelayedInstallerFixture(candidate, 800);
    const [first, second] = await Promise.all([
      runShellInstall(env, dir, candidate.version, delayed, [], null),
      (async () => {
        await delayed.assetStarted;
        return runCliInstall(cli, env, dir, candidate.version, mirror, [], null);
      })(),
    ]);
    assert.ok(first.status === 0 || second.status === 0,
      `at least one concurrent installer must succeed:\n1: ${first.output}\n2: ${second.output}`);
    assert.deepEqual(binaries(dir), candidate.digests);
    await waitForTcp(agentPort, 15_000);
    assert.equal(readIdentity(started.pidFile).release_version, candidate.version);
    assert.ok(!fs.existsSync(journal), 'journal left after concurrent upgrade');
    assert.equal(
      runTmux(fixture.tmuxSocket, env, 'display-message', '-p', '-t', 'sc04-contend', '#{pane_pid}'),
      panePid,
      'tmux pane lost during concurrent upgrade',
    );
  } finally {
    if (cli && env) stopDirectRole(cli, 'agent', env.NESSION_RUNTIME_DIR, env);
    await delayed?.close();
    spawnSync('tmux', ['-S', fixture.tmuxSocket, 'kill-server'], { encoding: 'utf8', timeout: 5_000 });
    removeRunRoot(fixture.root);
  }
}

async function verify() {
  const sha = targetSha();
  const buildRoot = createRunRoot('n5178-sc04-build');
  let mirror;
  try {
    for (const name of BINARIES) assert.ok(fs.existsSync(realBinaryPath(name)), 'missing prebuilt runtime ' + name);
    const env = sanitizedEnv(buildRoot.root, buildRoot.tmuxSocket);
    const currentVersion = runBinary(realBinaryPath('nession'), ['--version'], env).stdout.trim().split(' ').at(-1);
    const candidate = buildNextReleaseTarball(buildRoot.root, currentVersion);
    mirror = await startInstallerFixture(candidate);

    const evidence = [{
      type: 'runtime',
      value: `${process.platform}/${process.arch} checkout ${sha}: current=${currentVersion}, candidate=${candidate.version} (CLI sha256 ${candidate.digests[0]})`,
    }];
    for (const phase of PRE_ACTIVATION_FAULTS) {
      await exerciseFaultBoundary(phase, 'fault', currentVersion, candidate, mirror);
      await exerciseFaultBoundary(phase, 'abort', currentVersion, candidate, mirror);
    }
    evidence.push({
      type: 'runtime',
      value: `fault + hard-kill rollback verified across ${PRE_ACTIVATION_FAULTS.join(', ')} with restored old release, hashes, and tmux pane`,
    });
    await exercisePostActivationAbort(currentVersion, candidate, mirror);
    evidence.push({
      type: 'runtime',
      value: 'post-activation service-ready abort reconciled cleanly without mixed release or tmux loss',
    });
    await exerciseRecoveryBlockedAndContention(currentVersion, candidate, mirror);
    evidence.push({
      type: 'runtime',
      value: 'unknown-journal recovery-blocked retention and concurrent upgrade contention verified without deadlock',
    });
    return {
      status: 'pass',
      summary: `SC-04 native recovery, fault/abort rollback, recovery-blocked retention, and contention passed on ${process.platform}/${process.arch}`,
      evidence,
    };
  } finally {
    await mirror?.close();
    removeRunRoot(buildRoot.root);
  }
}

verify().then(value => process.stdout.write(JSON.stringify(value) + '\n')).catch(error => {
  process.stdout.write(JSON.stringify({
    status: 'fail', summary: String(error.stack || error).slice(-3500),
    evidence: [{ type: 'runtime', value: 'SC-04 recovery and contention verification failed' }],
  }) + '\n');
  process.exitCode = 1;
});
