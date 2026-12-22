'use strict';

const { spawnSync } = require('node:child_process');
const os = require('node:os');
const path = require('node:path');
const { run, targetSha, assertRan, isolatedTmuxEnv } = require('../../../shared/mcp-cases.cjs');

const repoRoot = path.resolve(__dirname, '../../../..');

run(({ evidence }) => {
  const sha = targetSha();
  const proof = 'terminal_convergence::sc04_two_peer_control_lease_handoff_and_fixed_column_geometry';
  const env = isolatedTmuxEnv('nession-4695-sc04');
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
    throw new Error(`SC-04 proof failed (exit ${result.status}):\n${output.slice(-3000)}`);
  }
  assertRan(output, [proof]);
  evidence.push({
    type: 'runtime',
    value: [sha, os.platform(), os.release(), process.arch, proof, 'two-peer-pty-control-lease-fixed-cols=pass'].join(', '),
  });
  return 'Real CLI + independent peer verified explicit foreground ControlLease acquire, stale generation refusal, observer->controller ~c handoff, fixed-column geometry pause without Agent width mutation, and termios restoration.';
});
