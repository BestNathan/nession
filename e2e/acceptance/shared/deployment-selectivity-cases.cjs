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
const REQUEST = /^github:(?:comment|run):[1-9][0-9]{0,15}$/;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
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

// Each deployment record carries the component identities it attested. A
// uniform legacy record has none; callers treat that as "identity unavailable"
// and fall back to the pod-level continuity facts.
function recordComponents(record, label) {
  if (record.components === undefined) return null;
  assert.ok(Array.isArray(record.components), label + ' deployment components are invalid');
  const components = new Map();
  for (const component of record.components) {
    assert.ok(component && typeof component === 'object', label + ' deployment component is invalid');
    assert.ok(CORE_ROLES.includes(component.role), label + ' deployment component role is invalid');
    assert.equal(components.has(component.role), false, label + ' contains a duplicate component role');
    assert.equal(typeof component.retained, 'boolean', label + ' ' + component.role + ' retained flag is invalid');
    assert.match(String(component.source_sha ?? ''), SHA, label + ' ' + component.role + ' source is invalid');
    assert.match(String(component.build_config_digest ?? ''), DIGEST,
      label + ' ' + component.role + ' build config digest is invalid');
    assert.ok(Number.isSafeInteger(component.artifact_id) && component.artifact_id > 0,
      label + ' ' + component.role + ' artifact id is invalid');
    components.set(component.role, component);
  }
  return components;
}

// The Server's own earlier authenticated identities for the updated role.
// Rollback proof reads this history instead of inferring the Server's target
// from whatever source SHA the retained Agent still runs.
function componentHistory(snapshot, role) {
  const history = snapshot.component_history;
  if (history === undefined) return [];
  assert.ok(history && typeof history === 'object' && !Array.isArray(history),
    'deployment component history is invalid');
  const entries = history[role];
  if (entries === undefined) return [];
  assert.ok(Array.isArray(entries), role + ' deployment component history is invalid');
  return entries.map((entry) => {
    assert.ok(entry && typeof entry === 'object' && !Array.isArray(entry),
      role + ' deployment component history entry is invalid');
    assert.match(String(entry.source_sha ?? ''), SHA, role + ' history source is invalid');
    assert.match(String(entry.build_config_digest ?? ''), DIGEST, role + ' history config digest is invalid');
    assert.ok(Number.isSafeInteger(entry.artifact_id) && entry.artifact_id > 0,
      role + ' history artifact id is invalid');
    assert.match(String(entry.artifact_digest ?? ''), DIGEST, role + ' history artifact digest is invalid');
    assert.match(String(entry.image_digest ?? ''), DIGEST, role + ' history image digest is invalid');
    assert.match(String(entry.execution_id ?? ''), EXECUTION, role + ' history execution id is invalid');
    assert.ok(Number.isFinite(Date.parse(entry.observed_at)), role + ' history observation time is invalid');
    assert.match(String(entry.request_id ?? ''), REQUEST, role + ' history request is invalid');
    return entry;
  });
}

// The managed Issue lane's measured shared claim. The trust boundary already
// binds every field to the registered topology; the Case re-checks the shape
// and the RWX/Bound guarantee so the evidence is explicit.
function deploymentStorage(snapshot) {
  const storage = snapshot.storage;
  assert.ok(storage && typeof storage === 'object' && !Array.isArray(storage),
    'deployment binding has no shared storage identity');
  assert.equal(storage.schema_version, 1, 'shared storage schema is invalid');
  assert.equal(storage.kind, 'nession_issue_storage_observation',
    'shared storage kind is invalid');
  assert.equal(storage.phase, 'Bound', 'shared storage claim is not Bound');
  assert.match(String(storage.claim ?? ''), /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/,
    'shared storage claim name is invalid');
  assert.match(String(storage.claim_uid ?? ''), UUID,
    'shared storage claim UID is invalid');
  assert.match(String(storage.volume_name ?? ''), /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/,
    'shared storage volume name is invalid');
  assert.match(String(storage.volume_uid ?? ''), UUID,
    'shared storage volume UID is invalid');
  assert.ok(Array.isArray(storage.access_modes) && storage.access_modes.includes('ReadWriteMany'),
    'shared storage claim is not ReadWriteMany');
  return storage;
}

