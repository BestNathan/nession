'use strict';

const { spawnSync } = require('node:child_process');
const os = require('node:os');
const path = require('node:path');
const { run, targetSha, assertRan, isolatedTmuxEnv } = require('../../../shared/mcp-cases.cjs');

const repoRoot = path.resolve(__dirname, '../../../..');

run(({ evidence }) => {
  const sha = targetSha();
  const proof = 'terminal_convergence::sc07_bounded_reconnect_pinned_context_auto_fallback_and_session_survival';
  const env = isolatedTmuxEnv('nession-4695-sc07');
  const cargoArgs = ['test', '-p', 'nession-cli', '--test', 'integration', proof, '--', '--exact', '--nocapture'];
  const result = spawnSync('cargo', cargoArgs, {
    cwd: repoRoot,
    encoding: 'utf8',
    timeout: 300000,
    maxBuffer: 16 * 1024 * 1024,
    env: { ...process.env, GH_TOKEN: '', GITHUB_TOKEN: '', RUSTC_WRAPPER: '', ...env },
  });
  if (result.error) throw result.error;
  const output = `${result.stdout || ''}\n${result.stderr || ''}`;
  if (result.status !== 0) {
    throw new Error(`SC-07 proof failed (exit ${result.status}):\n${output.slice(-3000)}`);
  }
  assertRan(output, [proof]);
  evidence.push({
    type: 'runtime',
    value: [sha, os.platform(), os.release(), process.arch, proof, 'bounded-reconnect-session-survival-termios=pass'].join(', '),
  });
  return 'Real CLI detected transport drop, reconnected within finite retry policy to the same authenticated Server/Session identity, detached cleanly on ~., restored exact termios, and preserved tmux Session incarnation.';
});
