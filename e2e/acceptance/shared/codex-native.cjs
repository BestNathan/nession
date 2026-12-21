'use strict';

const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  targetSha, checked, assertRan,
} = require('./mcp-cases.cjs');

// Official artifact digests are fixture inputs only.
const artifacts = {
  '0.173.0': {
    'x86_64-unknown-linux-musl': '9f2e6e3cc1979d74c262aab702db9c1140d3c7480594e7bc02955544ccd24619',
    'aarch64-unknown-linux-musl': 'a85c2cbc13783d191e1828c2474e86099a6d9350dddff42aa5fd88b6d07c39cc',
  },
  '0.177.4': {
    'aarch64-apple-darwin': '3e43ec65bf306ff632639c68dda3be8569abae488898e5ac32fd33ddaf0338f1',
    'x86_64-apple-darwin': '9e1e400b020b294c79b3b4ea9a29a7c55a87c7ad6a8d242cbda2ecb9a51a139d',
  },
  '0.174.0': {
    'x86_64-unknown-linux-musl': 'f724403204e9c42ce4d4f7d4a3de15b1d7aadb267cd0dd86e1f8d6e6da54aca1',
    'aarch64-unknown-linux-musl': '0e9d1672dababe7ff0acdb78126d44faefaba7481805e7f1adad6f96e371275f',
  },
};

const roundtrip = 'codex_session_host::tests::native_codex_tui_rpc_roundtrip_refuses_busy_and_resumes';
const manual = 'codex_session_host::tests::native_codex_manual_discovery_survives_service_recreation';
const pending = 'codex_session_host::tests::native_codex_pending_enter_reconciles_writer_claim';

function verifyNativeCase(evidence, proof, version) {
  const sha = targetSha();
  const arch = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
  const suffix = { linux: 'unknown-linux-musl', darwin: 'apple-darwin' }[process.platform];
  const target = arch + '-' + suffix;
  const digest = artifacts[version][target];
  if (!digest) throw new Error('approved native Codex binary unavailable');
  const sha256 = (file) => process.platform === 'darwin'
    ? checked('shasum', ['-a', '256', file], 20000).split(/\s+/)[0]
    : checked('sha256sum', [file], 20000).split(/\s+/)[0];
  const directory = fs.mkdtempSync(path.join('/tmp', 'ns-codex-case-'));
  const name = 'codex-' + target;
  const archive = path.join(directory, name + '.tar.gz');
  const source = 'https://github.com/openai/codex/releases/download/rust-v' + version + '/' + name + '.tar.gz';
  const cleanEnv = {
    HOME: directory,
    CODEX_HOME: path.join(directory, 'codex-home'),
    NESSION_HOME: directory,
    NESSION_TMUX_SOCKET: path.join(directory, 't.sock'),
    NESSION_TEST_CODEX_BIN: path.join(directory, name),
    PATH: process.env.PATH,
    LANG: 'C.UTF-8',
    TERM: 'xterm-256color',
  };

  try {
    checked('curl', ['--fail', '--silent', '--show-error', '--location',
      '--max-time', '180', '--output', archive, source], 190000);
    const actual = sha256(archive);
    if (actual !== digest) throw new Error('Codex release archive digest mismatch');
    checked('tar', ['-xzf', archive, '-C', directory, name], 30000);
    const binaryDigest = sha256(cleanEnv.NESSION_TEST_CODEX_BIN);
    fs.mkdirSync(cleanEnv.CODEX_HOME);
    const cli = execFileSync(cleanEnv.NESSION_TEST_CODEX_BIN, ['--version'], {
      env: cleanEnv,
      encoding: 'utf8',
      timeout: 10000,
      stdio: ['ignore', 'pipe', 'pipe'],
    }).trim();
    if (cli !== 'codex-cli ' + version) throw new Error('Unexpected Codex binary version on stdout');
    const built = checked('cargo', ['test', '-p', 'nession-agent', '--lib', '--no-run',
      '--message-format=json'], 900000);
    const executable = built.split('\n').filter(line => line.startsWith('{'))
      .map(line => JSON.parse(line))
      .find(entry => entry.reason === 'compiler-artifact' && entry.profile.test &&
        entry.target.name === 'nession_agent' && entry.executable)?.executable;
    if (!executable) throw new Error('No native Agent test binary was built');
    const output = checked('env', ['-i', ...Object.entries(cleanEnv).map(([key, value]) => key + '=' + value),
      executable, proof, '--exact', '--ignored', '--show-output'], 240000);
    assertRan(output, [proof]);
    evidence.push({
      type: 'runtime',
      value: [sha, os.platform(), os.release(), arch, cli, 'binary SHA256 ' + binaryDigest,
        'archive SHA256 ' + digest, proof,
        ...output.split('\n').filter(line => line.startsWith('native-process ')),
      ].join(', '),
    });
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

function verifyNativeRoundtrip(evidence) {
  verifyNativeCase(evidence, roundtrip, '0.173.0');
}

function verifyManualDiscovery(evidence) {
  verifyNativeCase(evidence, manual, '0.174.0');
}

function verifyNativePending(evidence) {
  verifyNativeCase(evidence, pending, '0.177.4');
}

module.exports = { verifyNativeRoundtrip, verifyManualDiscovery, verifyNativePending };
