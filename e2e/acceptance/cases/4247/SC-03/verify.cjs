'use strict';
// #4247 SC-03: two simultaneous Sessions on the same immutable Ubuntu 24.04 Base
// have isolated transient writable RootFS writes; installing tree in A does not
// appear in B, immutable Base + RO Toolchain remain unchanged, and durable
// /workspace persists across A's exit/re-enter while tree disappears.
const assert = require('node:assert/strict');
const { run, targetSha, assertRan } = require('../../../shared/control-mode-cases.cjs');
const { runtimeEvidence } = require('../../../shared/sandbox-cases.cjs');
const {
  ARTIFACTS,
  hostArch,
  ensureNativeRuntimeTools,
  fetchErofsLayer,
  runIgnoredLinuxRuntimeTestAsContainerRoot,
} = require('../../../shared/base-runtime-cases.cjs');

const TEST = 'two_sessions_isolated_transient_rootfs_durable_workspace_and_recovery_4247_sc03_sc04';

run(({ evidence }) => {
  const sha = targetSha();
  const arch = hostArch();
  ensureNativeRuntimeTools();

  const devHost = fetchErofsLayer(ARTIFACTS.ubuntuDev, arch);
  const ghHost = fetchErofsLayer(ARTIFACTS.gh, arch);
  const output = runIgnoredLinuxRuntimeTestAsContainerRoot(TEST, {
    NESSION_UBUNTU_DEV_EROFS: devHost.blobPath,
    NESSION_TOOLCHAIN_GH_EROFS: ghHost.blobPath,
  });
  assertRan(output, [TEST]);
  const facts = runtimeEvidence(output);
  assert.equal(facts.issue, 4247);
  assert.equal(facts.two_sessions_isolated, true);
  assert.equal(facts.workspace_persisted_across_reentry, true);
  assert.equal(facts.transient_package_disappeared_on_reentry, true);
  assert.equal(facts.base_immutable_verified, true);

  evidence.push({
    type: 'runtime',
    value: `exact SHA ${sha} on linux/${arch}: two simultaneous Sessions over ${devHost.layerDigest} + RO ${ghHost.layerDigest} isolated transient apt install (tree in A absent in B), persisted /workspace/proof across A exit/re-enter, disposed tree on re-enter, and preserved Base immutability`,
  });
  return 'Two simultaneous Sessions isolated transient RootFS package writes while preserving durable /workspace and immutable Base/Toolchain';
});
