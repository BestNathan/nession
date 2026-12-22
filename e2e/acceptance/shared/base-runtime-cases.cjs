'use strict';
// Shared pinned GHCR Base Runtime + Toolchain artifact helper for #4245, #4255, #4247.
// All artifacts are pinned by immutable OCI Index and per-platform EROFS layer digests
// handed off by #4252/#4254 and #4160. Zero mutable-tag trust, zero credentials.
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { checked } = require('./control-mode-cases.cjs');

const BASE_REPO = 'ghcr.io/bestnathan/nession-base';
const TOOLCHAIN_REPO = 'ghcr.io/bestnathan/nession-toolchain';

const ARTIFACTS = {
  ubuntuMinimal: {
    repo: BASE_REPO,
    index: 'sha256:257fbf137bf75429db37a6bc2e45a7d1c74286133885d5c6e07798465f869b80',
    amd64: {
      manifest: 'sha256:99765e9229b382db0f93ad1870ccb782a98d826e918eeeaa66bb520fb58fb1f1',
      layer: 'sha256:c0bd0ffbcbcab17aef37a434855ae640c1af9187aa48e137ccc3f3944fae6d3d',
    },
    arm64: {
      manifest: 'sha256:e8ef27d2a232b06a9a1b907f041212470cb00086bf58e5e1c4f8dd44e42631b2',
      layer: 'sha256:11edc5e3c08f9e257c22826a412b9f53b42339131fa105048f2d153d2dcd318c',
    },
  },
  ubuntuDev: {
    repo: BASE_REPO,
    index: 'sha256:60250206511b105bf2601ef5d1f0fe163f17d59f177d788edac8aced339b434c',
    amd64: {
      manifest: 'sha256:28560942062ba091c8aa42fb171c48f0f4a20f9e99fde7b31d45cf93984c0624',
      layer: 'sha256:577bf87097c73d227f6e52f33774ff4f8b61499574c70a088542baf3425ca7e1',
    },
    arm64: {
      manifest: 'sha256:5ed3ce4d53139f29d301448584292525a448c158be41f3c59c57f8f99122a8a2',
      layer: 'sha256:0b7689dadcfe398759203d6aac62a0148df211baa32efbfa8080fc4ad956a160',
    },
  },
  gh: {
    repo: TOOLCHAIN_REPO,
    index: 'sha256:2bd0fe388655d48fd514431095bc52bfb1d319fedc4fd183feb5949e4fb73587',
    amd64: {
      manifest: 'sha256:0a922f17a02b48d58b2c4595da9cef0aa0909891d9a232dc394e2738c88d580d',
      layer: 'sha256:7ad4db01530282b6c49e692a221cd6b87ba428448894385f7d2713c3a899c609',
    },
    arm64: {
      manifest: 'sha256:ff76276ffff35570a40da8b436e7e031646932d4edf049ee58dcfaf6ca982718',
      layer: 'sha256:3b33564cb6788cc5d02e71484b0dd3d1f3ac012615b1a141e429bb799ef84c8b',
    },
  },
  agy: {
    repo: TOOLCHAIN_REPO,
    index: 'sha256:5c78fb713aea0d256ee8c156a9935ee235bfa57f9b10836676fc938710299af3',
  },
  codex: {
    repo: TOOLCHAIN_REPO,
    index: 'sha256:f34ff2010d08cc8180b1c1e293bff006b2bcef8ad8dc4f673d7cc16c96345788',
  },
};

function hostArch() {
  return process.arch === 'arm64' ? 'arm64' : 'amd64';
}

function hasBin(name) {
  return spawnSync('sh', ['-c', 'command -v ' + name], { stdio: 'ignore' }).status === 0;
}

