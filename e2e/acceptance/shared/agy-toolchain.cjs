'use strict';
// Shared pinned official Antigravity CLI (agy 1.5.22) Toolchain OCI consumer
// for #4873 staging Acceptance Cases (SC-02 and SC-05).
//
// Pulls the immutable native EROFS OCI Index published by Release / Toolchains
// (run 46880923128) anonymously from GHCR, verifies Index/Manifest/Layer
// SHA256 digests, and extracts the single read-only `/bin/agy` binary with
// `fsck.erofs`. No credentials, user HOME, or host config are used.
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const AGY_VERSION = '1.5.22';
const AGY_INDEX_DIGEST =
  'sha256:5c78fb713aea0d256ee8c156a9935ee235bfa57f9b10836676fc938710299af3';
const AGY_TOOLCHAIN_REF =
  'ghcr.io/bestnathan/nession-toolchain:agy-1.5.22@' + AGY_INDEX_DIGEST;

const TARGETS = {
  'linux/amd64': {
    manifest: 'sha256:48c2cfee9fd3ff869125cba1d16a34a9c1d999a80c184e68456b8522dcae53e5',
    layer: 'sha256:dfe1470a47732bc0a2d3c760be99de4683bd2ad7ccaf4e003b7a33b6c32d6bdf',
  },
  'linux/arm64': {
    manifest: 'sha256:26c46fa3398ba0c0c6f3887e11036f90821bd7b71594a6f6e0d78def05f82df7',
    layer: 'sha256:9b90678800c2b6d65eb8735fbe1d3fa3926a06b5996fdf6725de3bcf5328f270',
  },
};

function sha256File(filePath) {
  const hash = crypto.createHash('sha256');
  hash.update(fs.readFileSync(filePath));
  return 'sha256:' + hash.digest('hex');
}

function curlToFile(url, destPath, headers = []) {
  const args = ['-fLSs', '--retry', '3', '--max-time', '180'];
  for (const h of headers) {
    args.push('-H', h);
  }
  args.push('-o', destPath, url);
  const res = spawnSync('curl', args, { encoding: 'utf8', timeout: 200_000 });
  if (res.status !== 0) {
    throw new Error('curl failed for ' + url + ': ' + String(res.stderr || res.stdout).slice(-500));
  }
}

function ensureFsckErofs() {
  const probe = spawnSync('which', ['fsck.erofs'], { encoding: 'utf8', timeout: 5000 });
  if (probe.status === 0 && String(probe.stdout || '').trim()) {
    return String(probe.stdout).trim();
  }
  const update = spawnSync('sudo', ['-n', 'apt-get', 'update', '-qq'], {
    encoding: 'utf8',
    timeout: 120_000,
  });
  if (update.status !== 0) {
    throw new Error('fsck.erofs missing and sudo apt-get update failed: ' + String(update.stderr || '').slice(-400));
  }
  const install = spawnSync(
    'sudo',
    ['-n', 'apt-get', 'install', '-y', '-qq', '--no-install-recommends', 'erofs-utils'],
    { encoding: 'utf8', timeout: 120_000 },
  );
  if (install.status !== 0) {
    throw new Error('failed to install erofs-utils: ' + String(install.stderr || '').slice(-400));
  }
  const after = spawnSync('which', ['fsck.erofs'], { encoding: 'utf8', timeout: 5000 });
  if (after.status !== 0 || !String(after.stdout || '').trim()) {
    throw new Error('fsck.erofs still not found after installing erofs-utils');
  }
  return String(after.stdout).trim();
}

