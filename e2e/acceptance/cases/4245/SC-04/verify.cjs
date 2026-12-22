'use strict';
// #4245 SC-04: parent roll-up native Linux runtime proof mounting the pinned
// published Ubuntu 24.04 Base at / with independent verified Toolchains under
// /opt/<name>, Ubuntu /etc/os-release, shell/ELF execution, no host secret leak,
// and fail-closed refusal without Native fallback.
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
  ensureNativeRuntimeTools();

  const devHost = fetchErofsLayer(ARTIFACTS.ubuntuDev, arch);
  const minHost = fetchErofsLayer(ARTIFACTS.ubuntuMinimal, arch);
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
  assert.equal(facts.ro_base, true);
  assert.equal(facts.ro_toolchain, true);
  assert.equal(facts.minimal_verified, true);
  assert.equal(facts.shadow_blocked, true);
  assert.equal(facts.fail_closed_no_fallback, true);

  evidence.push({
    type: 'runtime',
    value: `exact SHA ${sha} on linux/${arch}: pinned Ubuntu 24.04 dev (${ARTIFACTS.ubuntuDev.index}) & minimal (${ARTIFACTS.ubuntuMinimal.index}) mounted RO at / with independent verified /opt/{gh,agy,codex}, executed Ubuntu /bin/sh + dpkg + Toolchains, blocked host /etc/shadow, and failed closed without Native fallback`,
  });
  return 'Parent #4245 SC-04 native Linux runtime integration verified with pinned Ubuntu 24.04 Base and independent Toolchains';
});
