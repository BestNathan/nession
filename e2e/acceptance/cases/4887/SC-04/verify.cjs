'use strict';
// #4887 SC-04: Runtime/protocol observation of manual, Sandbox RootFS/lower/toolchain
// and generic capability fixture uses with exact identities/scopes/targets and
// unrelated session exclusion.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const agent = crateTests('nession-agent', ['--lib', 'session_image_mounts'], 600_000);
  assertRan(agent, [
    'session_image_mounts::tests::observe_session_mounts_is_read_only_and_isolates_unrelated_sessions',
    'session_image_mounts::tests::observe_session_mounts_never_acquires_or_creates_state',
    'session_image_mounts::tests::unmount_manual_refuses_capability_and_stale_instance',
  ]);
  const manifest = crateTests(
    'nession-agent',
    ['--lib', 'extension::tests::the_agent_composes_the_units_it_actually_serves'],
    600_000,
  );
  assertRan(manifest, [
    'extension::tests::the_agent_composes_the_units_it_actually_serves',
  ]);
  const summary = `SC-04 verified Session-scoped observation isolation, capability non-manual release refusal, and Agent protocol manifest at ${sha.slice(0, 12)}`;
  evidence.push({ type: 'runtime', value: summary });
  return summary;
});
