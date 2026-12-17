#!/usr/bin/env node
// Owner: #1616/#2323. Trusted ingestion of Deploy / Identity receipts into the
// single append-only `acceptance-results` store. This is a main-owned write
// boundary: the source workflow is read-only, and only this ingester may
// persist an attestation. Never trust a receipt's self-asserted verdict alone.
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';

import {
  isDeploymentIdentityEnvironment, isIssueOnlyDeploymentIdentityEnvironment, validateAttestation,
} from './deployment-identity-policy.mjs';
import { validateRunIndex } from './run-record-index-contract.mjs';

export const REPOSITORY = 'BestNathan/nession';
export const WORKFLOW_NAME = 'Deploy / Identity';
export const WORKFLOW_PATH = '.github/workflows/deploy-identity.yml';
export const ARTIFACT_PREFIX = 'nession-deployment-attestation-';
const IDENTITY_RUN_NAME = /^Deploy \/ Identity \(([a-z][a-z0-9-]{0,62})\)$/;
const SHA = /^[0-9a-f]{40}$/;
const HEX64 = /^[0-9a-f]{64}$/;
const ENVIRONMENT = /^[a-z][a-z0-9-]{0,62}$/;

// GitHub exposes the workflow `run-name` as workflow_run.name. The canonical
// Deploy / Identity workflow sets `Deploy / Identity (<environment>)`, while
// older runs carry the bare workflow name. Both are accepted only when the
// name is exact; the environment, when present, is bound to the artifact and
// receipt environment.
export function identityRunEnvironment(runName) {
  const name = String(runName ?? '');
  if (name === WORKFLOW_NAME) return null;
  const match = IDENTITY_RUN_NAME.exec(name);
  if (!match || !isDeploymentIdentityEnvironment(match[1])) {
    fail('unexpected deployment identity workflow name: ' + name);
  }
  return match[1];
}

export function isIdentityWorkflowRunName(runName) {
  const name = String(runName ?? '');
  return name === WORKFLOW_NAME || isDeploymentIdentityEnvironment(IDENTITY_RUN_NAME.exec(name)?.[1]);
}

function fail(message) {
  throw new Error(message);
}

function singleLine(value, label) {
  const text = String(value ?? '').trim();
  if (!text || /[\r\n]/.test(text)) fail(label + ' must be a non-empty single line');
  return text;
}

function positiveInt(value, label) {
  const number = Number(value);
  if (!Number.isSafeInteger(number) || number < 1) fail(label + ' must be a positive integer');
  return number;
}

function sha(value, label) {
  const text = String(value ?? '');
  if (!SHA.test(text)) fail(label + ' must be a 40-character hex SHA');
  return text;
}

function digest(text) {
  return crypto.createHash('sha256').update(text).digest('hex');
}

// Bind the artifact and receipt to GitHub's own workflow_run identity. The
// source workflow only observes; this ingester alone can write the store.
export function sourceRunIdentity(event, repository = REPOSITORY) {
  const run = event?.workflow_run;
  if (!run || !isIdentityWorkflowRunName(run.name)) {
    throw new Error('expected a completed ' + WORKFLOW_NAME + ' workflow_run event');
  }
  const runEnvironment = identityRunEnvironment(run.name);
  if (run.status !== 'completed' || run.conclusion !== 'success') {
    throw new Error('source deployment identity run has no successful terminal conclusion');
  }
  if (run.repository?.full_name !== repository || run.head_repository?.full_name !== repository) {
    throw new Error('source workflow repository mismatch');
  }
  const branch = singleLine(run.head_branch, 'workflow_run.head_branch');
  if (branch !== 'main') throw new Error('deployment identity must be attested from trusted main');
  const definition = singleLine(run.path, 'workflow_run.path');
  const [workflowPath, workflowRef, ...extra] = definition.split('@');
  if (extra.length ||
      ![WORKFLOW_PATH, repository + '/' + WORKFLOW_PATH].includes(workflowPath) ||
      (workflowRef && workflowRef !== 'refs/heads/' + branch)) {
    throw new Error('unexpected source workflow definition path');
  }
  const eventName = singleLine(run.event, 'workflow_run.event');
  if (!['workflow_dispatch', 'workflow_run'].includes(eventName)) {
    throw new Error('deployment identity requires a trusted manual or native release source');
  }
  if (isIssueOnlyDeploymentIdentityEnvironment(runEnvironment) &&
      (eventName !== 'workflow_dispatch' || run.run_attempt !== 1 ||
        run.actor?.id !== 41898282 || run.triggering_actor?.id !== 41898282)) {
    fail('Issue-only Identity source must be the first protected bot dispatch');
  }
  return {
    repository,
    run_id: positiveInt(run.id, 'workflow_run.id'),
    run_attempt: positiveInt(run.run_attempt, 'workflow_run.run_attempt'),
    workflow_id: positiveInt(run.workflow_id, 'workflow_run.workflow_id'),
    event: eventName,
    head_sha: sha(run.head_sha, 'workflow_run.head_sha'),
    head_branch: branch,
    run_environment: runEnvironment,
  };
}

