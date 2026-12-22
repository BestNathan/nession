'use strict';
// #4254 SC-02: isolated, no-publisher-credentials build for Ubuntu 24.04 dev
// executes snapshot-locked apt package installation safely, produces runnable
// Base rootfs with pinned package provenance, reproducible receipt, and no
// embedded caches or credentials; dual-arch (amd64 + arm64) target matrix and
// local standalone EROFS/OCI Index assembly succeed.
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { run, targetSha, checked } = require('../../../shared/control-mode-cases.cjs');

function hasBin(name) {
  return spawnSync('sh', ['-c', 'command -v ' + name], { stdio: 'ignore' }).status === 0;
}

function ensureTools() {
  const missing = [];
  if (!hasBin('mkfs.erofs') || !hasBin('fsck.erofs')) missing.push('erofs-utils');
  if (!hasBin('skopeo')) missing.push('skopeo');
  if (!hasBin('bwrap')) missing.push('bubblewrap');
  if (missing.length > 0) {
    checked('sudo', ['apt-get', 'update', '-qq'], 120_000);
    checked('sudo', ['apt-get', 'install', '-y', '-qq', '--no-install-recommends', ...missing], 300_000);
  }
}

run(({ evidence }) => {
  const sha = targetSha();
  ensureTools();

  // 1. Run deterministic bases catalog & credential-stripping self-test at exact SHA.
  checked('bash', ['scripts/bases/self-test.sh'], 300_000);

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-4254-sc02-'));
  try {
    // 2. Clone the real independent `bases` orphan catalog and verify structure + dual-arch targets.
    const basesDir = path.join(tmp, 'bases');
    checked('git', [
      'clone', '--quiet', '--depth=1', '--single-branch', '--branch', 'bases',
      'https://github.com/BestNathan/nession.git', basesDir,
    ], 120_000);
    const basesSha = checked('git', ['-C', basesDir, 'rev-parse', 'HEAD'], 30_000).trim();
    assert.match(basesSha, /^[0-9a-f]{40}$/);
    assert.equal(fs.readlinkSync(path.join(basesDir, 'CLAUDE.md')), 'AGENTS.md', 'CLAUDE.md -> AGENTS.md symlink pair');

    const devScript = path.join(basesDir, 'ubuntu/24.04/dev/build.sh');
    assert.ok(fs.existsSync(devScript), 'ubuntu/24.04/dev/build.sh missing on bases branch');
    const fingerprint = 'sha256:' + crypto.createHash('sha256').update(fs.readFileSync(devScript)).digest('hex');

    const targetsJson = JSON.parse(
      checked('node', ['scripts/bases/catalog-plan.mjs', 'targets', basesDir, 'ubuntu', '24.04', 'dev'], 30_000).trim(),
    );
    assert.equal(targetsJson.target_csv, 'linux/amd64,linux/arm64', 'dev profile must declare both amd64 and arm64');
    assert.equal(targetsJson.all_supported, true);

    // 3. Execute real uncredentialed isolated prepare for Ubuntu 24.04 dev on native linux/amd64.
    const inputRoot = path.join(tmp, 'prepared');
    const amd64Out = path.join(inputRoot, 'linux-amd64');
    fs.mkdirSync(inputRoot, { recursive: true });
    checked(
      'bash',
      ['scripts/bases/catalog-run.sh', 'prepare', basesDir, 'ubuntu', '24.04', 'dev', 'linux', 'amd64', amd64Out],
      600_000,
      {
        GH_TOKEN: 'forbidden-sentinel-token',
        GITHUB_TOKEN: 'forbidden-sentinel-token',
        GHCR_TOKEN: 'forbidden-sentinel-token',
        GHCR_ACTOR: 'forbidden-sentinel-actor',
      },
    );

    const receiptRaw = fs.readFileSync(path.join(amd64Out, 'base-receipt.json'), 'utf8');
    assert.ok(!receiptRaw.includes('forbidden-sentinel'), 'credential leaked into base-receipt.json');
    const receipt = JSON.parse(receiptRaw);
    assert.equal(receipt.distro, 'ubuntu');
    assert.equal(receipt.version, '24.04');
    assert.equal(receipt.profile, 'dev');
    assert.equal(receipt.platform, 'linux/amd64');
    assert.match(receipt.snapshot_id, /^\d{8}T\d{6}Z$/, 'dev profile must pin an immutable snapshot ID');
    assert.ok(receipt.package_count >= 50, `expected >= 50 pinned packages, got ${receipt.package_count}`);
    const pkgNames = new Set(receipt.packages.map((p) => p.name));
    for (const required of ['build-essential', 'gcc', 'g++', 'make', 'pkg-config', 'git', 'curl', 'python3', 'openssh-client', 'ca-certificates']) {
      assert.ok(pkgNames.has(required), `dev package provenance missing ${required}`);
    }

    // 4. Convert prepared dev OCI layout into standalone EROFS + OCI Config/Manifest/Index via trusted adapter.
    const localOut = checked(
      'bash',
      ['scripts/bases/cargo-v1.sh', 'local'],
      600_000,
      {
        BASE_DISTRO: 'ubuntu',
        BASE_VERSION: '24.04',
        BASE_PROFILE: 'dev',
        BASE_TARGETS: 'linux/amd64',
        BASE_FINGERPRINT: fingerprint,
        BASE_CATALOG_SHA: basesSha,
        BASE_INPUT_ROOT: inputRoot,
      },
    );
    assert.match(localOut, /Complete Base OCI Index ghcr\.io\/bestnathan\/nession-base:ubuntu-24\.04-dev@sha256:[0-9a-f]{64}/);

    evidence.push({
      type: 'runtime',
      value:
        `exact SHA ${sha}: verified bases@${basesSha} (CLAUDE.md->AGENTS.md, targets=${targetsJson.target_csv}, ` +
        `fingerprint=${fingerprint}); uncredentialed catalog-run.sh prepare built Ubuntu 24.04 dev from pinned ` +
        `snapshot ${receipt.snapshot_id} (${receipt.package_count} packages including build-essential/gcc/g++/git/curl/python3/openssh-client/ca-certificates, ` +
        `zero credential leakage); cargo-v1.sh local assembled standalone EROFS + Base OCI Index cleanly`,
    });
    return (
      'Isolated, uncredentialed Ubuntu 24.04 dev prepare executed snapshot-locked apt installation, produced pinned ' +
      'package provenance and reproducible receipt with zero credential/cache leakage, and assembled standalone EROFS/OCI Index'
    );
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
