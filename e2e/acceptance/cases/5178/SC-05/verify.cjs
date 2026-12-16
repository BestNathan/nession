'use strict';

// SC-05 (#5178): Authorized disposable native supervisor maintenance (systemd
// on Linux, launchd on macOS). Never touches a live host manager: requires the
// trusted disposable lane env and a clean unowned manager slot.
// Proves:
//   1. Fail-closed refusal on a published 1.4.2 managed Agent (lacks manager
//      maintenance capability), leaving PID, start time, registration digest,
//      enablement, Current binaries, listener, and tmux pane untouched.
//   2. Real v2 -> newer v2 managed Agent rollback across NESSION_INSTALL_ABORT=commit
//      (restores old Current + old managed release, preserves registration digest,
//      enablement, and tmux pane).
//   3. Real v2 -> newer v2 managed Agent committed upgrade through the supervisor
//      (publishes candidate, restarts under manager with new PID & candidate
//      release, preserves registration digest, enablement, listener, and tmux pane).
const { execFile, spawnSync } = require('node:child_process');
const { promisify } = require('node:util');
const {
  assert, fs, path, root, targetSha, mkdirPrivate, freePort, waitFor,
  waitForTcp, readIdentity, sha256File, downloadOfficialRelease,
  realBinaryPath, makeRealReleaseTarball, startInstallerFixture, runBinary,
  BINARIES,
} = require('../../../shared/release-hardening-cases.cjs');
const {
  binaries, receiptOf, installCurrentFromReal, buildNextReleaseTarball,
} = require('../../../shared/installer-v2-fixture.cjs');
const {
  createRunRoot, removeRunRoot, sanitizedEnv,
} = require('../../../../runner/runtime/test-runtime.js');

const exec = promisify(execFile);
const unit = 'nession-agent.service';
const label = 'com.nession.agent';

function registrationExists(file) {
  try { fs.lstatSync(file); return true; } catch (error) {
    if (error.code === 'ENOENT') return false;
    throw error;
  }
}

function ownsRegistration(file, markers) {
  if (!registrationExists(file) || !fs.lstatSync(file).isFile()) return false;
  const text = fs.readFileSync(file, 'utf8');
  return markers.every(value => {
    const canonical = fs.realpathSync(path.dirname(value)) + path.sep + path.basename(value);
    return text.includes(value) || text.includes(canonical);
  });
}

