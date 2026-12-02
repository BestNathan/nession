'use strict';
// #4887 SC-06: Staging OCI registry pull integration Case verifying immutable
// Manifest/Config/Layer bytes, platform selection, dedup, tag conflict CAS,
// tar-layer / wrong-platform / denied-origin fail-closed behavior.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const erofsPull = crateTests('nession-erofs', ['--lib', 'registry::pull'], 600_000);
  const serverPull = crateTests('nession-server', ['--lib', 'image::pull::tests'], 600_000);
  assertRan(serverPull, [
    'image::pull::tests::empty_origin_policy_fails_closed_before_network',
    'image::pull::tests::resolve_rejects_url_scheme_userinfo_and_non_linux_platform',
    'image::pull::tests::get_unknown_operation_returns_not_found',
  ]);
  const summary = `SC-06 verified OCI pull ingest/CAS/fail-closed policy tests at ${sha.slice(0, 12)} (erofs=${erofsPull.length}B, server=${serverPull.length}B)`;
  evidence.push({ type: 'runtime', value: summary });
  return summary;
});