// The sampled rollout series for every registered workload. Samples carry the
// Deployment strategy/replica counts and the pods owned by each Deployment, so
// old/new overlap, cold pull, readiness transitions and retained-pod
// continuity are measured from the trusted observer instead of assumed.
function rolloutSamples(snapshot) {
  const rollout = snapshot.rollout;
  assert.ok(rollout && typeof rollout === 'object' && !Array.isArray(rollout),
    'deployment binding has no sampled rollout observation');
  assert.equal(rollout.schema_version, 1, 'rollout observation schema is invalid');
  assert.equal(rollout.kind, 'nession_rollout_observation', 'rollout observation kind is invalid');
  assert.ok(Array.isArray(rollout.samples) && rollout.samples.length > 0,
    'deployment binding has no rollout samples');
  return rollout.samples.map((sample) => {
    assert.ok(sample && typeof sample === 'object' && !Array.isArray(sample),
      'rollout sample is invalid');
    assert.ok(Number.isFinite(Date.parse(sample.at)), 'rollout sample time is invalid');
    assert.ok(Array.isArray(sample.workloads), 'rollout sample workloads are missing');
    const workloads = new Map();
    for (const workload of sample.workloads) {
      assert.ok(workload && typeof workload === 'object', 'rollout workload is invalid');
      assert.ok(CORE_ROLES.includes(workload.role), 'rollout workload role is not registered');
      assert.equal(workloads.has(workload.role), false, 'rollout sample duplicates a role');
      assert.ok(Number.isSafeInteger(workload.generation) && workload.generation > 0,
        workload.role + ' rollout generation is invalid');
      assert.ok(['RollingUpdate', 'Recreate'].includes(workload.strategy?.type),
        workload.role + ' rollout strategy is invalid');
      assert.ok(Array.isArray(workload.pods), workload.role + ' rollout pods are missing');
      const pods = workload.pods.map((pod) => {
        assert.ok(pod && typeof pod === 'object', 'rollout pod is invalid');
        assert.ok(Number.isFinite(Date.parse(pod.created_at)), 'rollout pod creation is invalid');
        assert.equal(typeof pod.ready, 'boolean', 'rollout pod readiness is invalid');
        assert.ok(['Pending', 'Running', 'Succeeded', 'Failed', 'Unknown'].includes(pod.phase),
          'rollout pod phase is invalid');
        assert.ok(pod.digest === null || DIGEST.test(pod.digest), 'rollout pod digest is invalid');
        return pod;
      });
      workloads.set(workload.role, { ...workload, pods });
    }
    assert.deepEqual([...workloads.keys()].sort(), [...CORE_ROLES].sort(),
      'rollout sample does not cover the registered workloads');
    return { at: sample.at, attempt: sample.attempt, workloads };
  });
}

function rolloutWorkload(sample, role) {
  const workload = sample.workloads.get(role);
  assert.ok(workload, 'rollout sample is missing the ' + role + ' workload');
  return workload;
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
    writeFailure(error);
  }
}

// Async form for Cases that execute a real-binary rehearsal in addition to
// the authenticated binding. The stdout contract is identical.
async function runAsync(verify) {
  try {
    const result = await verify();
    process.stdout.write(JSON.stringify({
      status: result.status,
      summary: result.summary,
      evidence: result.evidence ?? [],
    }) + '\n');
  } catch (error) {
    writeFailure(error);
  }
}

function writeFailure(error) {
  process.stdout.write(JSON.stringify({
    status: 'fail',
    summary: String(error && error.message ? error.message : error).slice(-4400),
    evidence: [{ type: 'runtime',
      value: 'the authenticated deployment binding did not satisfy the Case contract' }],
  }) + '\n');
  process.exitCode = 1;
}

module.exports = {
  CORE_ROLES, componentHistory, componentMap, deploymentSnapshot, deploymentStorage,
  identityEvidence, issueDeployment, pending, recordComponents, rolloutSamples,
  rolloutWorkload, run, runAsync,
};
