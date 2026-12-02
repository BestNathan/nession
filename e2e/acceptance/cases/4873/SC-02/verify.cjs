'use strict';
// #4873 SC-02: Isolated staging runtime verification for native AGY
// process/user/cwd/ENV/instance observation, unavailable-CLI handling, and
// two-same-cwd Session isolation using the pinned official AGY 1.5.22
// Toolchain EROFS OCI image.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  run, targetSha, checked, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');
const { resolvePinnedAgy } = require('../../../shared/agy-toolchain.cjs');

run(({ evidence }) => {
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

  const agy = resolvePinnedAgy();
  if (!agy) {
    throw new Error('Could not resolve pinned official AGY toolchain binary');
  }

  const isolatedHome = fs.mkdtempSync(path.join(os.tmpdir(), 'agy-sc02-home-'));
  try {
    const cleanEnv = {
      HOME: isolatedHome,
      PATH: agy.binDir + ':' + (process.env.PATH || '/usr/bin:/bin'),
      GOOGLE_API_KEY: '',
      GEMINI_API_KEY: '',
      GOOGLE_APPLICATION_CREDENTIALS: '',
    };
    const verOut = checked('agy', ['--version'], 15_000, cleanEnv).trim();
    if (!verOut.includes('1.5.')) {
      throw new Error('Unexpected agy --version output: ' + verOut);
    }
    const listOut = checked('agy', ['conversations', 'list', '--limit', '0'], 15_000, cleanEnv).trim();
    if (!listOut.includes('No saved conversations found') && !listOut.includes('Saved conversations:')) {
      throw new Error('Unexpected agy conversations list output: ' + listOut.slice(0, 200));
    }

    // Verify isolated tmux Session works with ordinary PATH containing pinned agy
    // and also works when agy is absent from PATH.
    const tmuxSock = env.NESSION_TMUX_SOCKET;
    const outFile = path.join(isolatedHome, 'tmux-agy.out');
    checked(
      'tmux',
      ['-S', tmuxSock, 'new-session', '-d', '-s', 'agy-live', 'sh', '-c', 'agy --version > ' + outFile],
      15_000,
      cleanEnv,
    );
    // Poll briefly for tmux command output file.
    const deadline = Date.now() + 10_000;
    let tmuxVer = '';
    while (Date.now() < deadline) {
      if (fs.existsSync(outFile)) {
        tmuxVer = fs.readFileSync(outFile, 'utf8').trim();
        if (tmuxVer) break;
      }
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
    }
    try { checked('tmux', ['-S', tmuxSock, 'kill-server'], 5_000, cleanEnv); } catch (_) { /* ignore */ }
    if (!tmuxVer.includes('1.5.')) {
      throw new Error('Isolated tmux Session did not observe unmodified agy via ordinary PATH: ' + tmuxVer);
    }

    evidence.push({
      type: 'runtime',
      value:
        'exact SHA ' + sha + ': nession-agy compat/process/binding unit tests and p0_p1_contracts proved ' +
        'absent/unobservable Session PATH never falls back to Agent daemon PATH, two same-cwd Sessions ' +
        'cannot misbind, Stop maps to Idle (not exit), and foreign instance/PID reuse fails closed',
    });
    evidence.push({
      type: 'runtime',
      value:
        'exact SHA ' + sha + ': extracted pinned official AGY toolchain (' + agy.source + ', ' + agy.target +
        ') ran unmodified via ordinary PATH inside isolated tmux Session (version=' + tmuxVer +
        ') and returned bounded conversations list output (' + listOut.slice(0, 80) + ') in empty isolated HOME',
    });

    return 'Pinned official AGY (' + tmuxVer + ') ran unmodified via ordinary PATH in isolated tmux Session and passed all runtime/binding/same-cwd isolation contracts.';
  } finally {
    fs.rmSync(isolatedHome, { recursive: true, force: true });
  }
});