// The optional public preflight is diagnostics from the same authenticated
// dispatch. It is never parsed as a deployment attestation or a Case result.
function validateSourceArtifactDirectories(directories, event) {
  const source = sourceRunIdentity(event);
  const preflight = source.run_environment === 'staging' &&
    source.event === 'workflow_dispatch' && event.workflow_run.actor?.id === 26139217
    ? 'staging-application-preflight-' + source.run_id + '-' + source.run_attempt
    : null;
  if (directories.some(name => !name.startsWith(ARTIFACT_PREFIX) && name !== preflight))
    fail('unexpected source artifact directory');
  if (!directories.some(name => name.startsWith(ARTIFACT_PREFIX)))
    fail('no deployment attestation artifact on the source run');
}

// The artifact name is GitHub-owned metadata, so it is an independent binding
// of the environment that the receipt claims.
export function assertArtifactBoundReceipt(receipt, artifactName, source = null) {
  const item = validateAttestation(receipt);
  const name = singleLine(artifactName, 'artifact name');
  if (!name.startsWith(ARTIFACT_PREFIX)) {
    throw new Error('unexpected deployment attestation artifact: ' + name);
  }
  const environment = name.slice(ARTIFACT_PREFIX.length);
  if (!ENVIRONMENT.test(environment)) fail('artifact name has an invalid environment');
  if (environment !== item.environment_id) {
    throw new Error('artifact environment disagrees with the attestation receipt');
  }
  if (source !== null) {
    assertSourceEnvironment(item, validateVerifiedSource(source));
  }
  return item;
}

function assertSourceEnvironment(item, source) {
  if (source.run_environment && source.run_environment !== item.environment_id) {
    fail('source run-name environment disagrees with the attestation receipt');
  }
  if (isIssueOnlyDeploymentIdentityEnvironment(item.environment_id) &&
      (!item.issue_deployment || source.run_environment !== item.environment_id ||
        source.event !== 'workflow_dispatch' || source.run_attempt !== 1)) {
    fail('Issue-only Identity requires allocation evidence from the exact named source run');
  }
}

function validateVerifiedSource(source, repository = REPOSITORY) {
  if (!source || typeof source !== 'object' || Array.isArray(source)) fail('verified source is missing');
  if (source.repository !== repository) fail('verified source repository mismatch');
  const event = singleLine(source.event, 'verified source event');
  if (!['workflow_dispatch', 'workflow_run'].includes(event)) {
    fail('verified source event must be trusted workflow_dispatch or workflow_run');
  }
  const branch = singleLine(source.head_branch, 'verified source branch');
  if (branch !== 'main') fail('verified source branch must be main');
  let runEnvironment = null;
  if (source.run_environment !== undefined && source.run_environment !== null) {
    if (!isDeploymentIdentityEnvironment(source.run_environment)) {
      fail('verified source run environment is invalid');
    }
    runEnvironment = source.run_environment;
  }
  return {
    repository,
    run_id: positiveInt(source.run_id, 'verified source run_id'),
    run_attempt: positiveInt(source.run_attempt, 'verified source run_attempt'),
    workflow_id: positiveInt(source.workflow_id, 'verified source workflow_id'),
    event,
    head_sha: sha(source.head_sha, 'verified source head_sha'),
    head_branch: branch,
    ...(runEnvironment ? { run_environment: runEnvironment } : {}),
  };
}

