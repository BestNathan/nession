'use strict';
// #4255 SC-02: real published Ubuntu 24.04 Base (dev + minimal) + independent
// Toolchains (gh, agy, codex) on native Linux Sandbox runtime, plus cross-arch
// amd64/arm64 immutable digest verification.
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

const TEST = 'ubuntu_base_and_independent_toolchains_execute_without_host_leak_4255_sc02';

run(({ evidence }) => {
  const sha = targetSha();
  const arch = hostArch();
  const peerArch = arch === 'arm64' ? 'amd64' : 'arm64';
  ensureNativeRuntimeTools();

  const devHost = fetchErofsLayer(ARTIFACTS.ubuntuDev, arch);
  const devPeer = fetchErofsLayer(ARTIFACTS.ubuntuDev, peerArch);
  const minHost = fetchErofsLayer(ARTIFACTS.ubuntuMinimal, arch);
  const minPeer = fetchErofsLayer(ARTIFACTS.ubuntuMinimal, peerArch);
  const ghHost = fetchErofsLayer(ARTIFACTS.gh, arch);
  const agyHost = fetchErofsLayer(ARTIFACTS.agy, arch);
  const codexHost = fetchErofsLayer(ARTIFACTS.codex, arch);

  const output = runIgnoredLinuxRuntimeTest(TEST, {
    NESSION_UBUNTU_DEV_EROFS: devHost.blobPath,
    NESSION_UBUNTU_MINIMAL_EROFS: minHost.blobPath,
    NESSION_TOOLCHAIN_GH_EROFS: ghHost.blobPath,
    NESSION_TOOLCHAIN_AGY_EROFS: agyHost.blobPath,
    NESSION_TOOLCHAIN_CODEX_EROFS: codexHost.blobPath,
  });
  assertRan(output, [TEST]);
  const facts = runtimeEvidence(output);
  assert.equal(facts.issue, 4255);
  assert.equal(facts.criterion, 'SC-02');
  assert.equal(facts.ro_base, true);
  assert.equal(facts.ro_toolchain, true);
  assert.equal(facts.minimal_verified, true);
  assert.equal(facts.agy_available, true);
  assert.equal(facts.codex_available, true);
  assert.equal(facts.shadow_blocked, true);
  assert.equal(facts.fail_closed_no_fallback, true);

  evidence.push(
    {
      type: 'runtime',
      value: `exact SHA ${sha} on linux/${arch}: verified immutable ubuntu-24.04-dev (${ARTIFACTS.ubuntuDev.index}, ${arch}=${devHost.layerDigest}, ${peerArch}=${devPeer.layerDigest}) and ubuntu-24.04-minimal (${ARTIFACTS.ubuntuMinimal.index}, ${arch}=${minHost.layerDigest}, ${peerArch}=${minPeer.layerDigest})`,
    },
    {
      type: 'runtime',
      value: `native linux-bwrap execution ${facts.execution_id} booted Ubuntu 24.04 /bin/sh + dpkg with RO Base, independent RO /opt/{gh,agy,codex} (${ghHost.layerDigest}, ${agyHost.layerDigest}, ${codexHost.layerDigest}), writable /workspace, /etc/shadow blocked, and fail-closed forged-digest refusal`,
    },
  );
  return 'Real pinned Ubuntu 24.04 Base (dev+minimal) and independent gh/agy/codex Toolchains executed natively without host leakage or Native fallback';
});
