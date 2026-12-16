'use strict';

const { execFile } = require('node:child_process');
const { promisify } = require('node:util');
const {
  assert, fs, path, root, targetSha, mkdirPrivate, freePort, waitFor,
  readIdentity, sha256File, downloadOfficialRelease, realBinaryPath,
  makeRealReleaseTarball, startInstallerFixture, runBinary, spawnBinary, BINARIES,
} = require('../../../shared/release-hardening-cases.cjs');
const { reap } = require('../../../shared/persistent-daemon-cases.cjs');
const {
  createRunRoot, removeRunRoot, sanitizedEnv,
} = require('../../../../runner/runtime/test-runtime.js');
const { waitForTcp } = require('../../../../runner/runtime/full-stack.js');

const exec = promisify(execFile);
const binaries = dir => BINARIES.map(name => sha256File(path.join(dir, name)));

function result(output) {
  const receipts = output.split('\n').filter(line => line.startsWith('nession-install-result-v1 '));
  assert.equal(receipts.length, 1, 'expected one authoritative installer receipt');
  return receipts[0];
}

async function bootstrap(env, dir, version, mirror) {
  const args = [path.join(root, 'scripts/install.sh'), '--dir', dir, '--version', version];
  const options = {
    env: { ...env, NESSION_RELEASE_BASE_URL: mirror.releaseBase },
    timeout: 180_000,
    maxBuffer: 1024 * 1024,
  };
  const transfers = mirror.counts.asset;
  try {
    const { stdout, stderr } = await exec('/bin/sh', args, options);
    return { status: 0, output: stdout + '\n' + stderr };
  } catch (error) {
    if (!Number.isInteger(error.code) || error.killed) throw error;
    return { status: error.code, output: error.stdout + '\n' + error.stderr };
  } finally {
    assert.equal(mirror.counts.asset - transfers, 1, 'expected exactly one release asset transfer');
  }
}

async function checkPublished(oldVersion, majorContract, candidate, good, corrupt) {
  const fixture = createRunRoot('n5178');
  const children = [];
  try {
    const dir = path.join(fixture.root, 'bin');
    const home = mkdirPrivate(path.join(fixture.home, '.nession'));
    const env = sanitizedEnv(fixture.root, fixture.tmuxSocket, {
      NESSION_INSTALL_DIR: dir, NESSION_NO_UPDATE_CHECK: '1',
    });
    downloadOfficialRelease(oldVersion, dir, { env, timeout: 120_000 });
    const old = path.join(dir, 'nession');
    assert.equal(runBinary(old, ['--version'], env).stdout.trim(), 'nession ' + oldVersion);
    const oldContract = runBinary(old, ['--upgrade-contract'], env);
    if (majorContract === 'v1') {
      assert.equal(oldContract.status, 0);
      assert.equal(oldContract.stdout.trim(), 'nession-upgrade-v1 ' + oldVersion);
    } else {
      assert.notEqual(oldContract.status, 0);
      assert.doesNotMatch(oldContract.stdout, /nession-upgrade-v1/);
    }
    assert.notEqual(runBinary(old, ['--install-handoff-contract'], env).status, 0);

    const port = await freePort();
    const config = path.join(home, 'agent-config.toml');
    const identity = path.join(mkdirPrivate(path.join(home, 'agent')), 'identity');
    const credential = path.join(home, 'agent-config.token');
    fs.writeFileSync(identity, 'acceptance-5178-agent\n', { mode: 0o600 });
    fs.writeFileSync(credential, 'acceptance-5178-fixture-only\n', { mode: 0o600 });
    fs.writeFileSync(config, [
      'agent_id = "acceptance-5178-agent"',
      'server_url = "ws://127.0.0.1:1"',
      'auth_token = "acceptance-5178-fixture-only"',
      `listen_address = "127.0.0.1:${port}"`,
      `tmux_socket_path = ${JSON.stringify(fixture.tmuxSocket)}`,
      'disable_address_autodetect = true',
    ].join('\n') + '\n', { mode: 0o600 });
    const retained = [config, identity, credential];
    const retainedDigests = retained.map(sha256File);
    const before = binaries(dir);
    const archives = path.join(home, 'versions');
    const journal = path.join(home, '.install-transaction.json');
    const assertUnchanged = () => {
      assert.deepEqual(binaries(dir), before);
      assert.deepEqual(retained.map(sha256File), retainedDigests);
      assert.ok(!fs.existsSync(archives), 'refusal created an archive');
    };

    const badAsset = await bootstrap(env, dir, candidate.version, corrupt);
    assert.notEqual(badAsset.status, 0);
    assert.match(badAsset.output, /checksum mismatch/);
    assertUnchanged();

    const unresolved = JSON.stringify({ schema: 999, install_dir: dir }) + '\n';
    fs.writeFileSync(journal, unresolved, { mode: 0o600 });
    const blocked = await bootstrap(env, dir, candidate.version, good);
    assert.notEqual(blocked.status, 0);
    assert.match(result(blocked.output), /outcome=recovery-blocked result=failed/);
    assert.equal(fs.readFileSync(journal, 'utf8'), unresolved);
    assertUnchanged();
    fs.unlinkSync(journal);

    if (majorContract === 'v1') {
      const record = path.join(env.NESSION_RUNTIME_DIR, 'agent.pid');
      const child = spawnBinary(old, ['agent', 'start', '--foreground', '--config', config,
        '--pid-file', record], env);
      children.push(child);
      await waitForTcp(port, 12_000, child, 'published Agent');
      await waitFor(() => fs.existsSync(record) && readIdentity(record).pid === child.pid,
        12_000, 'published Agent owns its isolated listener and PID record');
      const original = readIdentity(record);
      assert.equal(original.kind, 'agent');
      assert.equal(original.release_version, oldVersion);
      const active = await bootstrap(env, dir, candidate.version, good);
      assert.notEqual(active.status, 0, 'historical active launch had no replayable recipe');
      assert.match(result(active.output), /outcome=unchanged result=failed/);
      assertUnchanged();
      assert.ok(!fs.existsSync(journal), 'active preflight refusal left a journal');
      assert.equal(child.exitCode, null);
      assert.equal(child.signalCode, null);
      assert.deepEqual(readIdentity(record), original);
      await waitForTcp(port, 12_000, child, 'published Agent after refusal');
      await reap(children);
    }

    const applied = await bootstrap(env, dir, candidate.version, good);
    assert.equal(applied.status, 0, 'stopped published migration failed');
    const receipt = result(applied.output);
    assert.match(receipt, /outcome=committed result=ok/);
    assert.ok(receipt.includes(`from=${oldVersion} to=${candidate.version}`), 'wrong Current/target result');
    assert.deepEqual(binaries(dir), candidate.digests);
    assert.deepEqual(binaries(path.join(archives, oldVersion, 'bin')), before);
    assert.deepEqual(retained.map(sha256File), retainedDigests);
    assert.ok(!fs.existsSync(journal), 'committed migration left a journal');
    return {
      type: 'runtime',
      value: `published ${oldVersion} (${majorContract}, CLI sha256 ${before[0]}) stopped bridge committed with one GET; archive and Current digests match; config, identity and credential retained; bad checksum and unknown journal refused` +
        (majorContract === 'v1' ? '; active legacy Agent refused with its original PID and listener intact' : ''),
    };
  } finally {
    await reap(children);
    removeRunRoot(fixture.root);
  }
}