// Stable execution identity: the attested deployment plus the exact source
// run that observed it. A replay with the same bytes is idempotent; any
// changed field produces a different identity and a collision is rejected.
export function executionIdentity(item, source) {
  return digest(JSON.stringify({
    environment_id: item.environment_id,
    namespace: item.namespace,
    cluster_context: item.cluster_context,
    gitops_revision: item.gitops_revision,
    observed_at: item.observed_at,
    source_sha: item.source_sha,
    images: item.images.map((image) => ({
      role: image.role, repository: image.repository, tag: image.tag, digest: image.digest,
    })),
    workloads: item.workloads.map((workload) => ({
      role: workload.role, name: workload.name, uid: workload.uid,
      generation: workload.generation, observed_generation: workload.observed_generation,
      image_id: workload.image_id,
    })),
    source_run_id: source.run_id,
    source_run_attempt: source.run_attempt,
    ...(source.run_environment ? { source_run_environment: source.run_environment } : {}),
    // A versioned four-role receipt binds its role contract and trusted build
    // source as part of the immutable execution identity. Legacy three-role
    // records omit both fields and keep their historical execution IDs.
    ...(item.role_contract ? { role_contract: item.role_contract } : {}),
    ...(item.build ? { build: item.build } : {}),
    // A role-selective receipt additionally binds each role's authenticated
    // source/artifact identity. Legacy and uniform receipts omit the field and
    // keep their historical execution IDs.
    ...(item.components ? { components: item.components } : {}),
    // Keep legacy execution IDs byte-identical; only new observation-bearing
    // attestation runs extend the trusted immutable identity.
    ...(item.remote_observation ? { remote_observation: item.remote_observation } : {}),
    ...(item.issue_deployment ? { issue_deployment: item.issue_deployment } : {}),
    // The managed Issue lane's measured storage identity and rollout series
    // are part of the immutable execution identity once present; legacy and
    // uniform receipts omit both and keep their historical execution IDs.
    ...(item.storage ? { storage: item.storage } : {}),
    ...(item.rollout_observation ? { rollout_observation: item.rollout_observation } : {}),
  }));
}

export function recordPath(item, source) {
  const date = String(item.observed_at ?? '').slice(0, 10);
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) fail('attestation requires an ISO observed_at');
  return [
    'runs',
    date,
    source.run_id + '-' + source.run_attempt,
    'deployment',
    item.environment_id + '.json',
  ].join('/');
}

export function indexPath(item, source) {
  return 'indexes/by-sha/' + item.source_sha + '/deployment/' +
    source.run_id + '-' + source.run_attempt + '-' + item.environment_id + '.json';
}

export function enrichReceipt(receipt, { source, workflowUrl, recordPath: durablePath }) {
  const item = validateAttestation(receipt);
  const verified = validateVerifiedSource(source);
  assertSourceEnvironment(item, verified);
  const path = singleLine(durablePath, 'record path');
  if (path !== recordPath(item, verified)) fail('record path differs from the canonical path');
  return {
    ...item,
    execution_id: executionIdentity(item, verified),
    provenance: {
      verified_source: verified,
      workflow_url: singleLine(workflowUrl, 'workflow_url'),
      record_path: path,
      source_record_sha256: digest(JSON.stringify(item)),
    },
  };
}

export function validateStoredRecord(record) {
  const item = validateAttestation(record);
  const provenance = record?.provenance;
  if (!provenance || typeof provenance !== 'object') fail('stored record provenance is missing');
  const source = validateVerifiedSource(provenance.verified_source);
  assertSourceEnvironment(item, source);
  singleLine(provenance.workflow_url, 'workflow_url');
  const path = singleLine(provenance.record_path, 'record path');
  if (path !== recordPath(item, source)) fail('stored record path differs from the canonical path');
  const execution = String(record.execution_id ?? '');
  if (!HEX64.test(execution)) fail('stored record execution_id is invalid');
  if (execution !== executionIdentity(item, source)) {
    fail('stored record execution_id does not match canonical deployment identity');
  }
  if (provenance.source_record_sha256 !== digest(JSON.stringify(item))) {
    fail('stored record source digest disagrees with the attestation');
  }
  return { item, source, execution_id: execution, record_path: path };
}

export function indexRecord(record) {
  const { item, source, execution_id: execution, record_path: path } = validateStoredRecord(record);
  return {
    schema_version: 1,
    mode: 'deployment',
    source: {
      repository: source.repository,
      run_id: source.run_id,
      run_attempt: source.run_attempt,
      workflow_id: source.workflow_id,
      head_sha: source.head_sha,
      head_branch: source.head_branch,
    },
    target_sha: item.source_sha,
    environment_id: item.environment_id,
    gitops_revision: item.gitops_revision,
    ...(item.remote_observation ? { remote_profile: 'remote-staging' } : {}),
    record: path,
    execution_id: execution,
  };
}