function ensureNativeRuntimeTools() {
  const missing = [];
  if (!hasBin('mkfs.erofs') || !hasBin('fsck.erofs')) missing.push('erofs-utils');
  if (!hasBin('erofsfuse')) missing.push('erofsfuse');
  if (!hasBin('fusermount3')) missing.push('fuse3');
  if (!hasBin('fuse-overlayfs')) missing.push('fuse-overlayfs');
  if (!hasBin('bwrap')) missing.push('bubblewrap');
  if (!hasBin('skopeo')) missing.push('skopeo');
  if (missing.length > 0) {
    checked('sudo', ['apt-get', 'update', '-qq'], 120_000);
    checked(
      'sudo',
      ['apt-get', 'install', '-y', '-qq', '--no-install-recommends', ...missing],
      300_000,
    );
  }
}

function sha256File(filePath) {
  const hash = crypto.createHash('sha256');
  const fd = fs.openSync(filePath, 'r');
  const buf = Buffer.allocUnsafe(1024 * 1024);
  try {
    let n = 0;
    while ((n = fs.readSync(fd, buf, 0, buf.length, null)) > 0) {
      hash.update(buf.subarray(0, n));
    }
  } finally {
    fs.closeSync(fd);
  }
  return 'sha256:' + hash.digest('hex');
}

function cacheRoot() {
  const root = path.join(os.tmpdir(), 'nession-base-runtime-case-cache');
  fs.mkdirSync(root, { recursive: true });
  return root;
}

function fetchErofsLayer(spec, arch) {
  const root = cacheRoot();
  const key = `${spec.repo.replace(/[^a-zA-Z0-9_-]/g, '_')}-${spec.index.slice(7, 19)}-${arch}`;
  const layoutDir = path.join(root, key);
  const authTmp = path.join(root, 'empty-auth');
  fs.mkdirSync(authTmp, { recursive: true });

  const env = {
    XDG_RUNTIME_DIR: authTmp,
    REGISTRY_AUTH_FILE: path.join(authTmp, 'auth.json'),
  };

  if (!fs.existsSync(path.join(layoutDir, 'index.json'))) {
    const tmpDir = layoutDir + '.tmp-' + process.pid;
    fs.rmSync(tmpDir, { recursive: true, force: true });
    checked(
      'skopeo',
      [
        'copy',
        '--src-no-creds',
        '--override-os',
        'linux',
        '--override-arch',
        arch,
        `docker://${spec.repo}@${spec.index}`,
        `oci:${tmpDir}`,
      ],
      300_000,
      env,
    );
    fs.rmSync(layoutDir, { recursive: true, force: true });
    fs.renameSync(tmpDir, layoutDir);
  }

  const indexJson = JSON.parse(fs.readFileSync(path.join(layoutDir, 'index.json'), 'utf8'));
  const desc = indexJson.manifests && indexJson.manifests[0];
  assert.ok(desc && desc.digest, `missing manifest descriptor in ${layoutDir}`);
  const manifestPath = path.join(layoutDir, 'blobs', 'sha256', desc.digest.replace(/^sha256:/, ''));
  const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  const layer = (manifest.layers || []).find((l) => l.mediaType === 'application/vnd.erofs');
  assert.ok(layer && layer.digest, `missing application/vnd.erofs layer in ${spec.repo}@${spec.index}`);
  const blobPath = path.join(layoutDir, 'blobs', 'sha256', layer.digest.replace(/^sha256:/, ''));
  assert.ok(fs.existsSync(blobPath), `missing EROFS blob ${blobPath}`);

  const actualDigest = sha256File(blobPath);
  assert.equal(actualDigest, layer.digest, `EROFS layer digest mismatch for ${spec.repo} (${arch})`);
  if (spec[arch] && spec[arch].layer) {
    assert.equal(
      actualDigest,
      spec[arch].layer,
      `EROFS layer digest must match pinned ${arch} handoff digest`,
    );
  }
  return {
    arch,
    indexDigest: spec.index,
    manifestDigest: desc.digest,
    layerDigest: actualDigest,
    blobPath,
  };
}

function runIgnoredLinuxRuntimeTest(testName, extraEnv, timeoutMs = 420_000) {
  return checked(
    'cargo',
    [
      'test',
      '--locked',
      '-p',
      'nession-sandbox',
      '--test',
      'linux_runtime',
      testName,
      '--',
      '--ignored',
      '--exact',
      '--nocapture',
    ],
    timeoutMs,
    extraEnv,
  );
}

