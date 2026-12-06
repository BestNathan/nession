'use strict';
// #4930 SC-06: External OCI registry integration lane for the pinned official
// AGY EROFS OCI Index (ghcr.io/bestnathan/nession-toolchain:agy-1.5.22@sha256:...).
// Verifies real anonymous GHCR pull + SHA256 digest verification + single
// physical EROFS FUSE mount shared across two independent Session virtual dirs
// + real `agy --version` execution + clean release with verified cache intact.
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { run, targetSha, checked } = require('../../../shared/mcp-cases.cjs');
const { pending } = require('../../../shared/sandbox-cases.cjs');
const {
  AGY_VERSION,
  AGY_INDEX_DIGEST,
  AGY_TOOLCHAIN_REF,
} = require('../../../shared/agy-toolchain.cjs');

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

function hasCmd(cmd) {
  return spawnSync('which', [cmd], { encoding: 'utf8' }).status === 0;
}

function sha256File(filePath) {
  const hash = crypto.createHash('sha256');
  const fd = fs.openSync(filePath, 'r');
  const buf = Buffer.allocUnsafe(1024 * 1024);
  try {
    let bytesRead = 0;
    while ((bytesRead = fs.readSync(fd, buf, 0, buf.length, null)) > 0) {
      hash.update(buf.subarray(0, bytesRead));
    }
  } finally {
    fs.closeSync(fd);
  }
  return 'sha256:' + hash.digest('hex');
}

function curlToFile(url, destPath, headers = []) {
  const args = ['-fLSs', '--retry', '3', '--max-time', '240'];
  for (const h of headers) args.push('-H', h);
  args.push('-o', destPath, url);
  checked('curl', args, 260_000);
}

if (process.platform === 'linux' && !hasCmd('erofsfuse')) {
  try {
    checked('sudo', ['apt-get', 'update', '-qq'], 120_000);
    checked('sudo', ['apt-get', 'install', '-y', '-qq', 'erofs-utils', 'erofsfuse', 'fuse3'], 300_000);
  } catch (error) {
    console.error('could not install erofsfuse: ' + error.message);
  }
}

const archMap = { x64: 'amd64', arm64: 'arm64' };
const targetKey = process.platform === 'linux' && archMap[process.arch]
  ? 'linux/' + archMap[process.arch]
  : null;
const pinned = targetKey ? TARGETS[targetKey] : null;

