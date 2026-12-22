'use strict';
// #4247 SC-02: real Ubuntu 24.04 dev Base with explicit transient writable RootFS
// runs `apt-get update && apt-get install -y tree` under declared network=allow,
// observes copy-up in transient upper without mutating Base EROFS, and refuses
// egress under network=deny.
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

const TEST = 'disposable_writable_ubuntu_base_apt_install_and_network_policy_4247_sc02';

run(({ evidence }) => {
  const sha = targetSha();
  const arch = hostArch();
  ensureNativeRuntimeTools();

  const devHost = fetchErofsLayer(ARTIFACTS.ubuntuDev, arch);
  const output = runIgnoredLinuxRuntimeTestAsContainerRoot(TEST, {
    NESSION_UBUNTU_DEV_EROFS: devHost.blobPath,
  });
  assertRan(output, [TEST]);
  const facts = runtimeEvidence(output);
  assert.equal(facts.issue, 4247);
  assert.equal(facts.criterion, 'SC-02');
  assert.equal(facts.apt_install_tree_passed, true);
  assert.equal(facts.upper_copyup_verified, true);
  assert.equal(facts.upper_disposed_after_cleanup, true);
  assert.equal(facts.base_immutable_verified, true);
  assert.equal(facts.network_deny_enforced, true);

  evidence.push({
    type: 'runtime',
    value: `exact SHA ${sha} on linux/${arch}: transient writable RootFS over ${devHost.layerDigest} ran apt-get update && apt-get install -y tree + tree --version, observed /usr/bin/tree + dpkg status in transient upper, disposed upper on cleanup, preserved immutable Base digest, and enforced network=deny`,
  });
  return 'Real Ubuntu 24.04 transient writable RootFS installed and ran tree via apt-get under declared network policy while keeping Base immutable';
});