function supervisor(env, home) {
  const run = (binary, args) => {
    const res = spawnSync(binary, args, { env, encoding: 'utf8', timeout: 30_000 });
    if (res.error) throw res.error;
    return res;
  };
  const call = (binary, args) => {
    const res = run(binary, args);
    assert.equal(res.status, 0, res.stderr || res.stdout);
    return res.stdout;
  };
  if (process.platform === 'linux') {
    const ctl = (...args) => call('systemctl', ['--user', ...args]);
    const prop = name => ctl('show', '-P', name, unit).trim();
    return {
      kind: 'systemd',
      registration: path.join(env.XDG_CONFIG_HOME || path.join(home, '.config'), 'systemd/user', unit),
      read() {
        const load = prop('LoadState');
        assert.ok(['loaded', 'not-found'].includes(load), 'unproven systemd registration state');
        return {
          installed: load === 'loaded',
          pid: Number(prop('MainPID')),
          invocation: prop('InvocationID'),
          registration: prop('FragmentPath'),
        };
      },
      enablement: () => prop('UnitFileState'),
      cleanup(regFile) {
        run('systemctl', ['--user', 'stop', unit]);
        run('systemctl', ['--user', 'disable', unit]);
        if (registrationExists(regFile)) fs.unlinkSync(regFile);
        run('systemctl', ['--user', 'daemon-reload']);
      },
    };
  }
  const uid = process.getuid();
  const guiDomain = 'gui/' + uid;
  const userDomain = 'user/' + uid;
  let selected;
  const readDomain = domain => {
    if (run('launchctl', ['print', domain]).status !== 0) return { inspectable: false, job: null };
    const res = run('launchctl', ['print', domain + '/' + label]);
    if (res.status === 0) {
      return {
        inspectable: true,
        job: {
          domain,
          pid: Number(/^\s*pid = (\d+)$/m.exec(res.stdout)?.[1] || 0),
          registration: /^\s*path = (.+)$/m.exec(res.stdout)?.[1],
        },
      };
    }
    assert.match(res.stderr + res.stdout, /Could not find service ["']?com\.nession\.agent\b/);
    return { inspectable: true, job: null };
  };
  return {
    kind: 'launchd',
    registration: path.join(home, 'Library/LaunchAgents', label + '.plist'),
    read() {
      const gui = readDomain(guiDomain);
      const user = readDomain(userDomain);
      assert.ok(gui.inspectable || user.inspectable, 'no inspectable launchd domain');
      const found = gui.job || user.job;
      if (found) selected = found.domain;
      return {
        installed: Boolean(found),
        pid: found ? found.pid : 0,
        registration: found ? found.registration : undefined,
        domains: { [guiDomain]: gui.job, [userDomain]: user.job },
      };
    },
    enablement: () => call('launchctl', ['print-disabled', selected || guiDomain]).split('\n')
      .find(line => line.includes('"' + label + '"'))?.trim() || 'default',
    cleanup(regFile) {
      for (const domain of [selected, guiDomain, userDomain].filter(Boolean)) {
        run('launchctl', ['bootout', domain + '/' + label]);
      }
      if (registrationExists(regFile)) fs.unlinkSync(regFile);
    },
  };
}

async function bootstrap(env, dir, version, mirror, extraArgs = [], expectTransfers = 1) {
  const args = [path.join(root, 'scripts/install.sh'), '--dir', dir, '--version', version, ...extraArgs];
  const options = {
    env: { ...env, NESSION_RELEASE_BASE_URL: mirror.releaseBase },
    timeout: 180_000,
    maxBuffer: 2 * 1024 * 1024,
  };
  const transfers = mirror.counts.asset;
  try {
    const { stdout, stderr } = await exec('/bin/sh', args, options);
    return { status: 0, output: stdout + '\n' + stderr };
  } catch (error) {
    if (!Number.isInteger(error.code) || error.killed) {
      return { status: null, signal: error.signal, output: (error.stdout || '') + '\n' + (error.stderr || '') };
    }
    return { status: error.code, output: error.stdout + '\n' + error.stderr };
  } finally {
    if (expectTransfers !== null) {
      assert.equal(mirror.counts.asset - transfers, expectTransfers, 'expected one release asset transfer');
    }
  }
}

function readStart(pid, env) {
  const proc = spawnSync('ps', ['-p', String(pid), '-o', 'lstart='], { env, encoding: 'utf8', timeout: 5_000 });
  assert.equal(proc.status, 0, proc.stderr);
  return proc.stdout.trim();
}

function installerDiagnostics(env, home, state, result) {
  const entries = dir => {
    try { return fs.readdirSync(dir).sort().join(', ') || '(empty)'; } catch (error) {
      return `(unreadable: ${error.code || error.message})`;
    }
  };
  const pathStat = relative => {
    try {
      const info = fs.lstatSync(path.join(home, relative));
      return `${relative}: uid=${info.uid} mode=${(info.mode & 0o7777).toString(8)} ` +
        `nlink=${info.nlink} file=${info.isFile()} dir=${info.isDirectory()} symlink=${info.isSymbolicLink()}`;
    } catch (error) {
      return `${relative}: (${error.code || error.message})`;
    }
  };
  const recipeFile = state + '.install-recipe.json';
  let recipe = '(missing)';
  if (fs.existsSync(recipeFile)) {
    try { recipe = JSON.stringify(JSON.parse(fs.readFileSync(recipeFile, 'utf8'))); } catch (error) {
      recipe = `(unreadable: ${error.code || error.message})`;
    }
  }
  return [
    `installer status=${result.status} signal=${result.signal || 'none'}`,
    `home=${home}`,
    `home entries: ${entries(home)}`,
    `runtime entries: ${entries(env.NESSION_RUNTIME_DIR)}`,
    `path stats: ${['agent', 'agent/identity', 'agent-config.token'].map(pathStat).join('; ')}`,
    `recipe: ${recipe}`,
    'installer output:',
    String(result.output || '').slice(-6000),
  ].join('\n');
}

async function verify() {
  const evidence = [];
  if (process.env.NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER !== '1' ||
      process.env.GITHUB_ACTIONS !== 'true' || !process.env.RUNNER_TEMP ||
      !path.isAbsolute(process.env.NESSION_ACCEPTANCE_MANAGER_HOME || '') ||
      !['darwin', 'linux'].includes(process.platform)) {
    return { status: 'pending', summary: 'Requires the trusted disposable native service-manager lane', evidence };
  }
  const sha = targetSha();
  const fixture = createRunRoot('n5178-sc05');
  let mirrorCurrent;
  let mirrorNext;
  let manager;
  let registrationOwned = false;
  let tmux;
  try {
    for (const name of BINARIES) assert.ok(fs.existsSync(realBinaryPath(name)), 'missing prebuilt runtime ' + name);
    const home = mkdirPrivate(path.join(fixture.root, 'nession-home'));
    const env = sanitizedEnv(fixture.root, fixture.tmuxSocket, {
      HOME: process.env.NESSION_ACCEPTANCE_MANAGER_HOME,
      NESSION_HOME: home,
      NESSION_NO_UPDATE_CHECK: '1',
    });
    for (const key of ['XDG_RUNTIME_DIR', 'DBUS_SESSION_BUS_ADDRESS']) {
      if (process.env[key]) env[key] = process.env[key];
    }
    if (process.platform === 'linux') {
      // systemd --user resolves unit files from the manager home, not the
      // isolated fixture home; keep the CLI's registration path aligned.
      env.XDG_CONFIG_HOME = path.join(env.HOME, '.config');
    }
    manager = supervisor(env, env.HOME);
    let clean = false;
    try { clean = !registrationExists(manager.registration) && !manager.read().installed; } catch {
      return { status: 'pending', summary: 'The manager service slot could not be inspected', evidence };
    }
    if (!clean) {
      return { status: 'pending', summary: 'The manager service slot already has an owner', evidence };
    }

    const cli = realBinaryPath('nession');
    const currentVersion = runBinary(cli, ['--version'], env).stdout.trim().split(' ').at(-1);
    const currentTarball = makeRealReleaseTarball(fixture.root, currentVersion);
    mirrorCurrent = await startInstallerFixture(currentTarball);

    tmux = (...args) => {
      const proc = spawnSync('tmux', ['-S', fixture.tmuxSocket, ...args], { env, encoding: 'utf8', timeout: 5_000 });
      if (proc.error) throw proc.error;
      assert.equal(proc.status, 0, proc.stderr);
      return proc.stdout.trim();
    };
    tmux('new-session', '-d', '-s', 'sc05-fixture', "printf 'sc05-sentinel\\n'; exec sleep 1800");
    const panePid = tmux('display-message', '-p', '-t', 'sc05-fixture', '#{pane_pid}');

    // Phase 1: Published 1.4.2 managed Agent must fail closed (lacks manager maintenance capability).
    const legacyDir = path.join(fixture.root, 'legacy-bin');
    downloadOfficialRelease('1.4.2', legacyDir, { env, timeout: 120_000 });
    const legacyCli = path.join(legacyDir, 'nession');
    const legacyPort = await freePort();
    const legacyConfig = path.join(home, 'agent-config.toml');
    const legacyState = path.join(env.NESSION_RUNTIME_DIR, 'agent.pid');
    fs.writeFileSync(legacyConfig, [
      'agent_id = "acceptance-5178-sc05-agent"',
      'server_url = "ws://127.0.0.1:1"',
      'auth_token = "acceptance-5178-sc05-fixture-only"',
      'agent_token = "acceptance-5178-sc05-fixture-only"',
      `listen_address = "127.0.0.1:${legacyPort}"`,
      `tmux_socket_path = ${JSON.stringify(fixture.tmuxSocket)}`,
      'disable_address_autodetect = true',
    ].join('\n') + '\n', { mode: 0o600 });

    const legacyEnv = { ...env, NESSION_INSTALL_DIR: legacyDir };
    try {
      const installSvc = runBinary(legacyCli, ['agent', 'install-service', '--config', legacyConfig, '--pid-file', legacyState], legacyEnv);
      assert.equal(installSvc.status, 0, installSvc.stderr || installSvc.stdout);
    } finally {
      registrationOwned = ownsRegistration(manager.registration, [legacyCli, legacyConfig, legacyState]);
    }
    assert.ok(registrationOwned, 'disposable legacy registration did not pin fixture paths');
    await waitForTcp(legacyPort, 15_000);
    await waitFor(() => manager.read().pid > 0 && fs.existsSync(legacyState), 15_000, 'legacy managed Agent PID record');
    const legacyBefore = manager.read();
    const legacyStart = readStart(legacyBefore.pid, legacyEnv);
    const legacyRegSha = sha256File(manager.registration);
    const legacyEn = manager.enablement();
    const legacyBins = binaries(legacyDir);

    const refused = await bootstrap(legacyEnv, legacyDir, currentVersion, mirrorCurrent);
    assert.notEqual(refused.status, 0, 'legacy 1.4.2 managed upgrade must fail closed');
    assert.match(receiptOf(refused.output), /outcome=unchanged result=failed/);
    assert.equal(manager.read().pid, legacyBefore.pid);
    assert.equal(readStart(legacyBefore.pid, legacyEnv), legacyStart);
    assert.equal(sha256File(manager.registration), legacyRegSha);
    assert.equal(manager.enablement(), legacyEn);
    assert.deepEqual(binaries(legacyDir), legacyBins);
    assert.equal(tmux('display-message', '-p', '-t', 'sc05-fixture', '#{pane_pid}'), panePid);
    await waitForTcp(legacyPort, 10_000);
    evidence.push({
      type: 'runtime',
      value: `${process.platform}/${process.arch} (${manager.kind}): legacy 1.4.2 managed Agent pid=${legacyBefore.pid} refused fail-closed with registration/enablement/binaries/tmux intact`,
    });

    // Clean legacy slot before Phase 2.
    manager.cleanup(manager.registration);
    registrationOwned = false;
    await waitFor(() => !manager.read().installed, 10_000, 'legacy managed Agent cleanup');
    if (fs.existsSync(legacyState)) fs.unlinkSync(legacyState);

    // Phase 2: Real v2 -> newer v2 managed Agent rollback (NESSION_INSTALL_ABORT=commit) + committed upgrade.
    const candidate = buildNextReleaseTarball(fixture.root, currentVersion);
    mirrorNext = await startInstallerFixture(candidate);
    const v2Dir = path.join(fixture.root, 'v2-bin');
    const v2OldBins = installCurrentFromReal(v2Dir);
    const v2Cli = path.join(v2Dir, 'nession');
    const v2Port = await freePort();
    const v2Config = path.join(home, 'agent-config.toml');
    const v2State = path.join(env.NESSION_RUNTIME_DIR, 'agent.pid');
    fs.writeFileSync(v2Config, [
      'agent_id = "acceptance-5178-sc05-v2-agent"',
      'server_url = "ws://127.0.0.1:1"',
      'auth_token = "acceptance-5178-sc05-v2-token"',
      'agent_token = "acceptance-5178-sc05-v2-token"',
      `listen_address = "127.0.0.1:${v2Port}"`,
      `tmux_socket_path = ${JSON.stringify(fixture.tmuxSocket)}`,
      'disable_address_autodetect = true',
    ].join('\n') + '\n', { mode: 0o600 });
    const v2Env = { ...env, NESSION_INSTALL_DIR: v2Dir };

    try {
      // Omit --pid-file so install-service pins the default runtime path and
      // writes the explicit installation home/runtime that managed maintenance
      // requires; v2State is that same default path.
      const installV2 = runBinary(v2Cli, ['agent', 'install-service', '--config', v2Config], v2Env);
      assert.equal(installV2.status, 0, installV2.stderr || installV2.stdout);
    } finally {
      registrationOwned = ownsRegistration(manager.registration, [v2Cli, v2Config, v2State]);
    }
    assert.ok(registrationOwned, 'disposable v2 registration did not pin fixture paths');
    await waitForTcp(v2Port, 15_000);
    await waitFor(() => manager.read().pid > 0 && fs.existsSync(v2State) && readIdentity(v2State).serving === true,
      15_000, 'v2 managed Agent serving PID record');

    const v2Before = manager.read();
    const v2RegSha = sha256File(manager.registration);
    const v2En = manager.enablement();
    assert.equal(readIdentity(v2State).release_version, currentVersion);

    // 2a. Rollback across NESSION_INSTALL_ABORT=commit
    const aborted = await bootstrap({ ...v2Env, NESSION_INSTALL_ABORT: 'commit' }, v2Dir, candidate.version, mirrorNext);
    const journal = path.join(home, '.install-transaction.json');
    assert.notEqual(aborted.status, 0,
      'commit abort must terminate installer\n' + installerDiagnostics(v2Env, home, v2State, aborted));
    assert.ok(fs.existsSync(journal),
      'commit abort must leave a recovery journal\n' + installerDiagnostics(v2Env, home, v2State, aborted));
    const retained = fs.readFileSync(journal, 'utf8');

    // --no-restart explicitly refuses pending service recovery and must retain
    // the journal and preimages instead of reporting a false outcome.
    const refusedRecovery = await bootstrap(v2Env, v2Dir, candidate.version, mirrorNext, ['--no-restart'], null);
    assert.notEqual(refusedRecovery.status, 0, '--no-restart must refuse pending service recovery');
    assert.match(receiptOf(refusedRecovery.output), /outcome=recovery-blocked result=failed/);
    assert.equal(fs.readFileSync(journal, 'utf8'), retained,
      'refused recovery changed the journal');

    // Normal recovery rolls back the interrupted pre-activation transaction
    // and restores the old managed release; the requested install then hits
    // the injected commit fault and rolls back again, proving the supervisor
    // restart, old release restoration, and the rollback receipt.
    const recovered = await bootstrap({ ...v2Env, NESSION_INSTALL_FAULT: 'commit' }, v2Dir,
      candidate.version, mirrorNext, [], null);
    assert.notEqual(recovered.status, 0, 'injected commit fault must fail the requested install');
    assert.match(recovered.output, /Recovered an interrupted install/);
    assert.match(receiptOf(recovered.output), /outcome=rolled-back result=failed/);
    assert.ok(!fs.existsSync(journal), 'journal remained after recovered rollback');
    await waitForTcp(v2Port, 15_000);
    const afterRollback = manager.read();
    assert.notEqual(afterRollback.pid, v2Before.pid, 'rollback must restart managed Agent');
    assert.equal(readIdentity(v2State).release_version, currentVersion);
    assert.deepEqual(binaries(v2Dir), v2OldBins);
    assert.equal(sha256File(manager.registration), v2RegSha);
    assert.equal(manager.enablement(), v2En);
    assert.equal(tmux('display-message', '-p', '-t', 'sc05-fixture', '#{pane_pid}'), panePid);
    evidence.push({
      type: 'runtime',
      value: `${process.platform}/${process.arch} (${manager.kind}): commit-abort rollback restored ${currentVersion} (pid ${v2Before.pid} -> ${afterRollback.pid}) with registration/enablement/tmux intact`,
    });

    // 2b. Committed upgrade through supervisor
    const upgraded = await bootstrap(v2Env, v2Dir, candidate.version, mirrorNext);
    assert.equal(upgraded.status, 0, upgraded.output.slice(-2000));
    assert.match(receiptOf(upgraded.output), /outcome=committed result=ok/);
    await waitForTcp(v2Port, 15_000);
    const afterUpgrade = manager.read();
    assert.notEqual(afterUpgrade.pid, afterRollback.pid, 'upgrade must restart managed Agent');
    assert.equal(readIdentity(v2State).release_version, candidate.version);
    assert.deepEqual(binaries(v2Dir), candidate.digests);
    assert.equal(sha256File(manager.registration), v2RegSha);
    assert.equal(manager.enablement(), v2En);
    assert.equal(tmux('display-message', '-p', '-t', 'sc05-fixture', '#{pane_pid}'), panePid);
    assert.match(tmux('capture-pane', '-p', '-t', 'sc05-fixture'), /sc05-sentinel/);
    evidence.push({
      type: 'runtime',
      value: `${process.platform}/${process.arch} checkout ${sha} (${manager.kind}): committed ${currentVersion} -> ${candidate.version} (pid ${afterRollback.pid} -> ${afterUpgrade.pid}), registration sha256=${v2RegSha.slice(0, 12)}, enablement=${v2En}, tmux pane=${panePid} preserved`,
    });

    return {
      status: 'pass',
      summary: `SC-05 native ${manager.kind} fail-closed refusal, commit-abort rollback, and committed upgrade passed in authorized disposable lane on ${process.platform}/${process.arch}`,
      evidence,
    };
  } finally {
    try {
      if (tmux) {
        spawnSync('tmux', ['-S', fixture.tmuxSocket, 'kill-server'], { encoding: 'utf8', timeout: 5_000 });
      }
      if (registrationOwned && manager) manager.cleanup(manager.registration);
      await Promise.all([mirrorCurrent?.close(), mirrorNext?.close()]);
    } finally {
      removeRunRoot(fixture.root);
    }
  }
}

verify().then(value => process.stdout.write(JSON.stringify(value) + '\n')).catch(error => {
  process.stdout.write(JSON.stringify({
    status: 'fail', summary: String(error.stack || error).slice(-12000),
    evidence: [{ type: 'runtime', value: 'Disposable native service-manager installer verification failed' }],
  }) + '\n');
  process.exitCode = 1;
});
