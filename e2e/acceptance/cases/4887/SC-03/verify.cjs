'use strict';
// #4887 SC-03: Shared physical EROFS mount across multiple consumers, independent
// lease release, final unmount retaining cached bytes, and restart reconcile.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const erofs = crateTests('nession-erofs', ['--lib', 'mount_manager'], 600_000);
  const agent = crateTests('nession-agent', ['--lib', 'session_image_mounts'], 600_000);
  assertRan(agent, [
    'session_image_mounts::tests::validate_alias_rejects_unsafe_paths_and_accepts_safe_names',
    'session_image_mounts::tests::observe_session_mounts_is_read_only_and_isolates_unrelated_sessions',
    'session_image_mounts::tests::observe_session_mounts_never_acquires_or_creates_state',
    'session_image_mounts::tests::mount_manual_duplicate_request_id_is_idempotent',
    'session_image_mounts::tests::unmount_manual_refuses_capability_and_stale_instance',
  ]);
  const summary = `SC-03 verified shared MountManager lease/reconcile invariants and Agent manual/capability lease isolation at ${sha.slice(0, 12)} (erofs=${erofs.length}B, agent=${agent.length}B)`;
  evidence.push({ type: 'runtime', value: summary });
  return summary;
});
