'use strict';

const { execFileSync, spawnSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  run, targetSha, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

const repoRoot = path.resolve(__dirname, '../../../..');

function resolveAgyBinary(userHome) {
  const candidates = [
    process.env.NESSION_TEST_AGY_BIN,
    userHome ? path.join(userHome, '.local', 'bin', 'agy') : null,
    path.join(os.homedir(), '.local', 'bin', 'agy'),
    '/usr/local/bin/agy',
    '/opt/homebrew/bin/agy',
  ].filter(Boolean);
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return fs.realpathSync(candidate);
    }
  }
  const found = execFileSync('which', ['agy'], { encoding: 'utf8', timeout: 5000 }).trim();
  if (!found || !fs.existsSync(found)) {
    throw new Error('real agy binary not found on self-hosted macOS runner');
  }
  return fs.realpathSync(found);
}

run(({ evidence }) => {
  const sha = targetSha();
  const userHome = os.userInfo().homedir;
  const agyBin = resolveAgyBinary(userHome);
  const digest = crypto.createHash('sha256').update(fs.readFileSync(agyBin)).digest('hex');
  const version = execFileSync(agyBin, ['--version'], {
    encoding: 'utf8',
    timeout: 10000,
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();

  const proof = 'native_agy_managed_acp_prompt_cancel_and_history_readback';
  // Restore the OS user's real HOME so the real `agy` CLI can reuse the
  // owner-authorized local macOS authentication context in-place without
  // copying/reading raw tokens, while `isolatedTmuxEnv` keeps NESSION_HOME +
  // NESSION_TMUX_SOCKET isolated and `agy_sc06_native` pins both
  // ANTIGRAVITY_GEMINI_DIR and ANTIGRAVITY_APP_DATA_DIR to a disposable root.
  const env = {
    ...isolatedTmuxEnv('nession-5416-sc06'),
    HOME: userHome,
    NESSION_TEST_AGY_BIN: agyBin,
    ANTIGRAVITY_APP_DATA_DIR: '',
    ANTIGRAVITY_GEMINI_DIR: '',
    AGY_CLI_FORCE_FILE_TOKEN_STORAGE: '',
  };
  const cargoArgs = ['test', '-p', 'nession-agent', '--test', 'agy_sc06_native', proof, '--', '--exact', '--ignored', '--show-output'];
  const result = spawnSync('cargo', cargoArgs, {
    cwd: repoRoot,
    encoding: 'utf8',
    timeout: 300000,
    maxBuffer: 16 * 1024 * 1024,
    env: { ...process.env, GH_TOKEN: '', GITHUB_TOKEN: '', RUSTC_WRAPPER: '', ...env },
  });
  if (result.error) throw result.error;
  const stdout = String(result.stdout || '');
  const stderr = String(result.stderr || '');
  if (result.status !== 0) {
    throw new Error(
      `cargo ${cargoArgs.join(' ')} failed (exit ${result.status}):\n` +
      `--- stdout ---\n${stdout.slice(-2400)}\n` +
      `--- stderr ---\n${stderr.slice(-1600)}`,
    );
  }
  const output = stdout + '\n' + stderr;
  assertRan(output, [proof]);

  evidence.push({
    type: 'runtime',
    value: [
      sha,
      os.platform(),
      os.release(),
      process.arch,
      'agy ' + version,
      'binary SHA256 ' + digest,
      'fixture=isolated-antigravity-gemini-dir',
      proof,
      ...output.split('\n').filter((line) => line.startsWith('native-acp ')),
    ].join(', '),
  });
  return 'Real installed AGY managed ACP prompt, actual output/turn state readback, native cancel, inactive readback after exit, and two isolated conversations verified without PTY/capture or raw token exposure.';
});