const RECEIPT_FIXTURE = {
  schema_version: 1,
  kind: 'nession_deployment_attestation',
  status: 'Attested',
  environment_id: 'staging-01',
  namespace: 'nession-staging-01',
  cluster_context: 'ci',
  gitops_revision: 'b'.repeat(40),
  observed_at: '2026-10-25T01:00:00Z',
  source_sha: 'abcdef1' + 'a'.repeat(33),
  images: [
    { role: 'agent', repository: 'ghcr.io/bestnathan/nession', declared_repository: 'ghcr.io/bestnathan/nession', tag: 'agent-abcdef1', digest: 'sha256:' + '1'.repeat(64) },
    { role: 'server', repository: 'ghcr.io/bestnathan/nession', declared_repository: 'ghcr.io/bestnathan/nession', tag: 'server-abcdef1', digest: 'sha256:' + '2'.repeat(64) },
    { role: 'ui', repository: 'ghcr.io/bestnathan/nession', declared_repository: 'ghcr.io/bestnathan/nession', tag: 'ui-abcdef1', digest: 'sha256:' + '3'.repeat(64) },
  ],
  workloads: ['agent', 'server', 'ui'].map((role, index) => ({
    role,
    name: 'nession-' + role,
    namespace: 'nession-staging-01',
    uid: 'uid-' + role,
    generation: 3,
    observed_generation: 3,
    ready: true,
    image: 'ghcr.io/bestnathan/nession:' + role + '-abcdef1',
    image_id: 'ghcr.io/bestnathan/nession@sha256:' + String(index + 1).repeat(64),
    digest: 'sha256:' + String(index + 1).repeat(64),
  })),
};

const FOUR_ROLE_FIXTURE = {
  schema_version: 2,
  kind: 'nession_deployment_attestation',
  status: 'Attested',
  environment_id: 'staging',
  namespace: 'nession',
  cluster_context: 'ci',
  gitops_revision: 'b'.repeat(40),
  observed_at: '2026-10-25T01:00:00Z',
  source_sha: 'abcdef1' + 'a'.repeat(33),
  role_contract: {
    schema_version: 1,
    roles: ['agent', 'server', 'ui', 'mcp'],
    overlays: [
      'environments/staging/nession/kustomization.yaml',
      'environments/staging/mcp/kustomization.yaml',
      'environments/staging/mcp/deployment.yaml',
    ],
  },
  build: {
    schema_version: 1,
    kind: 'nession_staging_build_source',
    repository: REPOSITORY,
    run_id: 46442568175,
    run_attempt: 1,
    workflow_id: 42,
    event: 'push',
    head_branch: 'staging',
    head_sha: 'abcdef1' + 'a'.repeat(33),
    path: '.github/workflows/release-staging.yml',
    artifact_id: 123456,
    artifact_name: 'nession-build-provenance',
    artifact_digest: 'sha256:' + 'e'.repeat(64),
    provenance_sha256: 'f'.repeat(64),
  },
  images: ['agent', 'server', 'ui', 'mcp'].map((role, index) => ({
    role,
    repository: 'ghcr.io/bestnathan/nession',
    declared_repository: 'ghcr.io/bestnathan/nession',
    tag: role + '-abcdef1',
    digest: 'sha256:' + String(index + 1).repeat(64),
  })),
  workloads: ['agent', 'server', 'ui', 'mcp'].map((role, index) => ({
    role,
    name: role === 'mcp' ? 'nession-mcp-staging' : 'nession-' + role + '-staging',
    namespace: 'nession',
    uid: 'uid-' + role,
    generation: 3,
    observed_generation: 3,
    ready: true,
    image: 'ghcr.io/bestnathan/nession:' + role + '-abcdef1',
    image_id: 'ghcr.io/bestnathan/nession@sha256:' + String(index + 1).repeat(64),
    digest: 'sha256:' + String(index + 1).repeat(64),
  })),
};

function eventFixture(overrides = {}) {
  return {
    workflow_run: {
      name: WORKFLOW_NAME,
      status: 'completed',
      conclusion: 'success',
      event: 'workflow_dispatch',
      head_branch: 'main',
      head_sha: 'c'.repeat(40),
      path: WORKFLOW_PATH,
      id: 40118354470,
      run_attempt: 1,
      workflow_id: 4242,
      repository: { full_name: REPOSITORY },
      head_repository: { full_name: REPOSITORY },
      html_url: 'https://github.com/' + REPOSITORY + '/actions/runs/40118354470',
      ...overrides,
    },
  };
}