if (process.platform !== 'linux' || !fs.existsSync('/dev/fuse') || !hasCmd('erofsfuse') || !pinned) {
  pending(
    'SC-06 requires a Linux FUSE runner with /dev/fuse, erofsfuse, and a supported AGY target architecture',
    [
      {
        type: 'blocked',
        value: `platform=${process.platform} arch=${process.arch} dev_fuse=${fs.existsSync('/dev/fuse')} erofsfuse=${hasCmd('erofsfuse')}`,
      },
    ],
  );
} else {
  run(({ evidence }) => {
    const sha = targetSha();
    const fusermount = hasCmd('fusermount3') ? 'fusermount3' : 'fusermount';
    const layerHex = pinned.layer.replace(/^sha256:/, '');
    const work = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-4930-sc06-'));
    const cacheDir = path.join(work, 'erofs', 'agents', 'agent-sc06', 'sha256');
    const physDir = path.join(work, 'agent', 'mounts', 'physical', layerHex);
    const sessA = path.join(work, 'agent', 'sessions', 'inst-a', 'mounts');
    const sessB = path.join(work, 'agent', 'sessions', 'inst-b', 'mounts');
    const fakeHome = path.join(work, 'home');
    for (const d of [cacheDir, physDir, sessA, sessB, fakeHome]) {
      fs.mkdirSync(d, { recursive: true });
    }
    const cachedBlob = path.join(cacheDir, layerHex);
    let mounted = false;

    try {
      // 1. Anonymous GHCR token + verified OCI Index / Manifest / EROFS layer pull.
      const tokenFile = path.join(work, 'token.json');
      curlToFile(
        'https://ghcr.io/token?service=ghcr.io&scope=repository:bestnathan/nession-toolchain:pull',
        tokenFile,
      );
      const token = JSON.parse(fs.readFileSync(tokenFile, 'utf8')).token;
      if (!token) throw new Error('empty GHCR pull token');
      const authHeader = 'Authorization: Bearer ' + token;

      const indexFile = path.join(work, 'index.json');
      curlToFile(
        'https://ghcr.io/v2/bestnathan/nession-toolchain/manifests/' + AGY_INDEX_DIGEST,
        indexFile,
        [authHeader, 'Accept: application/vnd.oci.image.index.v1+json'],
      );
      if (sha256File(indexFile) !== AGY_INDEX_DIGEST) {
        throw new Error('OCI Index digest mismatch');
      }

      const manifestFile = path.join(work, 'manifest.json');
      curlToFile(
        'https://ghcr.io/v2/bestnathan/nession-toolchain/manifests/' + pinned.manifest,
        manifestFile,
        [authHeader, 'Accept: application/vnd.oci.image.manifest.v1+json'],
      );
      if (sha256File(manifestFile) !== pinned.manifest) {
        throw new Error('Platform manifest digest mismatch');
      }

      curlToFile(
        'https://ghcr.io/v2/bestnathan/nession-toolchain/blobs/' + pinned.layer,
        cachedBlob,
        [authHeader],
      );
      if (sha256File(cachedBlob) !== pinned.layer) {
        throw new Error('EROFS layer digest mismatch');
      }

      // 2. Mount once in Agent physical pool; bind two independent Session virtual aliases.
      checked('erofsfuse', [cachedBlob, physDir], 20_000);
      mounted = true;
      const aliasA = path.join(sessA, 'agy');
      const aliasB = path.join(sessB, 'agy');
      fs.symlinkSync(physDir, aliasA);
      fs.symlinkSync(physDir, aliasB);

      const mountinfo = fs.readFileSync('/proc/self/mountinfo', 'utf8');
      const physMatches = mountinfo.split('\n').filter((l) => l.includes(physDir));
      if (physMatches.length !== 1) {
        throw new Error(`Expected 1 physical mount for AGY layer, found ${physMatches.length}`);
      }

      // 3. Execute `agy --version` via both per-instance virtual paths without login.
      const execEnv = { ...process.env, HOME: fakeHome };
      const verA = checked(path.join(aliasA, 'bin', 'agy'), ['--version'], 15_000, execEnv).trim();
      const verB = checked(path.join(aliasB, 'bin', 'agy'), ['--version'], 15_000, execEnv).trim();
      if (!verA || !verB) {
        throw new Error(`Expected non-empty agy --version output, got A="${verA}" B="${verB}"`);
      }

      // 4. Release Session A while Session B stays valid; then final release + cache reuse proof.
      fs.unlinkSync(aliasA);
      const verBAfterA = checked(path.join(aliasB, 'bin', 'agy'), ['--version'], 15_000, execEnv).trim();
      if (verBAfterA !== verB) {
        throw new Error('Session B AGY execution degraded after Session A release');
      }
      fs.unlinkSync(aliasB);
      checked(fusermount, ['-u', physDir], 15_000);
      mounted = false;

      const mountinfoAfter = fs.readFileSync('/proc/self/mountinfo', 'utf8');
      if (mountinfoAfter.includes(physDir)) {
        throw new Error('Physical AGY mount still present after final release');
      }
      if (!fs.existsSync(cachedBlob) || sha256File(cachedBlob) !== pinned.layer) {
        throw new Error('Cached AGY EROFS blob missing or corrupted after release');
      }

      const summary = `SC-06 verified pinned ${AGY_TOOLCHAIN_REF} (${targetKey}, version=${AGY_VERSION}, output="${verA.split('\n')[0]}") with 1 physical FUSE mount shared by 2 Sessions, clean release, and intact verified cache at ${sha.slice(0, 12)}`;
      evidence.push({ type: 'runtime', value: summary });
      return summary;
    } finally {
      if (mounted) {
        try { checked(fusermount, ['-u', physDir], 10_000); } catch (_) { /* ignore */ }
      }
      fs.rmSync(work, { recursive: true, force: true });
    }
  });
}
