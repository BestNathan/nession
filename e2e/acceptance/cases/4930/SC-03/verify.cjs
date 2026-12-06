'use strict';
// #4930 SC-03: Lifecycle, restart adoption, fencing, writer-lock exclusivity,
// and legacy mount compatibility verification.
const {
  run,
  targetSha,
  crateTests,
  assertRan,
  isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const erofsOut = crateTests('nession-erofs', ['--features', 'mount', '--lib', 'mount_manager'], 600_000);
  assertRan(erofsOut, [
    'mount_manager::tests::two_consumers_of_one_layer_share_one_physical_mount',
    'mount_manager::tests::a_composite_view_identity_shares_one_physical_mount_and_pins_every_component',
    'mount_manager::tests::adoption_never_serves_a_mount_without_matching_durable_identity',
    'mount_manager::tests::a_stale_identity_for_an_absent_mount_is_reported_and_reclaimed',
  ]);
  const storeOut = crateTests('nession-agent', ['--lib', 'mount_store'], 600_000);
  assertRan(storeOut, [
    'mount_store::tests::exclusive_writer_lock_blocks_second_writer_and_refuses_mutations',
    'mount_store::tests::foreign_agent_and_namespace_records_are_fenced_on_load',
    'mount_store::tests::atomic_alias_publish_and_replacement_and_escape_rejection',
  ]);
  const mgrOut = crateTests(
    'nession-agent',
    ['--lib', 'session_image_mounts'],
    600_000,
    isolatedTmuxEnv('n4930s3'),
  );
  assertRan(mgrOut, [
    'session_image_mounts::tests::mount_manual_duplicate_request_id_is_idempotent',
    'session_image_mounts::tests::observe_session_mounts_is_read_only_and_isolates_unrelated_sessions',
    'session_image_mounts::tests::unmount_manual_refuses_capability_and_stale_instance',
  ]);
  const summary = `SC-03 verified mount_manager, mount_store, and session_image_mounts lifecycle/fencing/recovery suites at ${sha.slice(0, 12)}`;
  evidence.push({ type: 'runtime', value: summary });
  return summary;
});
