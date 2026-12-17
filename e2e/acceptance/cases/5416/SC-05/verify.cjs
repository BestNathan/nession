'use strict';

const { execFileSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  run, targetSha, checked, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

function resolveAgyBinary() {
  const candidates = [
    process.env.NESSION_TEST_AGY_BIN,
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
  const agyBin = resolveAgyBinary();
  const digest = crypto.createHash('sha256').update(fs.readFileSync(agyBin)).digest('hex');
  const version = execFileSync(agyBin, ['--version'], {
    encoding: 'utf8',
    timeout: 10000,
    stdio: ['ignore', 'pipe', 'pipe'],
  }).trim();

  const proof = 'agy_session_host::tests::native_agy_manual_discovery_enter_resume_refusal_and_exit';
  const env = {
    ...isolatedTmuxEnv('nession-5416-sc05'),
    NESSION_TEST_AGY_BIN: agyBin,
  };
  const output = checked(
    'cargo',
    ['test', '-p', 'nession-agent', '--lib', proof, '--', '--exact', '--ignored', '--show-output'],
    300000,
    env,
  );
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
      proof,
      ...output.split('\n').filter((line) => line.startsWith('native-process ')),
    ].join(', '),
  });
  return 'Real installed AGY manual discovery, service recreation, replacement fencing, Enter(new), exact Resume refusal, and safe Exit verified in isolated disposable HOME.';
});
