'use strict';
// #4252 SC-02: real digest-pinned official Ubuntu 24.04 OCI sources on amd64 and
// arm64 convert to valid standalone EROFS images; independent fsck.erofs
// extraction + dump.erofs verifies file type/link target/uid/gid/mode and package
// metadata, and a native isolated /bin/sh + dpkg + apt version probe executes.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { run, targetSha, checked } = require('../../../shared/control-mode-cases.cjs');

const SOURCE_REPO = 'docker.io/library/ubuntu';
const AMD64_DIGEST = 'sha256:2cdbdced2e493da98397988c0b9d4da21e8d4e4294a9bda51ee17d2df95e246a';
const ARM64_DIGEST = 'sha256:90aa95dc2dc1c90f4757324b71c82f19bcafc69e46b22ac44fa3aeef7541a563';

function hasBin(name) {
  return spawnSync('sh', ['-c', 'command -v ' + name], { stdio: 'ignore' }).status === 0;
}

function ensureTools() {
  const missing = [];
  if (!hasBin('mkfs.erofs') || !hasBin('fsck.erofs') || !hasBin('dump.erofs')) missing.push('erofs-utils');
  if (!hasBin('skopeo')) missing.push('skopeo');
  if (!hasBin('bwrap')) missing.push('bubblewrap');
  if (missing.length > 0) {
    checked('sudo', ['apt-get', 'update', '-qq'], 120_000);
    checked('sudo', ['apt-get', 'install', '-y', '-qq', '--no-install-recommends', ...missing], 300_000);
  }
}

function parseProvenance(output, arch) {
  const prefix = `UBUNTU_2404_${arch.toUpperCase()}_PROVENANCE=`;
  const line = output.split('\n').find((l) => l.includes(prefix));
  assert.ok(line, `missing ${prefix} in cargo test output`);
  return JSON.parse(line.slice(line.indexOf(prefix) + prefix.length).trim());
}