function selfTest() {
  const artifact = ARTIFACT_PREFIX + 'staging-01';
  const source = sourceRunIdentity(eventFixture());
  assert.equal(source.run_id, 40118354470);
  assert.equal(source.head_branch, 'main');
  assert.throws(() => sourceRunIdentity(eventFixture({ name: 'E2E / Tests' })), /expected a completed/);
  assert.throws(() => sourceRunIdentity(eventFixture({ conclusion: 'failure' })), /successful terminal/);
  assert.equal(sourceRunIdentity(eventFixture({ event: 'workflow_run' })).event,
    'workflow_run');
  assert.throws(() => sourceRunIdentity(eventFixture({ event: 'push' })),
    /trusted manual or native release source/);
  assert.throws(() => sourceRunIdentity(eventFixture({ head_branch: 'staging' })), /trusted main/);
  assert.throws(() => sourceRunIdentity(eventFixture({ path: '.github/workflows/other.yml' })),
    /definition path/);
  assert.throws(() => sourceRunIdentity(eventFixture({ run_attempt: 0 })), /run_attempt/);
  assert.throws(() => sourceRunIdentity(eventFixture({
    repository: { full_name: 'other/repo' },
  })), /repository mismatch/);

  const item = assertArtifactBoundReceipt(RECEIPT_FIXTURE, artifact);
  assert.equal(item.environment_id, 'staging-01');
  assert.throws(() => assertArtifactBoundReceipt(RECEIPT_FIXTURE, 'unknown-artifact'),
    /unexpected deployment attestation artifact/);
  assert.throws(() => assertArtifactBoundReceipt(
    { ...RECEIPT_FIXTURE, environment_id: 'staging' }, artifact),
  /artifact environment disagrees/);
  assert.throws(() => assertArtifactBoundReceipt(
    { ...RECEIPT_FIXTURE, workloads: RECEIPT_FIXTURE.workloads.slice(0, 2) }, artifact),
  /missing the ui workload/);

  const path = recordPath(item, source);
  assert.equal(path, 'runs/2026-10-25/40118354470-1/deployment/staging-01.json');
  assert.equal(indexPath(item, source),
    'indexes/by-sha/' + item.source_sha + '/deployment/40118354470-1-staging-01.json');

  const enriched = enrichReceipt(RECEIPT_FIXTURE, {
    source,
    workflowUrl: 'https://github.com/' + REPOSITORY + '/actions/runs/40118354470',
    recordPath: path,
  });
  assert.match(enriched.execution_id, HEX64);
  const stored = validateStoredRecord(enriched);
  assert.equal(stored.record_path, path);
  assert.throws(() => enrichReceipt(RECEIPT_FIXTURE, {
    source, workflowUrl: 'https://example.com/run', recordPath: 'runs/forged.json',
  }), /record path differs/);

  const index = indexRecord(enriched);
  assert.equal(validateRunIndex(index).mode, 'deployment');
  assert.equal(index.target_sha, item.source_sha);
  assert.equal(index.environment_id, 'staging-01');
  assert.equal(index.source.head_sha, 'c'.repeat(40));
  assert.notEqual(index.target_sha, index.source.head_sha);
  assert.throws(() => validateStoredRecord({ ...enriched, execution_id: 'd'.repeat(64) }),
    /execution_id does not match/);
  assert.throws(() => validateStoredRecord({
    ...enriched,
    provenance: { ...enriched.provenance, verified_source: { ...source, run_id: 1 } },
  }), /execution_id does not match|canonical path/);
  assert.throws(() => validateStoredRecord({
    ...enriched,
    provenance: { ...enriched.provenance, source_record_sha256: 'e'.repeat(64) },
  }), /source digest disagrees/);

  // A versioned Staging receipt binds all four roles, both GitOps overlays and
  // the trusted build source in the same immutable execution identity.
  const stagingEvent = eventFixture({name: 'Deploy / Identity (staging)', actor: {id: 26139217}});
  const stagingSource = sourceRunIdentity(stagingEvent);
  const preflight = 'staging-application-preflight-' + stagingSource.run_id + '-' + stagingSource.run_attempt;
  const stagingArtifact = ARTIFACT_PREFIX + 'staging';
  validateSourceArtifactDirectories([stagingArtifact], stagingEvent);
  validateSourceArtifactDirectories([stagingArtifact, preflight], stagingEvent);
  assert.throws(() => validateSourceArtifactDirectories([preflight], stagingEvent), /no deployment attestation/);
  assert.throws(() => validateSourceArtifactDirectories([stagingArtifact, preflight + '0'], stagingEvent),
    /unexpected source artifact directory/);
  assert.throws(() => validateSourceArtifactDirectories([stagingArtifact, preflight, 'unrecognized'], stagingEvent),
    /unexpected source artifact directory/);
  assert.throws(() => validateSourceArtifactDirectories([stagingArtifact, preflight], eventFixture()),
    /unexpected source artifact directory/);

  const fourArtifact = ARTIFACT_PREFIX + 'staging';
  const fourItem = assertArtifactBoundReceipt(FOUR_ROLE_FIXTURE, fourArtifact);
  assert.deepEqual(fourItem.role_contract.roles, ['agent', 'server', 'ui', 'mcp']);
  assert.equal(fourItem.workloads.length, 4);
  const fourPath = recordPath(fourItem, source);
  assert.equal(fourPath, 'runs/2026-10-25/40118354470-1/deployment/staging.json');
  const fourEnriched = enrichReceipt(FOUR_ROLE_FIXTURE, {
    source,
    workflowUrl: 'https://github.com/' + REPOSITORY + '/actions/runs/40118354470',
    recordPath: fourPath,
  });
  const fourStored = validateStoredRecord(fourEnriched);
  assert.equal(fourStored.item.role_contract.roles.length, 4);
  const fourIndex = indexRecord(fourEnriched);
  assert.equal(validateRunIndex(fourIndex).environment_id, 'staging');
  assert.equal(fourIndex.target_sha, fourItem.source_sha);
  assert.notEqual(fourEnriched.execution_id, enriched.execution_id,
    'four-role and legacy three-role receipts must not share an execution ID');
  // #5169: a role-selective receipt binds every role's authenticated component
  // and the updated/retained selection into the immutable identity.
  const components = fourItem.workloads.map((workload) => ({
    role: workload.role, source_sha: fourItem.source_sha,
    build_config_digest: 'f'.repeat(64), artifact_id: 900,
    retained: workload.role !== 'server', build: fourItem.build,
  }));
  const componentIdentity = executionIdentity({ ...fourItem, components }, source);
  assert.notEqual(componentIdentity, executionIdentity(fourItem, source));
  assert.notEqual(componentIdentity, executionIdentity({
    ...fourItem,
    components: components.map((component) => ({ ...component, retained: true })),
  }, source), 'retained/updated selection is part of the identity');
  // #5169: the managed-lane storage identity and sampled rollout are immutable
  // execution facts; changing either produces a different identity.
  const storageEvidence = {
    schema_version: 1, kind: 'nession_issue_storage_observation',
    environment_id: 'staging-01', namespace: 'nession',
    claim: 'nession-server-data-staging',
    claim_uid: '1db5c367-f619-4795-b7d8-70230c39c4f7',
    volume_name: 'nession-nfs-staging-server',
    volume_uid: '5bb28700-da22-4469-90d7-e304acd2e09e',
    phase: 'Bound', access_modes: ['ReadWriteMany'],
  };
  const rolloutEvidence = {
    schema_version: 1, kind: 'nession_rollout_observation',
    environment_id: 'staging-01', namespace: 'nession',
    source_sha: fourItem.source_sha, gitops_revision: fourItem.gitops_revision, samples: [],
  };
  const evidencedIdentity = executionIdentity({
    ...fourItem, components, storage: storageEvidence, rollout_observation: rolloutEvidence,
  }, source);
  assert.notEqual(evidencedIdentity, componentIdentity);
  assert.notEqual(evidencedIdentity, executionIdentity({
    ...fourItem, components,
    storage: { ...storageEvidence, claim_uid: '00000000-0000-4000-8000-000000000000' },
    rollout_observation: rolloutEvidence,
  }, source), 'the measured storage identity is part of the identity');
  const changedContract = structuredClone(fourEnriched);
  changedContract.role_contract.roles = ['agent', 'server', 'ui'];
  assert.throws(() => validateStoredRecord(changedContract),
    /role contract does not match|execution_id does not match|missing the mcp/);
  const changedBuild = structuredClone(fourEnriched);
  changedBuild.build.provenance_sha256 = '0'.repeat(64);
  assert.throws(() => validateStoredRecord(changedBuild),
    /execution_id does not match|source digest disagrees/);
  assert.throws(() => assertArtifactBoundReceipt(FOUR_ROLE_FIXTURE, ARTIFACT_PREFIX + 'staging-01'),
    /artifact environment disagrees/);
  assert.throws(() => assertArtifactBoundReceipt({
    ...FOUR_ROLE_FIXTURE,
    images: FOUR_ROLE_FIXTURE.images.slice(0, 3),
  }, fourArtifact), /missing the mcp image/);

  // #4798: GitHub exposes the workflow run-name as workflow_run.name. The
  // exact environment run-name is accepted and bound to the receipt, while an
  // invalid or cross-lane name never becomes a legacy bare-name success.
  const stagedEvent = eventFixture({ name: 'Deploy / Identity (staging)' });
  const stagedSource = sourceRunIdentity(stagedEvent);
  assert.equal(stagedSource.run_environment, 'staging');
  assert.equal(isIdentityWorkflowRunName('Deploy / Identity'), true);
  assert.equal(isIdentityWorkflowRunName('Deploy / Identity (staging)'), true);
  assert.equal(isIdentityWorkflowRunName('Deploy / Identity (staging-01)'), true);
  assert.equal(isIdentityWorkflowRunName('Deploy / Identity (staging) extra'), false);
  assert.equal(isIdentityWorkflowRunName('Deploy / Identity (production)'), false);
  assert.throws(() => sourceRunIdentity(eventFixture({ name: 'Deploy / Identity (production)' })),
    /expected a completed/);
  assert.equal(sourceRunIdentity(eventFixture({ name: 'Deploy / Identity (staging-01)' })).run_environment,
    'staging-01');
  const staging01Source = sourceRunIdentity(
    eventFixture({ name: 'Deploy / Identity (staging-01)' }));
  assert.throws(() => assertArtifactBoundReceipt(FOUR_ROLE_FIXTURE, fourArtifact,
    staging01Source), /run-name environment disagrees/);
  assert.throws(() => enrichReceipt(FOUR_ROLE_FIXTURE, {
    source: staging01Source,
    workflowUrl: 'https://github.com/' + REPOSITORY + '/actions/runs/40118354470',
    recordPath: fourPath,
  }), /run-name environment disagrees/);
  const stagedEnriched = enrichReceipt(FOUR_ROLE_FIXTURE, {
    source: stagedSource,
    workflowUrl: 'https://github.com/' + REPOSITORY + '/actions/runs/40118354470',
    recordPath: fourPath,
  });
  assert.equal(validateStoredRecord(stagedEnriched).source.run_environment, 'staging');
  assert.notEqual(stagedEnriched.execution_id, fourEnriched.execution_id,
    'run-name environment is part of the immutable source identity');
  assert.throws(() => validateStoredRecord({
    ...stagedEnriched,
    provenance: {
      ...stagedEnriched.provenance,
      verified_source: {
        ...stagedEnriched.provenance.verified_source,
        run_environment: 'staging-01',
      },
    },
  }), /execution_id does not match|run-name environment/);


  // The remote observation is part of the SAME authenticated, immutable
  // deployment record. Older records retain their historical execution IDs;
  // a copied/tampered sample cannot silently gain independent authority.
  const observed = validateAttestation(RECEIPT_FIXTURE);
  const samples = [100, 1100].map((offset_ms, index) => ({
    at: '2026-10-25T01:00:0' + (index + 1) + '.000Z',
    offset_ms,
    workloads: observed.workloads.map((w) => ({
      role: w.role, uid: w.uid, generation: w.generation,
      observed_generation: w.observed_generation, digest: w.digest, ready: true,
    })),
  }));
  const remote_observation = {
    schema_version: 1, kind: 'nession_remote_staging_observation',
    profile: 'remote-staging', status: 'Observed', evaluation: null,
    environment_id: observed.environment_id, source_sha: observed.source_sha,
    gitops_revision: observed.gitops_revision,
    attestation_observed_at: observed.observed_at, samples,
  };
  const remoteEnriched = enrichReceipt({ ...RECEIPT_FIXTURE, remote_observation }, {
    source,
    workflowUrl: 'https://github.com/' + REPOSITORY + '/actions/runs/40118354470',
    recordPath: path,
  });
  assert.equal(validateStoredRecord(remoteEnriched).item.remote_observation.samples.length, 2);
  assert.notEqual(remoteEnriched.execution_id, enriched.execution_id);
  const remoteIndex = indexRecord(remoteEnriched);
  assert.equal(validateRunIndex(remoteIndex).mode, 'deployment');
  assert.equal(remoteIndex.remote_profile, 'remote-staging');
  assert.equal(remoteIndex.target_sha, observed.source_sha);
  assert.throws(() => validateStoredRecord({ ...remoteEnriched, remote_observation: {
    ...remoteEnriched.remote_observation, samples: [
      remoteEnriched.remote_observation.samples[0],
      { ...remoteEnriched.remote_observation.samples[1], offset_ms: 1099 },
    ],
  } }), /execution_id does not match|source digest disagrees/);
  assert.throws(() => enrichReceipt({ ...RECEIPT_FIXTURE,
    remote_observation: { ...remote_observation, evaluation: 'Pass' },
  }, { source, workflowUrl: 'https://github.com/' + REPOSITORY +
    '/actions/runs/40118354470', recordPath: path }), /observation-only/);
  assert.throws(() => validateStoredRecord({ ...remoteEnriched, provenance: {
    ...remoteEnriched.provenance, verified_source: { ...source, run_attempt: 2 },
  } }), /canonical path|execution_id does not match/);
  assert.ok(!JSON.stringify(remoteEnriched.remote_observation).includes('ghcr.io'),
    'remote-staging samples must contain no registry/private URLs');
  assert.equal(validateStoredRecord(enriched).item.remote_observation, undefined,
    'old deployment receipts remain valid');

  console.log('deployment attestation ingest: source, artifact and store bindings passed');
}

