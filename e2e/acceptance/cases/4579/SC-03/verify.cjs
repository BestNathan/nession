'use strict';
// #4579 SC-03: an official modern MCP client discovers the published product
// Skills on every hosting mode, gets the same entry from list and get, fetches
// every manifest file by URI and verifies its size, SHA-256 digest and
// frontmatter, enumerates a deliberately small page without duplicate or
// omission, and is refused for an unknown, unlisted or traversal-shaped URI and
// for any unauthenticated request. No optional directory capability is
// advertised, and a legacy peer still sees only the baseline Tool catalog.
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = isolatedTmuxEnv('nession-4579-sc03');

  // The wire proof: a real listener driven by the official rmcp client.
  const wire = crateTests(
    'nession-mcp',
    ['--test', 'integration', 'skills::'],
    900000,
    env,
  );
  assertRan(wire, [
    'skills::a_modern_client_discovers_and_reads_the_published_skill',
    'skills::a_small_page_size_enumerates_everything_exactly_once',
    'skills::unknown_unlisted_and_traversal_uris_are_refused',
    'skills::every_new_handler_stays_behind_the_endpoint_credential',
    'skills::a_legacy_peer_keeps_the_baseline_and_is_not_told_about_skills',
    'skills::the_entry_point_bytes_are_served_verbatim_including_the_frontmatter',
    'skills::a_provider_with_many_tools_and_no_skill_publishes_the_tools_only',
  ]);

  // The three hosting modes share one contract: the Agent-embedded provider path
  // and the Server/standalone routed-manifest path both compose the core bundle
  // plus whatever their own build proves.
  const hosting = crateTests('nession-mcp', ['--lib', 'catalog::tests::'], 600000, env);
  assertRan(hosting, [
    'catalog::tests::the_baseline_generation_publishes_the_core_skill_only',
    'catalog::tests::the_manifest_announces_only_a_non_core_skill_from_the_packaged_bytes',
    'catalog::tests::a_host_routing_another_manifest_publishes_the_core_and_its_own_bundles',
    'catalog::tests::a_host_routing_a_manifest_without_bundles_still_publishes_the_core_skill',
  ]);

  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': an official rmcp 2026-07-28 client against a live listener discovered the published Skill, received the identical entry from skills/list and skills/get, and read every manifest file by its advertised skill:// URI with matching byte size, sha256 digest and verbatim frontmatter',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': with a page size of one, both skills/list and resources/list enumerated every entry with no duplicate and no omission, and the SDK aggregator reached the same set',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': an unknown Skill URI, an unlisted reference, every traversal/encoded/absolute URI and every unauthenticated call to skills/list, skills/get, resources/list and resources/read were refused; resources/directory/read was not advertised',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': a 2025-03-26 peer kept the Tools-only capability set and still discovered and called the baseline and contributed Tools, while the extension methods answered method-not-found',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': the baseline generation publishes exactly the core bundle on every host, and a routed host publishes the core bundle plus the bundles its own build proves',
  });

  return 'All hosting modes publish the core product Skill with byte-proven manifests; an official client verified every digest, refusal and pagination invariant.';
});
