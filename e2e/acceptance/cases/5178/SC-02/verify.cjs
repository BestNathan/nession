'use strict';

// SC-02 (#5178): Real native isolated upgrade parity across CLI v2->newer v2
// and official scripts/install.sh for all four service topologies (stopped,
// agent-only, server-only, both), tmux session continuity, delayed download,
// same/older no-restart semantics, and --no-restart refusal.
const { spawnSync } = require('node:child_process');
const {
  assert, fs, path, targetSha, mkdirPrivate, freePort, readIdentity,
  sha256File, realBinaryPath, makeRealReleaseTarball, startInstallerFixture,
  runBinary, BINARIES,
} = require('../../../shared/release-hardening-cases.cjs');
const {
  binaries, receiptOf, installCurrentFromReal, buildNextReleaseTarball,
  writeFixtureHome, startDirectRole, stopDirectRole, runShellInstall,
  runCliInstall, startDelayedInstallerFixture,
} = require('../../../shared/installer-v2-fixture.cjs');
const {
  createRunRoot, removeRunRoot, sanitizedEnv,
} = require('../../../../runner/runtime/test-runtime.js');
const { waitForTcp } = require('../../../../runner/runtime/full-stack.js');

const TOPOLOGIES = ['stopped', 'agent-only', 'server-only', 'both'];

function runTmux(socket, env, ...args) {
  const proc = spawnSync('tmux', ['-S', socket, ...args], { env, encoding: 'utf8', timeout: 5_000 });
  if (proc.error) throw proc.error;
  assert.equal(proc.status, 0, proc.stderr);
  return proc.stdout.trim();
}

async function runTopologyParity(topology, entry, currentVersion, candidate, mirror) {
  const fixture = createRunRoot(`n5178-sc02-${topology}-${entry}`);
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

    const runAgent = topology === 'agent-only' || topology === 'both';
    const runServer = topology === 'server-only' || topology === 'both';
    let oldAgent;
    let oldServer;
    let panePid;
    if (runServer) {
      oldServer = await startDirectRole(cli, 'server', state.serverConfig, env.NESSION_RUNTIME_DIR, serverPort, env);
      assert.equal(oldServer.identity.release_version, currentVersion);
    }
    if (runAgent) {
      runTmux(fixture.tmuxSocket, env, 'new-session', '-d', '-s', 'sc02-sentinel',
        "printf 'sc02-sentinel-ok\\n'; exec sleep 300");
      panePid = runTmux(fixture.tmuxSocket, env, 'display-message', '-p', '-t', 'sc02-sentinel', '#{pane_pid}');
      oldAgent = await startDirectRole(cli, 'agent', state.agentConfig, env.NESSION_RUNTIME_DIR, agentPort, env);
      assert.equal(oldAgent.identity.release_version, currentVersion);
    }

    const res = entry === 'cli'
      ? await runCliInstall(cli, env, dir, candidate.version, mirror)
      : await runShellInstall(env, dir, candidate.version, mirror);
    assert.equal(res.status, 0, `${topology}/${entry} upgrade failed:\n${res.output.slice(-2000)}`);
    const receipt = receiptOf(res.output);
    assert.match(receipt, /outcome=committed result=ok/);
    assert.ok(receipt.includes(`from=${currentVersion} to=${candidate.version}`), receipt);

    assert.deepEqual(binaries(dir), candidate.digests, `${topology}/${entry}: Current binaries mismatch`);
    assert.deepEqual(binaries(path.join(home, 'versions', currentVersion, 'bin')), oldDigests,
      `${topology}/${entry}: archived binaries mismatch`);
    assert.deepEqual(state.retained.map(sha256File), state.retainedDigests,
      `${topology}/${entry}: config/identity/credential hashes changed`);
    assert.ok(!fs.existsSync(path.join(home, '.install-transaction.json')), 'journal remained after commit');

    const agentPidFile = path.join(env.NESSION_RUNTIME_DIR, 'agent.pid');
    const serverPidFile = path.join(env.NESSION_RUNTIME_DIR, 'server.pid');
    if (runServer) {
      await waitForTcp(serverPort, 15_000);
      const afterServer = readIdentity(serverPidFile);
      assert.equal(afterServer.serving, true);
      assert.equal(afterServer.release_version, candidate.version);
      assert.notEqual(afterServer.pid, oldServer.identity.pid, 'server did not restart on candidate');
    } else {
      assert.ok(!fs.existsSync(serverPidFile), `${topology}/${entry}: stopped server unexpectedly started`);
    }
    if (runAgent) {
      await waitForTcp(agentPort, 15_000);
      const afterAgent = readIdentity(agentPidFile);
      assert.equal(afterAgent.serving, true);
      assert.equal(afterAgent.release_version, candidate.version);
      assert.notEqual(afterAgent.pid, oldAgent.identity.pid, 'agent did not restart on candidate');
      assert.equal(
        runTmux(fixture.tmuxSocket, env, 'display-message', '-p', '-t', 'sc02-sentinel', '#{pane_pid}'),
        panePid,
        'tmux pane PID did not survive Agent restart',
      );
      assert.match(
        runTmux(fixture.tmuxSocket, env, 'capture-pane', '-p', '-t', 'sc02-sentinel'),
        /sc02-sentinel-ok/,
        'tmux sentinel output lost across Agent restart',
      );
    } else {
      assert.ok(!fs.existsSync(agentPidFile), `${topology}/${entry}: stopped agent unexpectedly started`);
    }
    return { topology, entry, binaries: candidate.digests[0].slice(0, 12) };
  } finally {
    if (cli && env) {
      stopDirectRole(cli, 'agent', env.NESSION_RUNTIME_DIR, env);
      stopDirectRole(cli, 'server', env.NESSION_RUNTIME_DIR, env);
    }
    spawnSync('tmux', ['-S', fixture.tmuxSocket, 'kill-server'], { encoding: 'utf8', timeout: 5_000 });
    removeRunRoot(fixture.root);
  }
}

