'use strict';
// #4825 SC-02 (1/4): fetch the actual released v1.1.0 Agent artifact, prove its
// exact SHA-256, extract the `nession-agent` binary and publish its location for
// the later verifiers of this Case.
//
// The pinned checksums below are the release's own checksums.txt entries for
// `v1.1.0` (`https://github.com/BestNathan/nession/releases/tag/v1.1.0`). The
// download is a public, read-only release asset; the Case runs it in a fresh
// temporary directory and never touches a production credential or Session.
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const { run, targetSha, checked } = require('../../../shared/mcp-cases.cjs');

const RELEASE = 'v1.1.0';
const BASE = 'https://github.com/BestNathan/nession/releases/download/' + RELEASE + '/';
const ASSETS = {
  'darwin-x64': {
    name: 'nession-1.1.0-darwin-amd64.tar.gz',
    sha256: '814177bcb7b1754104e5c5a4c2cbef145b6dae4a238066e21756c9da6da17886',
  },
  'darwin-arm64': {
    name: 'nession-1.1.0-darwin-arm64.tar.gz',
    sha256: '6f3fe78a6a1849088d3ef03f71abe21edc02ff5e7787fa7770ecfd5d1c2723da',
  },
  'linux-x64': {
    name: 'nession-1.1.0-linux-amd64.tar.gz',
    sha256: 'd7c3b03ba5b85a19aeed61e1250f2aee42870a0a8513de0fb2aa6a18b82dc666',
  },
  'linux-arm64': {
    name: 'nession-1.1.0-linux-arm64.tar.gz',
    sha256: 'e0976a9b27a11ce57bafd442c8d8201ea3d037fa579024bb21fa6a68b8992cd6',
  },
};

/** The state file the later verifiers of this Case read (one per target SHA). */
function statePath(sha) {
  return path.join(os.tmpdir(), 'nession-4825-sc02-' + sha, 'state.json');
}

run(({ evidence }) => {
  const sha = targetSha();
  const asset = ASSETS[process.platform + '-' + process.arch];
  if (!asset) {
    throw new Error(
      'no pinned v1.1.0 Agent asset for ' + process.platform + '-' + process.arch,
    );
  }
  const root = path.join(os.tmpdir(), 'nession-4825-sc02-' + sha);
  const download = path.join(root, asset.name);
  const extract = path.join(root, 'release');
  fs.mkdirSync(extract, { recursive: true });

  checked(
    'curl',
    [
      '--fail',
      '--location',
      '--silent',
      '--show-error',
      '--retry',
      '3',
      '--output',
      download,
      BASE + asset.name,
    ],
    240_000,
  );
  const observed = crypto.createHash('sha256').update(fs.readFileSync(download)).digest('hex');
  if (observed !== asset.sha256) {
    throw new Error(
      'the downloaded ' + asset.name + ' has SHA-256 ' + observed +
        ', not the pinned release checksum ' + asset.sha256 +
        '; refusing to run it',
    );
  }
  checked('tar', ['-xzf', download, '-C', extract, './nession-agent'], 120_000);
  const v110Agent = path.join(extract, 'nession-agent');
  if (!fs.existsSync(v110Agent)) {
    throw new Error('the verified v1.1.0 archive did not contain ./nession-agent');
  }
  fs.chmodSync(v110Agent, 0o755);

  fs.mkdirSync(path.dirname(statePath(sha)), { recursive: true });
  fs.writeFileSync(
    statePath(sha),
    JSON.stringify({ sha, release: RELEASE, asset: asset.name, sha256: asset.sha256, v110Agent }, null, 2) + '\n',
  );

  evidence.push({
    type: 'runtime',
    value:
      sha + ': downloaded the public release asset ' + asset.name + ' for ' + process.platform + '-' +
      process.arch + ' and proved its SHA-256 equals the pinned v1.1.0 checksum ' + asset.sha256 +
      ' before extracting ./nession-agent into an isolated temporary directory',
  });
  return 'The actual released v1.1.0 Agent binary was fetched and checksum-verified at the exact acceptance SHA.';
});