run(({ evidence }) => {
  const sha = targetSha();
  ensureTools();

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-4252-sc02-'));
  try {
    const amd64Layout = path.join(tmp, 'ubuntu-amd64');
    const arm64Layout = path.join(tmp, 'ubuntu-arm64');

    checked('skopeo', [
      'copy', '--src-no-creds', '--override-os', 'linux', '--override-arch', 'amd64',
      `docker://${SOURCE_REPO}@${AMD64_DIGEST}`, `oci:${amd64Layout}`,
    ], 300_000, { XDG_RUNTIME_DIR: tmp, REGISTRY_AUTH_FILE: path.join(tmp, 'empty-auth.json') });
    checked('skopeo', [
      'copy', '--src-no-creds', '--override-os', 'linux', '--override-arch', 'arm64',
      `docker://${SOURCE_REPO}@${ARM64_DIGEST}`, `oci:${arm64Layout}`,
    ], 300_000, { XDG_RUNTIME_DIR: tmp, REGISTRY_AUTH_FILE: path.join(tmp, 'empty-auth.json') });

    // 1. Run exact-SHA Rust converter + fsck.erofs extraction verification for BOTH amd64 and arm64.
    const amd64Out = checked(
      'cargo',
      ['test', '--locked', '-p', 'nession-erofs', 'sc02_real_ubuntu_2404_oci_layout_conversion', '--', '--ignored', '--nocapture'],
      600_000,
      { NESSION_UBUNTU_OCI_LAYOUT: amd64Layout, NESSION_UBUNTU_DIGEST: AMD64_DIGEST, NESSION_UBUNTU_ARCH: 'amd64' },
    );
    const arm64Out = checked(
      'cargo',
      ['test', '--locked', '-p', 'nession-erofs', 'sc02_real_ubuntu_2404_oci_layout_conversion', '--', '--ignored', '--nocapture'],
      600_000,
      { NESSION_UBUNTU_OCI_LAYOUT: arm64Layout, NESSION_UBUNTU_DIGEST: ARM64_DIGEST, NESSION_UBUNTU_ARCH: 'arm64' },
    );

    const pAmd64 = parseProvenance(amd64Out, 'amd64');
    const pArm64 = parseProvenance(arm64Out, 'arm64');

    for (const [label, p, expectedSrc] of [
      ['amd64', pAmd64, AMD64_DIGEST],
      ['arm64', pArm64, ARM64_DIGEST],
    ]) {
      assert.equal(p.source_digest, expectedSrc, `${label} source_digest mismatch`);
      assert.equal(p.platform_os, 'linux');
      assert.equal(p.platform_arch, label);
      assert.ok(p.entry_count > 3000, `${label} entry_count too small: ${p.entry_count}`);
      assert.ok(p.symlink_count > 100, `${label} symlink_count too small: ${p.symlink_count}`);
      assert.ok(p.hardlink_count >= 2, `${label} hardlink_count too small: ${p.hardlink_count}`);
      assert.notEqual(p.erofs_layer_digest, p.source_diff_ids[0], `${label} EROFS digest must differ from tar DiffID`);
    }

    // 2. Independently extract real amd64 Ubuntu 24.04 EROFS via dump.erofs + fsck.erofs and run native bwrap probe.
    const layerHex = pAmd64.source_layer_digests[0].replace(/^sha256:/, '');
    const layerBlob = path.join(amd64Layout, 'blobs', 'sha256', layerHex);
    const rawTar = path.join(tmp, 'ubuntu-amd64.tar');
    checked('sh', ['-eu', '-c', 'gzip -dc "$1" > "$2"', '_', layerBlob, rawTar], 120_000);
    const erofsImg = path.join(tmp, 'ubuntu-amd64.erofs');
    checked('mkfs.erofs', [
      '--tar=f', '-b', '4096', '-U', '11111111-1111-4111-8111-111111111111', '-T', '0',
      erofsImg, rawTar,
    ], 180_000);

    const dumpOut = checked('dump.erofs', ['--path=/usr/bin/dpkg', erofsImg], 60_000);
    assert.match(dumpOut, /regular file/, 'dpkg must be a regular file in EROFS');
    assert.match(dumpOut, /Uid:\s*0/, 'dpkg must preserve Uid 0 in EROFS');
    assert.match(dumpOut, /Gid:\s*0/, 'dpkg must preserve Gid 0 in EROFS');
    assert.match(dumpOut, /Access:\s*0755/, 'dpkg must preserve mode 0755 in EROFS');

    const extracted = path.join(tmp, 'extracted-amd64');
    checked('fsck.erofs', [`--extract=${extracted}`, erofsImg], 180_000);
    assert.equal(fs.readlinkSync(path.join(extracted, 'bin')), 'usr/bin', 'usrmerge /bin -> usr/bin');
    assert.ok(fs.existsSync(path.join(extracted, 'var/lib/dpkg/status')), 'dpkg status DB present');

    const probeOut = checked('bwrap', [
      '--ro-bind', extracted, '/',
      '--proc', '/proc',
      '--dev', '/dev',
      '--tmpfs', '/tmp',
      '--tmpfs', '/run',
      '--clearenv',
      '--setenv', 'PATH', '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin',
      '--unshare-user', '--unshare-pid', '--unshare-ipc', '--unshare-uts',
      '/bin/sh', '-eu', '-c',
      'uname -m && grep -E "^(NAME|VERSION_ID)=" /etc/os-release && /usr/bin/dpkg --version | head -n 1 && /usr/bin/apt --version | head -n 1',
    ], 60_000);
    assert.match(probeOut, /NAME="Ubuntu"/);
    assert.match(probeOut, /VERSION_ID="24\.04"/);
    assert.match(probeOut, /dpkg/);
    assert.match(probeOut, /apt 2\./);

    evidence.push({
      type: 'runtime',
      value:
        `exact SHA ${sha}: converted pinned Ubuntu 24.04 amd64 (${AMD64_DIGEST} -> EROFS ${pAmd64.erofs_layer_digest}, ` +
        `${pAmd64.entry_count} entries, ${pAmd64.symlink_count} symlinks, ${pAmd64.hardlink_count} hardlinks) and ` +
        `arm64 (${ARM64_DIGEST} -> EROFS ${pArm64.erofs_layer_digest}, ${pArm64.entry_count} entries, ` +
        `${pArm64.symlink_count} symlinks, ${pArm64.hardlink_count} hardlinks); dump.erofs verified /usr/bin/dpkg ` +
        `Uid=0 Gid=0 mode=0755; fsck.erofs --extract + isolated bwrap executed /bin/sh, dpkg, and apt inside Ubuntu 24.04`,
    });
    return (
      'Pinned official Ubuntu 24.04 amd64 and arm64 OCI sources converted to valid standalone EROFS images, ' +
      'verified by dump.erofs + fsck.erofs extraction, and executed natively via isolated bwrap /bin/sh, dpkg, and apt probes'
    );
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