async function verify() {
  const sha = targetSha();
  const fixture = createRunRoot('n5178-release');
  const env = sanitizedEnv(fixture.root, fixture.tmuxSocket);
  let good;
  let corrupt;
  try {
    for (const name of BINARIES) assert.ok(fs.existsSync(realBinaryPath(name)), 'missing prebuilt runtime ' + name);
    const cli = realBinaryPath('nession');
    const versionProbe = runBinary(cli, ['--version'], env);
    assert.equal(versionProbe.status, 0);
    const version = versionProbe.stdout.trim().split(' ').at(-1);
    const contract = runBinary(cli, ['--install-handoff-contract'], env);
    assert.equal(contract.status, 0);
    assert.ok(contract.stdout.startsWith(`nession-install-handoff-v2 ${version} `));
    const candidate = {
      ...makeRealReleaseTarball(fixture.root, version),
      digests: BINARIES.map(name => sha256File(realBinaryPath(name))),
    };
    good = await startInstallerFixture(candidate);
    corrupt = await startInstallerFixture({ ...candidate, checksum: '0'.repeat(64) });
    const evidence = [{ type: 'runtime', value: `${process.platform}/${process.arch} checkout ${sha}; candidate CLI sha256 ${candidate.digests[0]}; asset sha256 ${candidate.checksum}` }];
    evidence.push(await checkPublished('1.4.2', 'v1', candidate, good, corrupt));
    evidence.push(await checkPublished('1.0.1', 'no-token', candidate, good, corrupt));
    return { status: 'pending', summary: 'Published stopped bridges and active safety verified; a live historical startup with proven replay inputs is still required', evidence };
  } finally {
    try {
      await Promise.all([good?.close(), corrupt?.close()]);
    } finally {
      removeRunRoot(fixture.root);
    }
  }
}

verify().then(value => process.stdout.write(JSON.stringify(value) + '\n')).catch(error => {
  process.stdout.write(JSON.stringify({
    status: 'fail', summary: String(error.stack || error).slice(-3500),
    evidence: [{ type: 'runtime', value: 'The published release bridge observations did not complete' }],
  }) + '\n');
  process.exitCode = 1;
});
