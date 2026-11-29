'use strict';
// #4768 SC-02: the real Agent-embedded endpoint, the real Server-embedded
// endpoint and the real standalone binary each publish exactly the core Skill
// plus the registered Claude capability, and an official modern client reads
// every advertised file with matching byte size and SHA-256 digest.
//
// The Server and the standalone host carry no Claude bundle: the package can
// only reach them over the authenticated capability-distribution lane.
const {
  run, targetSha, crateTests, assertRan, isolatedTmuxEnv, checked,
} = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const env = { ...isolatedTmuxEnv('nession-4768-sc02'), RUST_TEST_THREADS: '1' };

  const hosts = crateTests(
    'nession-mcp',
    ['--test', 'integration', 'standalone::all_three_hosts_publish_the_registered_capability_skill'],
    900000,
    env,
  );
  assertRan(hosts, [
    'standalone::all_three_hosts_publish_the_registered_capability_skill',
  ]);

  // The Server must stay capability-agnostic: it cannot link the Claude crate,
  // so the bytes it served provably crossed the wire.
  // Normal edges only: the test wiring in this repository may pull the crate as
  // a dev-dependency, but the shipped Server library must not link it.
  const tree = checked(
    'cargo',
    ['tree', '-p', 'nession-server', '--edges', 'normal', '--prefix', 'none'],
    300000,
  );
  if (/(^|\n)nession-claude-code v/.test(tree)) {
    throw new Error('nession-server links nession-claude-code; the distributed proof would be vacuous');
  }

  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': the real Agent-embedded endpoint, the real Server-embedded endpoint and the real nession-mcp standalone binary each published exactly skill://nession and skill://nession-claude; an official rmcp 2026-07-28 client verified every advertised file size and sha256 digest on all three',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': cargo tree over normal dependency edges shows nession-server does not link nession-claude-code, so the Server obtained the capability package over the authenticated internal lane rather than from its own build',
  });
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': the contributed Claude Tools stayed advertised and callable on the Server alongside the published Skill',
  });

  return 'All three real hosts published and byte-verified the registered capability Skill without a capability-specific Server build.';
});
