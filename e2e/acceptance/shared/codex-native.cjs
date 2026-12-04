'use strict';

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  targetSha, checked, assertRan, isolatedTmuxEnv,
} = require('./mcp-cases.cjs');

const version = '0.173.0';
const digests = {
  'x86_64-unknown-linux-musl': '9f2e6e3cc1979d74c262aab702db9c1140d3c7480594e7bc02955544ccd24619',
  'aarch64-unknown-linux-musl': 'a85c2cbc13783d191e1828c2474e86099a6d9350dddff42aa5fd88b6d07c39cc',
};

function verifyNativeRoundtrip(evidence, prefix) {
  const sha = targetSha();
  const env = isolatedTmuxEnv(prefix);
  const arch = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
  const target = arch + '-unknown-linux-musl';
  const digest = digests[target];
  if (process.platform !== 'linux' || !digest) throw new Error('approved Linux binary unavailable');
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-codex-asset-'));
  const name = 'codex-' + target;
  const archive = path.join(directory, name + '.tar.gz');
  const source = 'https://github.com/openai/codex/releases/download/rust-v' + version + '/' + name + '.tar.gz';

  try {
    checked('curl', ['--fail', '--silent', '--show-error', '--location',
      '--max-time', '180', '--output', archive, source], 190000);
    const actual = checked('sha256sum', [archive], 20000).split(/\s+/)[0];
    if (actual !== digest) throw new Error('Codex release archive digest mismatch');
    checked('tar', ['-xzf', archive, '-C', directory, name], 30000);
    env.NESSION_TEST_CODEX_BIN = path.join(directory, name);
    const cli = checked(env.NESSION_TEST_CODEX_BIN, ['--version'], 10000, env);
    if (!cli.includes('codex-cli ' + version)) throw new Error('Unexpected Codex binary version');

    const proof = 'codex_session_host::tests::native_codex_tui_rpc_roundtrip_refuses_busy_and_resumes';
    const output = checked('cargo', ['test', '-p', 'nession-agent', '--lib', proof,
      '--', '--ignored', '--nocapture'], 900000, env);
    assertRan(output, [proof]);
    evidence.push({
      type: 'runtime',
      value: 'exact SHA ' + sha + ', Codex ' + version + ', archive SHA256 ' + digest +
        ': real native Remote TUI and RPC used one private App Server and one Thread. The common Agent endpoint proved discovery, both prompt directions, observed busy refusal, stale Session and Thread refusal, explicit turn cancellation, and bounded inactive history readback. Exit retained the Session and exact resume restored the same runtime and Thread. Model responses came from a credential-free loopback fixture. Native Sandbox and atomic TUI/RPC arbitration are outside this proof.',
    });
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

module.exports = { verifyNativeRoundtrip };
