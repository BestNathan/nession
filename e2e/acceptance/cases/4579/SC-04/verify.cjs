'use strict';
// #4579 SC-04: an isolated multi-Agent lifecycle produces exactly the documented
// catalog outcomes — a registered owner with no provable bundle publishes its
// Tools but no Skill, a proven source-pinned bundle publishes it, a different
// version or digest is not proof, a pre-#4579 manifest still routes its Tools,
// duplicate identical contributors publish one Skill, two Agents cannot claim one
// root with different packages, an invalid candidate is refused without changing
// the live generation, an authorized uninstall revokes the files immediately and
// re-registration publishes them again — and existing Tool routing keeps working
// throughout.
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = isolatedTmuxEnv('nession-4579-sc04');

  // The Server's one owner of advertised capabilities: manifest validation,
  // source-pinned proof, and the atomic generation swap.
  const lifecycle = crateTests(
    'nession-server',
    ['--lib', 'server::extension_tools::tests::'],
    900000,
    env,
  );
  assertRan(lifecycle, [
    'server::extension_tools::tests::an_announcement_alone_publishes_no_skill_and_keeps_the_tools',
    'server::extension_tools::tests::a_proven_source_pinned_bundle_publishes_the_capability_skill',
    'server::extension_tools::tests::a_different_version_or_digest_is_not_proof',
    'server::extension_tools::tests::a_manifest_without_skills_is_the_pre_4579_shape_and_still_routes_tools',
    'server::extension_tools::tests::two_agents_advertising_one_bundle_publish_one_skill',
    'server::extension_tools::tests::two_agents_cannot_advertise_one_root_with_different_packages',
    'server::extension_tools::tests::an_authorized_uninstall_revokes_the_published_files_immediately',
    'server::extension_tools::tests::an_invalid_bundled_bundle_refuses_to_construct_the_catalog',
    'server::extension_tools::tests::a_call_for_an_agent_without_a_manifest_fails_closed',
  ]);

  // Generation-atomicity invariants shared by every host: a withheld root keeps
  // the core bundle and the Tools, and a cursor never mixes two generations.
  const generation = crateTests('nession-mcp', ['--lib', 'catalog::tests::'], 600000, env);
  assertRan(generation, [
    'catalog::tests::a_conflicting_root_is_withheld_and_the_core_and_tools_survive',
    'catalog::tests::an_invalid_bundle_rejects_the_candidate_and_keeps_the_live_generation',
    'catalog::tests::a_mismatched_skill_owner_rejects_the_candidate_generation',
    'catalog::tests::identical_bundles_from_two_providers_publish_one_skill',
    'catalog::tests::a_multi_tool_provider_without_a_skill_publishes_only_its_tools',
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
      'exact SHA ' + sha + ': a capability that advertised a Skill this host could not prove published its routed Tools and no Skill; one that proved identity, owner version and content digest published it with readable bytes',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': a different owner version or different bytes for the same root was not accepted as proof; a manifest without Skill announcements kept routing its Tools exactly as before',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': two Agents advertising one identical bundle published exactly one Skill; two Agents claiming one root with different packages were refused and the live generation and stored announcement set were left unchanged',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': an authorized uninstall removed the published Skill and its files immediately (no retained last-valid package) and re-registration published it again; an invalid bundle refused construction instead of half-publishing',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': a conflicting root was withheld while the core bundle and every Tool kept working, and a pagination cursor from a retired generation was refused deterministically and recovered by restarting the listing',
  });

  return 'Every documented multi-Agent catalog outcome held, with no half-published generation, no cross-owner substitution and no Tool routing regression.';
});
