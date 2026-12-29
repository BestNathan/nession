'use strict';
// #4768 SC-03: real multi-Agent lifecycle over the Server wire and the real
// standalone binary. Conflicting verified versions withhold only the contested
// Skill while compatible Tools continue; an offline contributor keeps its
// verified Skill; deleting it revokes publication and reads; a completed
// transfer whose claim was removed is discarded; pagination cursors stay bound
// to their generation.
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = { ...isolatedTmuxEnv('nession-4768-sc03'), RUST_TEST_THREADS: '1' };

  const lifecycle = crateTests('nession-workspace-tests',
    ['--test', 'integration', 'standalone::conflicting_capability_versions_withhold_only_the_skill'],
    900000,
    env,
  );
  assertRan(lifecycle, [
    'standalone::conflicting_capability_versions_withhold_only_the_skill',
  ]);

  const dedupe = crateTests('nession-workspace-tests',
    ['--test', 'integration', 'standalone::identical_packages_from_two_agents_publish_one_skill'],
    900000,
    env,
  );
  assertRan(dedupe, [
    'standalone::identical_packages_from_two_agents_publish_one_skill',
  ]);

  const retention = crateTests('nession-workspace-tests',
    ['--test', 'integration', 'standalone::an_offline_contributor_keeps_its_verified_skill'],
    900000,
    env,
  );
  assertRan(retention, [
    'standalone::an_offline_contributor_keeps_its_verified_skill',
  ]);

  const revocation = crateTests('nession-workspace-tests',
    ['--test', 'integration', 'standalone::deleting_an_offline_contributor_revokes_its_skill'],
    900000,
    env,
  );
  assertRan(revocation, [
    'standalone::deleting_an_offline_contributor_revokes_its_skill',
  ]);

  const refresh = crateTests('nession-workspace-tests',
    ['--test', 'integration', 'standalone::a_running_standalone_host_drops_a_revoked_capability_skill'],
    900000,
    env,
  );
  assertRan(refresh, [
    'standalone::a_running_standalone_host_drops_a_revoked_capability_skill',
  ]);

  const fencing = crateTests(
    'nession-server',
    ['--lib', 'server::extension_tools::tests::a_completed_transfer_for_a_removed_claim_is_discarded'],
    600000,
    env,
  );
  assertRan(fencing, [
    'server::extension_tools::tests::a_completed_transfer_for_a_removed_claim_is_discarded',
  ]);

  const cursor = crateTests(
    'nession-mcp',
    ['--test', 'integration', 'skills::a_reconfigured_generation_invalidates_a_cursor'],
    600000,
    env,
  );
  assertRan(cursor, [
    'skills::a_reconfigured_generation_invalidates_a_cursor_and_a_restart_recovers',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': two real Agents announcing one identical package published exactly one skill://nession-claude, and deleting one contributor while the other remained kept it published',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': two real contributors announcing different verified packages for skill://nession-claude published neither version while both contributors\' compatible Tools stayed advertised; removing the conflicting registration republished the surviving verified package',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': an offline contributor kept its verified Skill published and readable while its registration remained',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': deleting the offline contributor revoked the Skill immediately and a previously advertised file URI was refused with the protocol-defined error',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': a running standalone host, never restarted, dropped the revoked skill://nession-claude on its next bounded refresh tick',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': a completed transfer for a removed claim was discarded with its cached bytes instead of being republished',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': a pagination cursor from a retired generation was refused deterministically and the listing recovered by restarting',
  });

  return 'Every documented multi-contributor catalog outcome held against real Server/Agent/standalone processes, with no half-published generation and no Tool routing regression.';
});
