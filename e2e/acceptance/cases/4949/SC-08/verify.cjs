'use strict';

const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = isolatedTmuxEnv('nession-4949-sc08');
  const check = (crate, args, names) =>
    assertRan(crateTests(crate, args, 900000, env), names);

  const route = 'standalone::coding_agent_routes_share_one_admission_and_receipt';
  check('nession-workspace-tests', ['--test', 'integration', route], [route]);
  check('nession-coding-agent', ['--test', 'contract'], [
    'a_dropped_submit_is_indeterminate_and_the_same_id_never_resends',
    'fences_stale_targets_and_replays_the_original_delivery_without_a_second_write',
    'message_paging_preserves_native_order_and_partial_completeness',
    'routes_by_provider_and_pages_inactive_history_in_stable_reverse_order',
    'startup_stays_unknown_and_refuses_submission_before_the_first_write',
    'terminal_emulation_preserves_literal_input_and_refuses_a_dirty_composer',
    'terminal_lifecycle_requires_evidence_of_shell_retention',
  ]);
  check('nession-server', ['--lib', 'server::command_broker::tests::'], [
    'server::command_broker::tests::a_timeout_settles_once_and_a_late_reply_cannot_revive_it',
    'server::command_broker::tests::an_old_generations_late_reply_cannot_settle_the_new_owners_request',
  ]);
  const lease = 'session::scoped_input::tests::a_web_controller_lease_is_refused_until_take_control_and_the_old_generation_is_fenced';
  check('nession-agent', ['--test', 'tmux_runtime', lease], [lease]);
  const fallback = 'standalone::session_capture_and_input_are_native_across_hosts';
  check('nession-workspace-tests', ['--test', 'integration', fallback], [fallback]);

  evidence.push({
    type: 'runtime',
    value: 'exact SHA ' + sha + ': the operation fixture measured one write across repeated requests, refused conflicting payload reuse, and reported an abandoned write as indeterminate. Broker tests checked expired and superseded replies. Terminal admission fenced the competing interactive lease, capture/input supplied the terminal fallback, and history fixtures retained partial evidence and invalidated stale cursors.',
  });
  return 'Coding Agent recovery, paging and Session input evidence verified.';
});