async function checkNonRestartAndDelayedDownload(currentVersion, candidate, sameMirror, candidateMirror) {
  const fixture = createRunRoot('n5178-sc02-policies');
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
    const started = await startDirectRole(cli, 'agent', state.agentConfig, env.NESSION_RUNTIME_DIR, agentPort, env);
    const origPid = started.identity.pid;

    // 1. Same-version no-op: no restart.
    const sameRes = await runCliInstall(cli, env, dir, currentVersion, sameMirror, [], 0);
    assert.equal(sameRes.status, 0, sameRes.output);
    assert.equal(readIdentity(started.pidFile).pid, origPid, 'same-version install restarted Agent');

    // 2. --no-restart refusal via CLI and shell: Current and PID unchanged.
    for (const entry of ['cli', 'shell']) {
      const refused = entry === 'cli'
        ? await runCliInstall(cli, env, dir, candidate.version, candidateMirror, ['--no-restart'], 1)
        : await runShellInstall(env, dir, candidate.version, candidateMirror, ['--no-restart'], 1);
      assert.notEqual(refused.status, 0, `--no-restart (${entry}) must refuse active daemon`);
      assert.match(receiptOf(refused.output), /outcome=unchanged result=failed/);
      assert.deepEqual(binaries(dir), oldDigests);
      assert.equal(readIdentity(started.pidFile).pid, origPid, `--no-restart (${entry}) interrupted Agent`);
    }

    // 3. Services stay live during delayed download.
    delayed = await startDelayedInstallerFixture(candidate, 1500);
    const upgradePromise = runShellInstall(env, dir, candidate.version, delayed, [], 1);
    await delayed.assetStarted;
    await waitForTcp(agentPort, 2_000);
    assert.equal(readIdentity(started.pidFile).pid, origPid, 'Agent stopped before delayed download finished');
    const upgraded = await upgradePromise;
    assert.equal(upgraded.status, 0, upgraded.output);
    assert.match(receiptOf(upgraded.output), /outcome=committed result=ok/);
    assert.notEqual(readIdentity(started.pidFile).pid, origPid);
    assert.equal(readIdentity(started.pidFile).release_version, candidate.version);
    assert.deepEqual(state.retained.map(sha256File), state.retainedDigests);
  } finally {
    if (cli && env) stopDirectRole(cli, 'agent', env.NESSION_RUNTIME_DIR, env);
    await delayed?.close();
    removeRunRoot(fixture.root);
  }
}

async function verify() {
  const sha = targetSha();
  const buildRoot = createRunRoot('n5178-sc02-build');
  let candidateMirror;
  let sameMirror;
  try {
    for (const name of BINARIES) assert.ok(fs.existsSync(realBinaryPath(name)), 'missing prebuilt runtime ' + name);
    const env = sanitizedEnv(buildRoot.root, buildRoot.tmuxSocket);
    const currentVersion = runBinary(realBinaryPath('nession'), ['--version'], env).stdout.trim().split(' ').at(-1);
    const candidate = buildNextReleaseTarball(buildRoot.root, currentVersion);
    const sameTarball = makeRealReleaseTarball(buildRoot.root, currentVersion);
    candidateMirror = await startInstallerFixture(candidate);
    sameMirror = await startInstallerFixture(sameTarball);

    const evidence = [{
      type: 'runtime',
      value: `${process.platform}/${process.arch} checkout ${sha}: current=${currentVersion}, candidate=${candidate.version} (CLI sha256 ${candidate.digests[0]}, asset sha256 ${candidate.checksum})`,
    }];
    for (const topology of TOPOLOGIES) {
      for (const entry of ['cli', 'shell']) {
        await runTopologyParity(topology, entry, currentVersion, candidate, candidateMirror);
      }
      evidence.push({
        type: 'runtime',
        value: `topology=${topology}: CLI and shell upgrade parity committed with matching Current/archive/config/identity/credential hashes and preserved topology`,
      });
    }
    await checkNonRestartAndDelayedDownload(currentVersion, candidate, sameMirror, candidateMirror);
    evidence.push({
      type: 'runtime',
      value: 'same-version no-op, CLI+shell --no-restart refusal, and live serving during delayed download verified',
    });
    return {
      status: 'pass',
      summary: `SC-02 native CLI/shell upgrade parity passed across all 4 topologies, tmux continuity, delayed download, and --no-restart on ${process.platform}/${process.arch}`,
      evidence,
    };
  } finally {
    await Promise.all([candidateMirror?.close(), sameMirror?.close()]);
    removeRunRoot(buildRoot.root);
  }
}

verify().then(value => process.stdout.write(JSON.stringify(value) + '\n')).catch(error => {
  process.stdout.write(JSON.stringify({
    status: 'fail', summary: String(error.stack || error).slice(-3500),
    evidence: [{ type: 'runtime', value: 'SC-02 native upgrade parity verification failed' }],
  }) + '\n');
  process.exitCode = 1;
});