function readJson(path, label) {
  try {
    return JSON.parse(fs.readFileSync(path, 'utf8'));
  } catch (error) {
    fail(label + ' is unreadable or invalid JSON: ' + error.message);
  }
}

function main() {
  const command = process.argv[2];
  if (command === 'self-test') return selfTest();
  if (command === 'verify-source') {
    const verified = sourceRunIdentity(readJson(process.argv[3], 'event'));
    process.stdout.write(JSON.stringify(verified) + '\n');
    return;
  }
  if (command === 'verify-artifacts') {
    const directories = fs.readdirSync(process.argv[3], {withFileTypes: true})
      .filter(entry => entry.isDirectory()).map(entry => entry.name);
    validateSourceArtifactDirectories(directories, readJson(process.argv[4], 'event'));
    return;
  }
  if (command === 'validate') {
    const record = validateStoredRecord(readJson(process.argv[3], 'record'));
    process.stdout.write(JSON.stringify(record) + '\n');
    return;
  }
  if (command === 'attest') {
    const receipt = readJson(process.argv[3], 'receipt');
    const source = sourceRunIdentity(readJson(process.argv[5] || process.env.GITHUB_EVENT_PATH, 'event'));
    const item = assertArtifactBoundReceipt(receipt, process.argv[4], source);
    process.stdout.write(recordPath(item, source) + '\n');
    return;
  }
  if (command === 'enrich') {
    const receipt = readJson(process.argv[3], 'receipt');
    const artifact = process.argv[4];
    const output = process.argv[5];
    const workflowUrl = process.argv[6];
    const durablePath = process.argv[7];
    const event = readJson(process.argv[8] || process.env.GITHUB_EVENT_PATH, 'event');
    const source = sourceRunIdentity(event);
    assertArtifactBoundReceipt(receipt, artifact, source);
    const enriched = enrichReceipt(receipt, { source, workflowUrl, recordPath: durablePath });
    fs.writeFileSync(output, JSON.stringify(enriched, null, 2) + '\n');
    return;
  }
  if (command === 'index') {
    const record = readJson(process.argv[3], 'record');
    const output = process.argv[4];
    if (!output) fail('index RECORD OUTPUT required');
    const entry = indexRecord(record);
    fs.writeFileSync(output, JSON.stringify(entry, null, 2) + '\n');
    process.stdout.write(indexPath(validateStoredRecord(record).item, validateStoredRecord(record).source) + '\n');
    return;
  }
  fail('usage: node scripts/deployment-attestation-ingest.mjs <self-test|verify-source EVENT|verify-artifacts DIRECTORY EVENT|validate FILE|attest RECEIPT ARTIFACT EVENT|enrich RECEIPT ARTIFACT OUT WORKFLOW_URL RECORD_PATH EVENT|index RECORD OUTPUT>');
}

if (import.meta.url === 'file://' + process.argv[1]) {
  try {
    main();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
