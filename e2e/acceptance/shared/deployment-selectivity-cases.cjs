'use strict';
// Shared read-only verifier contract for the #5169 deployed Cases.
//
// The trusted Acceptance runner supplies NESSION_DEPLOYMENT_SNAPSHOT: the
// authenticated deployment binding selected from the append-only store. These
// helpers validate that binding and the current/previous Issue deployment
// records. A missing authenticated input is a Pending result with the exact
// prerequisite named; malformed or inconsistent trusted data is a Fail.
const assert = require('node:assert/strict');

const SHA = /^[a-f0-9]{40}$/;
const DIGEST = /^sha256:[a-f0-9]{64}$/;
const EXECUTION = /^[a-f0-9]{64}$/;
const CORE_ROLES = ['agent', 'server', 'ui'];

function deploymentSnapshot() {
  const raw = process.env.NESSION_DEPLOYMENT_SNAPSHOT;
  if (!raw) return null;
  try {
    return JSON.parse(raw);
  } catch {
    throw new Error('deployment snapshot is not valid JSON');
  }
}

// Validate the role-selective component record. Top-level source/build/images
// stay the primary (updated) identity; retained roles carry their own
// authenticated source/config/artifact.
function componentMap(snapshot) {
  assert.match(String(snapshot.attestation_execution_id ?? ''), EXECUTION,
    'deployment binding has no authenticated execution id');
  assert.match(String(snapshot.gitops_revision ?? ''), SHA,
    'deployment binding has no GitOps revision');
  assert.equal(Number(snapshot.identity_schema), 2,
    'deployment binding is not a versioned identity');
  assert.ok(Array.isArray(snapshot.components), 'deployment binding has no components');
  const components = new Map();
  for (const component of snapshot.components) {
    assert.ok(component && typeof component === 'object', 'deployment component is not an object');
    assert.ok(CORE_ROLES.includes(component.role), 'deployment component role is not registered');
    assert.equal(components.has(component.role), false, 'duplicate deployment component role');
    assert.equal(typeof component.retained, 'boolean', component.role + ' retained flag is invalid');
    assert.match(String(component.source_sha ?? ''), SHA, component.role + ' source is invalid');
    assert.match(String(component.build_config_digest ?? ''), DIGEST,
      component.role + ' build config digest is invalid');
    assert.ok(Number.isSafeInteger(component.artifact_id) && component.artifact_id > 0,
      component.role + ' artifact id is invalid');
    assert.equal(component.build?.schema_version, 1, component.role + ' build source is invalid');
    assert.equal(component.build?.kind, 'nession_snapshot_build_source',
      component.role + ' build source is not an authenticated snapshot');
    assert.equal(component.build.source_sha, component.source_sha,
      component.role + ' build source disagrees with its component source');
    assert.equal(component.build.build_config_digest, component.build_config_digest,
      component.role + ' build source disagrees with its component config');
    assert.equal(component.build.artifact_id, component.artifact_id,
      component.role + ' build source disagrees with its component artifact');
    assert.match(String(component.build.artifact_digest ?? ''), DIGEST,
      component.role + ' build artifact digest is invalid');
    components.set(component.role, component);
  }
  assert.deepEqual([...components.keys()].sort(), [...CORE_ROLES].sort(),
    'deployment binding does not cover the registered roles');
  return components;
}

function issueDeployment(record, label) {
  assert.ok(record && typeof record === 'object', label + ' Issue deployment record is missing');
  assert.equal(record.kind, 'nession_issue_deployment_evidence',
    label + ' Issue deployment evidence kind is invalid');
  assert.equal(record.result, 'success', label + ' deployment did not succeed');
  assert.equal(record.startup, 'success', label + ' startup did not succeed');
  assert.equal(record.health, 'success', label + ' health did not succeed');
  assert.match(String(record.execution_id ?? ''), EXECUTION, label + ' execution id is invalid');
  assert.match(String(record.source_sha ?? ''), SHA, label + ' source is invalid');
  assert.ok(Number.isFinite(Date.parse(record.observed_at)), label + ' observation time is invalid');
  const workloads = new Map();
  for (const workload of record.workloads ?? []) {
    assert.ok(CORE_ROLES.includes(workload.role), label + ' workload role is invalid');
    assert.equal(workloads.has(workload.role), false, label + ' contains a duplicate workload role');
    assert.equal(workload.started, true, label + ' ' + workload.role + ' did not start');
    assert.equal(workload.ready, true, label + ' ' + workload.role + ' is not ready');
    assert.equal(workload.available, true, label + ' ' + workload.role + ' is not available');
    assert.match(String(workload.digest ?? ''), DIGEST, label + ' ' + workload.role + ' digest is invalid');
    assert.ok(String(workload.uid ?? '').trim().length > 0, label + ' ' + workload.role + ' UID is missing');
    workloads.set(workload.role, workload);
  }
  assert.deepEqual([...workloads.keys()].sort(), [...CORE_ROLES].sort(),
    label + ' deployment does not cover the registered workloads');
  return workloads;
}

function identityEvidence(components) {
  return CORE_ROLES.map((role) => {
    const component = components.get(role);
    return {
      type: 'provenance',
      value: role + (component.retained ? ' retained' : ' updated') +
        ' source=' + component.source_sha + ' artifact=' + component.artifact_id +
        ' build=' + component.build.artifact_digest,
    };
  });
}

function pending(summary, evidence = []) {
  return { status: 'pending', summary, evidence };
}

function run(verify) {
  try {
    const result = verify();
    process.stdout.write(JSON.stringify({
      status: result.status,
      summary: result.summary,
      evidence: result.evidence ?? [],
    }) + '\n');
  } catch (error) {
    process.stdout.write(JSON.stringify({
      status: 'fail',
      summary: String(error && error.message ? error.message : error).slice(-4400),
      evidence: [{ type: 'runtime',
        value: 'the authenticated deployment binding did not satisfy the Case contract' }],
    }) + '\n');
    process.exitCode = 1;
  }
}

module.exports = {
  CORE_ROLES, componentMap, deploymentSnapshot, identityEvidence, issueDeployment, pending, run,
};