function resolveLinuxToolchainAgy() {
  const archMap = { x64: 'amd64', arm64: 'arm64' };
  const arch = archMap[process.arch];
  const targetKey = 'linux/' + arch;
  const pinned = TARGETS[targetKey];
  if (!pinned) {
    throw new Error('unsupported Linux arch for AGY toolchain: ' + process.arch);
  }

  const cacheDir = path.join(os.tmpdir(), 'nession-agy-tc-' + AGY_VERSION + '-' + arch);
  const binPath = path.join(cacheDir, 'rootfs', 'bin', 'agy');
  if (fs.existsSync(binPath)) {
    return {
      bin: binPath,
      binDir: path.dirname(binPath),
      version: AGY_VERSION,
      source: AGY_TOOLCHAIN_REF,
      target: targetKey,
    };
  }

  const fsckErofs = ensureFsckErofs();
  const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'agy-oci-pull-'));
  try {
    // 1. Anonymous GHCR pull token for public nession-toolchain repo.
    const tokenFile = path.join(workDir, 'token.json');
    curlToFile(
      'https://ghcr.io/token?service=ghcr.io&scope=repository:bestnathan/nession-toolchain:pull',
      tokenFile,
    );
    const token = JSON.parse(fs.readFileSync(tokenFile, 'utf8')).token;
    if (!token) throw new Error('empty GHCR pull token');
    const authHeader = 'Authorization: Bearer ' + token;

    // 2. Fetch and verify OCI Index by immutable digest.
    const indexFile = path.join(workDir, 'index.json');
    curlToFile(
      'https://ghcr.io/v2/bestnathan/nession-toolchain/manifests/' + AGY_INDEX_DIGEST,
      indexFile,
      [authHeader, 'Accept: application/vnd.oci.image.index.v1+json'],
    );
    const gotIndexDigest = sha256File(indexFile);
    if (gotIndexDigest !== AGY_INDEX_DIGEST) {
      throw new Error('OCI Index digest mismatch: ' + gotIndexDigest);
    }

    // 3. Fetch and verify platform Manifest by pinned digest.
    const manifestFile = path.join(workDir, 'manifest.json');
    curlToFile(
      'https://ghcr.io/v2/bestnathan/nession-toolchain/manifests/' + pinned.manifest,
      manifestFile,
      [authHeader, 'Accept: application/vnd.oci.image.manifest.v1+json'],
    );
    const gotManifestDigest = sha256File(manifestFile);
    if (gotManifestDigest !== pinned.manifest) {
      throw new Error('Platform manifest digest mismatch: ' + gotManifestDigest);
    }

    // 4. Fetch and verify EROFS layer blob by pinned digest.
    const layerFile = path.join(workDir, 'layer.erofs');
    curlToFile(
      'https://ghcr.io/v2/bestnathan/nession-toolchain/blobs/' + pinned.layer,
      layerFile,
      [authHeader],
    );
    const gotLayerDigest = sha256File(layerFile);
    if (gotLayerDigest !== pinned.layer) {
      throw new Error('EROFS layer digest mismatch: ' + gotLayerDigest);
    }

    // 5. Extract read-only EROFS image to cacheDir/rootfs.
    const rootfsDir = path.join(cacheDir, 'rootfs');
    fs.rmSync(cacheDir, { recursive: true, force: true });
    fs.mkdirSync(rootfsDir, { recursive: true });
    const extract = spawnSync(fsckErofs, ['--extract=' + rootfsDir, layerFile], {
      encoding: 'utf8',
      timeout: 120_000,
    });
    if (extract.status !== 0) {
      throw new Error('fsck.erofs extraction failed: ' + String(extract.stderr || extract.stdout).slice(-500));
    }
    if (!fs.existsSync(binPath)) {
      throw new Error('extracted EROFS image missing /bin/agy');
    }
    fs.chmodSync(binPath, 0o755);
    return {
      bin: binPath,
      binDir: path.dirname(binPath),
      version: AGY_VERSION,
      source: AGY_TOOLCHAIN_REF,
      target: targetKey,
    };
  } finally {
    fs.rmSync(workDir, { recursive: true, force: true });
  }
}

function resolvePinnedAgy() {
  if (process.platform === 'linux') {
    return resolveLinuxToolchainAgy();
  }
  const probe = spawnSync('which', ['agy'], { encoding: 'utf8', timeout: 5000 });
  if (probe.status !== 0) return null;
  const bin = String(probe.stdout || '').trim();
  if (!bin) return null;
  const ver = spawnSync(bin, ['--version'], {
    encoding: 'utf8',
    timeout: 5000,
    env: { ...process.env, HOME: fs.mkdtempSync(path.join(os.tmpdir(), 'agy-ver-')) },
  });
  if (ver.status !== 0) return null;
  return {
    bin,
    binDir: path.dirname(bin),
    version: String(ver.stdout || ver.stderr || '').trim(),
    source: 'local:' + bin,
    target: process.platform + '/' + process.arch,
  };
}

module.exports = {
  AGY_VERSION,
  AGY_INDEX_DIGEST,
  AGY_TOOLCHAIN_REF,
  resolvePinnedAgy,
};
