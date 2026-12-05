'use strict';
// #4930 SC-03: Lifecycle, restart adoption, fencing, writer-lock exclusivity,
// and legacy mount compatibility verification.
const { run, targetSha, crateTests, assertRan } = require('../../../shared/mcp-cases.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const erofsOut = crateTests('nession-erofs', ['--features', 'mount', '--lib', 'mount_manager'], 600_000);
  assertRan(erofsOut, 'mount_manager');
  const storeOut = crateTests('nession-agent', ['--lib', 'mount_store'], 600_000);
  assertRan(storeOut, 'mount_store');
  const mgrOut = crateTests('nession-agent', ['--lib', 'session_image_mounts'], 600_000);
  assertRan(mgrOut, 'session_image_mounts');
  evidence.push({
    type: 'runtime',
    value: `SC-03 verified mount_manager, mount_store, and session_image_mounts lifecycle/fencing/recovery suites at ${sha.slice(0, 12)}`,
  });
});
