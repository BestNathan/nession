'use strict';

const { execFile } = require('node:child_process');
const { promisify } = require('node:util');
const {
  assert, fs, path, root, targetSha, mkdirPrivate, sha256File,
  realBinaryPath, makeRealReleaseTarball, startInstallerFixture,
  runBinary, BINARIES,
} = require('../../../shared/release-hardening-cases.cjs');
const {
  createRunRoot, removeRunRoot, sanitizedEnv,
} = require('../../../../runner/runtime/test-runtime.js');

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

function writePreV2Fixture(dir, oldVersion, majorContract) {
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  const upgradeBranch = majorContract === 'v1'
    ? `echo "nession-upgrade-v1 ${oldVersion}"`
    : 'exit 2';
  const script = [
    '#!/bin/sh',
    'case "$1" in',
    `  --upgrade-contract) ${upgradeBranch} ;;`,
    '  --install-handoff-contract) exit 2 ;;',
    `  --version) echo "nession ${oldVersion}" ;;`,
    '  install|update) echo "legacy mutation was called" >&2; exit 77 ;;',
    '  *) exit 2 ;;',
    'esac',
  ].join('\n') + '\n';
  for (const name of BINARIES) {
    const target = path.join(dir, name);
    fs.writeFileSync(target, script, { mode: 0o700 });
  }
}

async function checkPreV2Refusal(oldVersion, majorContract, candidate, good, corrupt) {
  const fixture = createRunRoot('n5178');
  try {
    const dir = path.join(fixture.root, 'bin');
    const home = mkdirPrivate(path.join(fixture.home, '.nession'));
    const env = sanitizedEnv(fixture.root, fixture.tmuxSocket, {
      NESSION_INSTALL_DIR: dir, NESSION_NO_UPDATE_CHECK: '1',
    });
    writePreV2Fixture(dir, oldVersion, majorContract);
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

    const config = path.join(home, 'agent-config.toml');
    const identity = path.join(mkdirPrivate(path.join(home, 'agent')), 'identity');
    const credential = path.join(home, 'agent-config.token');
    fs.writeFileSync(identity, 'acceptance-5178-agent\n', { mode: 0o600 });
    fs.writeFileSync(credential, 'acceptance-5178-fixture-only\n', { mode: 0o600 });
    fs.writeFileSync(config, [
      'agent_id = "acceptance-5178-agent"',
      'server_url = "ws://127.0.0.1:1"',
      'auth_token = "acceptance-5178-fixture-only"',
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

    // 1. Tampered target checksum fails closed before handoff.
    const badAsset = await bootstrap(env, dir, candidate.version, corrupt);
    assert.notEqual(badAsset.status, 0);
    assert.match(badAsset.output, /checksum mismatch/);
    assert.doesNotMatch(badAsset.output, /legacy mutation was called/);
    assertUnchanged();

    // 2. Unknown/unresolved journal fails closed with recovery-blocked and journal intact.
    const unresolved = JSON.stringify({ schema: 999, install_dir: dir }) + '\n';
    fs.writeFileSync(journal, unresolved, { mode: 0o600 });
    const blocked = await bootstrap(env, dir, candidate.version, good);
    assert.notEqual(blocked.status, 0);
    assert.match(result(blocked.output), /outcome=recovery-blocked result=failed/);
    assert.doesNotMatch(blocked.output, /legacy mutation was called/);
    assert.equal(fs.readFileSync(journal, 'utf8'), unresolved);
    assertUnchanged();
    fs.unlinkSync(journal);

    // 3. Valid V2 candidate refuses pre-v2 Current fail-closed with zero destructive mutation.
    const refused = await bootstrap(env, dir, candidate.version, good);
    assert.notEqual(refused.status, 0, `pre-v2 ${oldVersion} (${majorContract}) must fail closed`);
    assert.match(result(refused.output), /outcome=unchanged result=failed/);
    assert.match(refused.output, /predates the supported nession-install-handoff-v2 upgrade floor/);
    assert.doesNotMatch(refused.output, /legacy mutation was called/);
    assertUnchanged();
    assert.ok(!fs.existsSync(journal), 'pre-v2 floor refusal left a journal');

    return {
      type: 'runtime',
      value: `pre-v2 ${oldVersion} (${majorContract}, CLI sha256 ${before[0]}) refused fail-closed at V2 floor with one GET; legacy mutator never invoked; binaries, config, identity and credential unchanged; bad checksum and unknown journal refused`,
    };
  } finally {
    removeRunRoot(fixture.root);
  }
}

async function checkFreshV2Bootstrap(candidate, good) {
  const fixture = createRunRoot('n5178-fresh');
  try {
    const dir = path.join(fixture.root, 'bin');
    const home = path.join(fixture.home, '.nession');
    const env = sanitizedEnv(fixture.root, fixture.tmuxSocket, {
      NESSION_INSTALL_DIR: dir, NESSION_NO_UPDATE_CHECK: '1',
    });
    const installed = await bootstrap(env, dir, candidate.version, good);
    assert.equal(installed.status, 0, `fresh V2 bootstrap failed: ${installed.output}`);
    const receipt = result(installed.output);
    assert.match(receipt, /outcome=committed result=ok/);
    assert.ok(receipt.includes(`to=${candidate.version}`), `unexpected fresh receipt: ${receipt}`);
    assert.deepEqual(binaries(dir), candidate.digests);
    assert.ok(!fs.existsSync(path.join(home, '.install-transaction.json')), 'fresh install left a journal');
    return {
      type: 'runtime',
      value: `fresh V2 bootstrap committed ${candidate.version} with one GET; all three binary digests match`,
    };
  } finally {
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
    const evidence = [{
      type: 'runtime',
      value: `${process.platform}/${process.arch} checkout ${sha}; candidate CLI sha256 ${candidate.digests[0]}; asset sha256 ${candidate.checksum}`,
    }];
    evidence.push(await checkPreV2Refusal('1.4.2', 'v1', candidate, good, corrupt));
    evidence.push(await checkPreV2Refusal('1.0.1', 'no-token', candidate, good, corrupt));
    evidence.push(await checkFreshV2Bootstrap(candidate, good));
    return {
      status: 'pass',
      summary: 'V2 compatibility floor enforced: pre-v2 v1-only and no-token fixtures refused fail-closed without mutation, tampered target and unknown journal refused, and fresh V2 bootstrap committed',
      evidence,
    };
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
    evidence: [{ type: 'runtime', value: 'The V2 compatibility-floor observations did not complete' }],
  }) + '\n');
  process.exitCode = 1;
});
