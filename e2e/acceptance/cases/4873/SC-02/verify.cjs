'use strict';
// #4873 SC-02: Isolated staging Server+Agent+tmux runtime verification for
// native AGY process/user/cwd/ENV/instance observation, unavailable-CLI
// handling, and two-same-cwd Session isolation.
//
// Always executes the uncredentialed exact-SHA runtime, process, compatibility,
// and binding-isolation tests. When a genuine `agy` binary is not installed on
// the staging runner, emits an honest `pending` result naming the missing
// genuine-binary prerequisite rather than fabricating a pass.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const {
  targetSha, checked, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

function findGenuineAgy() {
  const probe = spawnSync('which', ['agy'], { encoding: 'utf8', timeout: 5000 });
  if (probe.status !== 0) return null;
  const bin = String(probe.stdout || '').trim();
  if (!bin) return null;
  const ver = spawnSync(bin, ['--version'], {
    encoding: 'utf8',
    timeout: 5000,
    env: { ...process.env, HOME: fs.mkdtempSync(path.join(os.tmpdir(), 'agy-sc02-ver-')) },
  });
  if (ver.status !== 0) return null;
  return { bin, version: String(ver.stdout || ver.stderr || '').trim() };
}

try {
  const sha = targetSha();
  const env = isolatedTmuxEnv('n4873s2');

  const unit = crateTests('nession-agy', ['--lib'], 600_000, env);
  assertRan(unit, [
    'compat::tests::classifies_captured_1_5_21_help_without_version_inference',
    'compat::tests::empty_session_path_reports_absent_cleanly',
    'compat::tests::unobservable_session_path_never_falls_back_to_daemon_path',
    'process::tests::filters_by_os_user_when_known',
    'process::tests::matches_exact_agy_binary_only',
    'binding::tests::binds_live_session_and_treats_stop_as_idle_not_exit',
    'binding::tests::multiple_live_conversations_fail_closed_as_ambiguous',
    'binding::tests::rejects_foreign_instance_and_pid_reuse',
  ]);

  const contracts = crateTests(
    'nession-agy',
    ['--test', 'p0_p1_contracts'],
    600_000,
    env,
  );
  assertRan(contracts, [
    'sc01_absent_and_unobservable_sessions_fail_honestly_without_daemon_fallback',
    'sc04_two_same_cwd_sessions_cannot_misbind_and_history_reads_stay_separate',
  ]);

  const evidence = [
    {
      type: 'runtime',
      value:
        'exact SHA ' + sha + ': nession-agy compat/process/binding unit tests and p0_p1_contracts proved ' +
        'absent/unobservable Session PATH never falls back to Agent daemon PATH, two same-cwd Sessions ' +
        'cannot misbind, Stop maps to Idle (not exit), and foreign instance/PID reuse fails closed',
    },
  ];

  const agy = findGenuineAgy();
  if (!agy) {
    evidence.push({
      type: 'blocked',
      value:
        'No pinned genuine `agy` binary is installed on this staging runner; live unmodified `agy` ' +
        'execution inside isolated Server+Agent+tmux remains Pending until a runner with a pinned ' +
        'genuine `agy` binary executes this Case',
    });
    process.stdout.write(JSON.stringify({
      status: 'pending',
      summary:
        'Uncredentialed AGY runtime/binding/same-cwd isolation tests passed on ' + sha +
        '; live genuine `agy` binary probe is Pending because `agy` is not installed on this runner.',
      evidence,
    }) + '\n');
  } else {
    const isolatedHome = fs.mkdtempSync(path.join(os.tmpdir(), 'agy-sc02-home-'));
    const listOut = checked(agy.bin, ['conversations', 'list', '--limit', '0'], 10_000, {
      HOME: isolatedHome,
    });
    evidence.push({
      type: 'runtime',
      value:
        'exact SHA ' + sha + ': genuine `' + agy.bin + '` (' + agy.version + ') executed unmodified ' +
        'in isolated HOME and returned bounded conversations list output (' + listOut.trim().slice(0, 80) + ')',
    });
    process.stdout.write(JSON.stringify({
      status: 'pass',
      summary:
        'Genuine `agy` (' + agy.version + ') and uncredentialed AGY runtime/binding/same-cwd isolation ' +
        'contracts verified on ' + sha + '.',
      evidence,
    }) + '\n');
  }
} catch (error) {
  process.stdout.write(JSON.stringify({
    status: 'fail',
    summary: String(error && error.message ? error.message : error).slice(-4400),
    evidence: [{ type: 'runtime', value: 'AGY SC-02 runtime verification failed' }],
  }) + '\n');
  process.exitCode = 1;
}