function buildLinuxRuntimeTestBinary(timeoutMs = 300_000) {
  const output = checked(
    'cargo',
    [
      'test',
      '--locked',
      '-p',
      'nession-sandbox',
      '--test',
      'linux_runtime',
      '--no-run',
      '--message-format=json',
    ],
    timeoutMs,
  );
  let executable = null;
  for (const line of output.split(/\r?\n/)) {
    if (!line.trim().startsWith('{')) continue;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      continue;
    }
    if (
      msg.reason === 'compiler-artifact' &&
      msg.target &&
      msg.target.name === 'linux_runtime' &&
      msg.executable
    ) {
      executable = msg.executable;
    }
  }
  assert.ok(executable && fs.existsSync(executable), 'compiled linux_runtime test binary must exist');
  return executable;
}

// Run a `#4247` transient writable RootFS + `dpkg` test under the approved
// Agent-in-container model (`euid == 0` for the Agent process, matching
// `Dockerfile.agent`), because upstream `fuse-overlayfs` 1.13–1.16 returns
// `-EACCES` on `dpkg`'s `mkdir(..., 0000)` when the FUSE helper itself lacks
// `CAP_DAC_OVERRIDE`. The sandboxed process inside `bwrap` STILL runs with full
// `--unshare-user --uid 0 --gid 0 --cap-drop ALL` + narrow userns fs caps,
// PID/IPC/mount namespaces, `nession-interactive-v1` seccomp, and NoNewPrivs.
function runIgnoredLinuxRuntimeTestAsContainerRoot(testName, extraEnv, timeoutMs = 420_000) {
  const binary = buildLinuxRuntimeTestBinary(timeoutMs);
  const envPairs = [];
  for (const key of ['SANDBOX_CGROUP_ROOT', 'NESSON_SANDBOX_CGROUP_ROOT']) {
    if (process.env[key]) {
      envPairs.push(`${key}=${process.env[key]}`);
    }
  }
  for (const [key, value] of Object.entries(extraEnv || {})) {
    envPairs.push(`${key}=${value}`);
  }
  // Place the Agent-in-container test root and bridge binary directly under the
  // system temp root (owned by 0:0) rather than inside `runner`'s 0700/0750
  // directories, because `bwrap --unshare-user --uid 0 --gid 0` drops host
  // `CAP_DAC_READ_SEARCH` before binding source paths.
  const tmpRoot = fs.mkdtempSync(path.join(path.sep, 'tmp', 'nession-4247-root-'));
  const bridgeSrc = path.resolve(path.dirname(binary), '..', 'nession-sandbox-bridge');
  assert.ok(fs.existsSync(bridgeSrc), `compiled nession-sandbox-bridge must exist at ${bridgeSrc}`);
  const bridgeCopy = path.join(tmpRoot, 'nession-sandbox-bridge');
  fs.copyFileSync(bridgeSrc, bridgeCopy);
  fs.chmodSync(bridgeCopy, 0o755);
  checked('sudo', ['chown', '-R', '0:0', tmpRoot], 30_000);
  envPairs.push(`TMPDIR=${tmpRoot}`);
  envPairs.push(`NESSION_SANDBOX_BRIDGE_BIN=${bridgeCopy}`);
  try {
    return checked(
      'sudo',
      [
        'env',
        ...envPairs,
        binary,
        testName,
        '--ignored',
        '--exact',
        '--nocapture',
      ],
      timeoutMs,
    );
  } finally {
    spawnSync('sudo', ['rm', '-rf', tmpRoot], { stdio: 'ignore' });
  }
}

module.exports = {
  ARTIFACTS,
  hostArch,
  ensureNativeRuntimeTools,
  fetchErofsLayer,
  runIgnoredLinuxRuntimeTest,
  runIgnoredLinuxRuntimeTestAsContainerRoot,
};
