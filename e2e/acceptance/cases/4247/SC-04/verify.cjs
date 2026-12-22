'use strict';
// #4247 SC-04: normal exit, interrupted startup (recovery_pending), Agent restart
// reconciliation, and failed/foreign unmount safety over transient writable RootFS.
const assert = require('node:assert/strict');
const { run, targetSha, assertRan } = require('../../../shared/control-mode-cases.cjs');
const { runLinuxRuntimeTest, runtimeEvidence } = require('../../../shared/sandbox-cases.cjs');
const {
  ARTIFACTS,
  hostArch,
  ensureNativeRuntimeTools,
  fetchErofsLayer,
  runIgnoredLinuxRuntimeTestAsContainerRoot,
} = require('../../../shared/base-runtime-cases.cjs');

const REAL_TEST = 'two_sessions_isolated_transient_rootfs_durable_workspace_and_recovery_4247_sc03_sc04';
const FAILED_PREP_TEST = 'a_failed_transient_rootfs_preparation_keeps_a_durable_recovery_record';
const FAILED_UNMOUNT_TEST = 'a_legacy_record_with_a_failed_unmount_is_retained_for_retry';

run(({ evidence }) => {
  const sha = targetSha();
  const arch = hostArch();
  ensureNativeRuntimeTools();

  const devHost = fetchErofsLayer(ARTIFACTS.ubuntuDev, arch);
  const ghHost = fetchErofsLayer(ARTIFACTS.gh, arch);
  const realOut = runIgnoredLinuxRuntimeTestAsContainerRoot(REAL_TEST, {
    NESSION_UBUNTU_DEV_EROFS: devHost.blobPath,
    NESSION_TOOLCHAIN_GH_EROFS: ghHost.blobPath,
  });
  assertRan(realOut, [REAL_TEST]);
  const facts = runtimeEvidence(realOut);
  assert.equal(facts.interrupted_startup_reconciled, true);
  assert.equal(facts.base_immutable_verified, true);

  const failedPrepOut = runLinuxRuntimeTest(FAILED_PREP_TEST);
  assertRan(failedPrepOut, [FAILED_PREP_TEST]);
  const failedUnmountOut = runLinuxRuntimeTest(FAILED_UNMOUNT_TEST);
  assertRan(failedUnmountOut, [FAILED_UNMOUNT_TEST]);

  evidence.push(
    {
      type: 'runtime',
      value: `exact SHA ${sha} on linux/${arch}: normal exit + interrupted startup (recovery_pending=true) reconciled transient upper over ${devHost.layerDigest} while preserving durable /workspace and immutable Base`,
    },
    {
      type: 'runtime',
      value: `native linux_runtime proofs passed for ${FAILED_PREP_TEST} and ${FAILED_UNMOUNT_TEST}, confirming failed/foreign mounts remain recoverable without blind deletion`,
    },
  );
  return 'Normal exit, interrupted startup, Agent restart reconciliation, and failed/foreign unmount recovery all verified safely';
});
