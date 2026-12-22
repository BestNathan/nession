'use strict';
// #4255 SC-03: two simultaneous Sessions share one immutable pinned Ubuntu Base
// EROFS physical mount/cache with separate Toolchain/Workspace views, interrupted
// enter preservation, and clean last-consumer unmount.
const assert = require('node:assert/strict');
const { run, targetSha, assertRan } = require('../../../shared/control-mode-cases.cjs');
const { runtimeEvidence } = require('../../../shared/sandbox-cases.cjs');
const {
  ARTIFACTS,
  hostArch,
  ensureNativeRuntimeTools,
  fetchErofsLayer,
  runIgnoredLinuxRuntimeTest,
} = require('../../../shared/base-runtime-cases.cjs');

const TEST = 'two_sessions_share_ubuntu_base_cache_and_isolate_leases_4255_sc03';

run(({ evidence }) => {
  const sha = targetSha();
  const arch = hostArch();
  ensureNativeRuntimeTools();

  const devHost = fetchErofsLayer(ARTIFACTS.ubuntuDev, arch);
  const ghHost = fetchErofsLayer(ARTIFACTS.gh, arch);
  const agyHost = fetchErofsLayer(ARTIFACTS.agy, arch);

  const output = runIgnoredLinuxRuntimeTest(TEST, {
    NESSION_UBUNTU_DEV_EROFS: devHost.blobPath,
    NESSION_TOOLCHAIN_GH_EROFS: ghHost.blobPath,
    NESSION_TOOLCHAIN_AGY_EROFS: agyHost.blobPath,
  });
  assertRan(output, [TEST]);
  const facts = runtimeEvidence(output);
  assert.equal(facts.issue, 4255);
  assert.equal(facts.criterion, 'SC-03');
  assert.equal(facts.interrupted_enter_preserved_leases, true);
  assert.equal(facts.session_a_teardown_preserved_b, true);
  assert.equal(facts.final_teardown_reclaimed_mount, true);

  evidence.push({
    type: 'runtime',
    value: `exact SHA ${sha} on linux/${arch}: two Sessions shared single physical RO EROFS mount ${facts.shared_mountpoint} for ${devHost.layerDigest}, isolated Toolchains/Workspaces, survived aborted third enter and Session A teardown, and reclaimed mount after last consumer`,
  });
  return 'Two Sessions shared pinned Ubuntu Base EROFS bytes with isolated leases, interrupted-enter resilience, and clean last-consumer reclamation';
});
