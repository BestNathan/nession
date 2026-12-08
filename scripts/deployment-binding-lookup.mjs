#!/usr/bin/env node
// Owner: #2323 SC-04. Select the trusted deployment binding for an Acceptance
// run from the append-only store records. The caller must supply the actual
// records read from acceptance-results; this module never trusts a path or a
// receipt by itself.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

import { artifactName, buildIdentity, snapshotTag } from './ci/snapshot-provenance.mjs';
import { declaredImage, environmentOverlayPath, snapshotEnvironmentOverlayPath } from './deployment-identity-policy.mjs';
import { enrichReceipt, validateStoredRecord } from './deployment-attestation-ingest.mjs';
import { SHARED_RWX_STAGING_01 } from './development-environment-topology.mjs';

const SHA = /^[0-9a-f]{40}$/;
const ENVIRONMENT = /^[a-z][a-z0-9-]{0,62}$/;
const RECORD_PATH = /^runs\/\d{4}-\d{2}-\d{2}\/\d+-\d+\/deployment\/[a-z][a-z0-9-]{0,62}\.json$/;

function fail(message) {
  throw new Error(message);
}

// Choose the newest authenticated attestation for exactly one environment and
// source SHA. A stale deployment (different SHA) or a tie between two distinct
// executions is not a trustworthy binding.

function issueDeploymentOf(candidate) {
  return {
    ...candidate.item.issue_deployment,
    execution_id: candidate.execution_id,
    observed_at: candidate.item.observed_at,
    run_id: candidate.source.run_id,
    run_attempt: candidate.source.run_attempt,
  };
}

function previousIssueDeployment(chosen, candidates) {
  const issue = chosen.item.issue_deployment;
  const earlier = candidates.filter(candidate => candidate.overlay === chosen.overlay &&
    candidate.observedAt < chosen.observedAt && candidate.item.source_sha !== chosen.item.source_sha &&
    candidate.item.issue_deployment?.issue_number === issue.issue_number &&
    candidate.item.issue_deployment.allocation_id === issue.allocation_id &&
    candidate.item.issue_deployment.request_id !== issue.request_id);
  if (!earlier.length) return {};
  return { previous_issue_deployment: issueDeploymentOf(newestDeploymentCandidate(issue.environment_id, earlier)) };
}

function priorIssueAllocation(chosen, candidates) {
  const issue = chosen.item.issue_deployment;
  const earlier = candidates.filter(candidate => candidate.overlay === chosen.overlay &&
    candidate.observedAt < chosen.observedAt && candidate.item.issue_deployment &&
    candidate.item.issue_deployment.issue_number !== issue.issue_number &&
    candidate.item.issue_deployment.allocation_id !== issue.allocation_id);
  return earlier.length ? issueDeploymentOf(newestDeploymentCandidate(issue.environment_id, earlier)) : undefined;
}

function bindingOf(chosen, candidates = []) {
  return {
    environment_id: chosen.item.environment_id,
    attested: true,
    attestation_execution_id: chosen.execution_id,
    identity_schema: chosen.item.schema_version,
    roles: chosen.item.role_contract?.roles ?? ['agent', 'server', 'ui'],
    gitops_revision: chosen.item.gitops_revision,
    image_digests: Object.fromEntries(
      chosen.item.images.map((image) => [image.role, image.pinned_digest ?? image.digest])),
    ...(chosen.item.issue_deployment ? { prior_issue_allocation: priorIssueAllocation(chosen, candidates) } : {}),
    ...(chosen.item.build?.kind === 'nession_snapshot_build_source' ? {
      snapshot: {
        producer: { ...chosen.item.build },
        observed_workloads: chosen.item.workloads.map(({ role, uid, ready, generation, observed_generation, digest }) =>
          ({ role, uid, ready, generation, observed_generation, digest })),
        remote_samples: chosen.item.remote_observation?.samples?.length ?? 0,
        ...(chosen.item.issue_deployment ? {
          issue_deployment: issueDeploymentOf(chosen),
          ...previousIssueDeployment(chosen, candidates),
        } : {}),
      },
    } : {}),
    source_sha: chosen.item.source_sha,
    attestation_path: chosen.path,
  };
}

function candidatesForEnvironment(environmentId, records) {
  const environment = String(environmentId ?? '');
  if (!ENVIRONMENT.test(environment)) fail('invalid deployment environment');
  if (!Array.isArray(records)) fail('deployment records must be an array');
  const candidates = [];
  for (const entry of records) {
    if (!entry || typeof entry !== 'object' || Array.isArray(entry)) {
      fail('deployment record entry must be an object');
    }
    const path = String(entry.path ?? '');
    if (!RECORD_PATH.test(path)) fail('unsafe deployment record path: ' + path);
    const stored = validateStoredRecord(entry.record);
    if (stored.record_path !== path) fail('deployment record path disagrees with the trusted store');
    if (stored.item.environment_id !== environment) continue;
    const observedAt = Date.parse(stored.item.observed_at);
    if (!Number.isFinite(observedAt)) fail('deployment record has an invalid observation timestamp');
    const overlay = stored.item.role_contract?.overlays[0] ?? environmentOverlayPath(environment);
    candidates.push({ path, ...stored, observedAt, overlay });
  }
  return candidates;
}

function newestDeploymentCandidate(environment, candidates) {
  if (!candidates.length) fail('no deployment attestation exists for environment ' + environment);
  const newest = Math.max(...candidates.map((candidate) => candidate.observedAt));
  const top = candidates.filter((candidate) => candidate.observedAt === newest);
  if (new Set(top.map((candidate) => candidate.execution_id)).size !== 1) {
    fail('ambiguous deployment attestation at the newest observation timestamp');
  }
  return top[0];
}

function exactDeploymentCandidate(environment, sourceSha, candidates) {
  if (!SHA.test(String(sourceSha ?? ''))) fail('source SHA must be a 40-character hex SHA');
  if (!candidates.length) fail('no deployment attestation exists for environment ' + environment);
  const exact = candidates.filter(candidate => candidate.item.source_sha === sourceSha);
  if (!exact.length) {
    const deployed = [...new Set(candidates.map(candidate => candidate.item.source_sha))];
    fail('deployment attestation for environment ' + environment +
      ' does not match the requested source SHA (deployed: ' + deployed.join(', ') + ')');
  }
  if (new Set(exact.map(candidate => candidate.overlay)).size !== 1) {
    fail('ambiguous deployment topology for the requested environment and source SHA');
  }
  return newestDeploymentCandidate(environment, exact);
}

// The Staging scheduler reads desired state from the legacy overlay.
export function latestDeploymentBinding({ environmentId, records }) {
  const candidates = candidatesForEnvironment(environmentId, records);
  const overlay = environmentOverlayPath(environmentId);
  return bindingOf(newestDeploymentCandidate(environmentId,
    candidates.filter(candidate => candidate.overlay === overlay)));
}

export function selectDeploymentBinding({ environmentId, sourceSha, records }) {
  const candidates = candidatesForEnvironment(environmentId, records);
  return bindingOf(exactDeploymentCandidate(environmentId, sourceSha, candidates), candidates);
}

// A newly dispatched deployed Case observes the selected overlay's current
// authenticated source. Legacy readbacks do not supersede the isolated lane.
export function selectFreshDeploymentBinding({ environmentId, sourceSha, records }) {
  const candidates = candidatesForEnvironment(environmentId, records);
  const selected = exactDeploymentCandidate(environmentId, sourceSha, candidates);
  const latest = newestDeploymentCandidate(environmentId,
    candidates.filter(candidate => candidate.overlay === selected.overlay));
  if (latest.item.source_sha !== sourceSha) {
    fail('deployment attestation for environment ' + environmentId +
      ' is stale: lane latest is ' + latest.item.source_sha +
      ', requested ' + sourceSha);
  }
  return bindingOf(selected, candidates);
}

const RECEIPT = {
  schema_version: 1,
  kind: 'nession_deployment_attestation',
  status: 'Attested',
  environment_id: 'staging-01',
  namespace: 'nession-staging-01',
  cluster_context: 'ci',
  gitops_revision: 'b'.repeat(40),
  observed_at: '2026-10-25T01:00:00Z',
  source_sha: 'a'.repeat(40),
  images: [
    { role: 'agent', declared_repository: 'ghcr.io/bestnathan/nession', repository: 'ghcr.io/bestnathan/nession', tag: 'agent-aaaaaaa', digest: 'sha256:' + '1'.repeat(64) },
    { role: 'server', declared_repository: 'ghcr.io/bestnathan/nession', repository: 'ghcr.io/bestnathan/nession', tag: 'server-aaaaaaa', digest: 'sha256:' + '2'.repeat(64) },
    { role: 'ui', declared_repository: 'ghcr.io/bestnathan/nession', repository: 'ghcr.io/bestnathan/nession', tag: 'ui-aaaaaaa', digest: 'sha256:' + '3'.repeat(64) },
  ],
  workloads: ['agent', 'server', 'ui'].map((role, index) => ({
    role,
    name: 'nession-' + role,
    namespace: 'nession-staging-01',
    uid: 'uid-' + role,
    generation: 3,
    observed_generation: 3,
    ready: true,
    image: 'ghcr.io/bestnathan/nession:' + role + '-aaaaaaa',
    image_id: 'ghcr.io/bestnathan/nession@sha256:' + String(index + 1).repeat(64),
    declared_repository: 'ghcr.io/bestnathan/nession',
    repository: 'ghcr.io/bestnathan/nession',
    digest: 'sha256:' + String(index + 1).repeat(64),
  })),
};

function storedRecord({ runId = 100, observedAt = '2026-10-25T01:00:00Z', sourceSha = 'a'.repeat(40), environment = 'staging-01' } = {}) {
  // Build the enriched record exactly as the trusted ingester would.
  const item = {
    ...RECEIPT,
    environment_id: environment,
    observed_at: observedAt,
    source_sha: sourceSha,
  };
  const source = {
    repository: 'BestNathan/nession',
    run_id: runId,
    run_attempt: 1,
    workflow_id: 42,
    event: 'workflow_dispatch',
    head_sha: 'c'.repeat(40),
    head_branch: 'main',
  };
  return enrichReceipt(item, {
    source,
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/' + runId,
    recordPath: 'runs/2026-10-25/' + runId + '-1/deployment/' + environment + '.json',
  });
}

function storedFourRoleRecord({ runId = 300, sourceSha = 'a'.repeat(40) } = {}) {
  const roles = ['agent', 'server', 'ui', 'mcp'];
  const item = {
    schema_version: 2,
    kind: 'nession_deployment_attestation',
    status: 'Attested',
    environment_id: 'staging',
    namespace: 'nession',
    cluster_context: 'ci',
    gitops_revision: 'b'.repeat(40),
    observed_at: '2026-10-25T01:00:00Z',
    source_sha: sourceSha,
    role_contract: {
      schema_version: 1,
      roles,
      overlays: [
        'environments/staging/nession/kustomization.yaml',
        'environments/staging/mcp/kustomization.yaml',
        'environments/staging/mcp/deployment.yaml',
      ],
    },
    build: {
      schema_version: 1,
      kind: 'nession_staging_build_source',
      repository: 'BestNathan/nession',
      run_id: 900,
      run_attempt: 1,
      workflow_id: 9,
      event: 'push',
      head_branch: 'staging',
      head_sha: sourceSha,
      path: '.github/workflows/release-staging.yml',
      artifact_id: 901,
      artifact_name: 'nession-build-provenance',
      artifact_digest: 'sha256:' + 'e'.repeat(64),
      provenance_sha256: 'f'.repeat(64),
    },
    images: roles.map((role, index) => ({
      role,
      declared_repository: 'ghcr.io/bestnathan/nession',
      repository: 'ghcr.io/bestnathan/nession',
      tag: role + '-aaaaaaa',
      digest: 'sha256:' + String(index + 1).repeat(64),
    })),
    workloads: roles.map((role, index) => ({
      role,
      name: role === 'mcp' ? 'nession-mcp-staging' : 'nession-' + role + '-staging',
      namespace: 'nession',
      uid: 'uid-' + role,
      generation: 3,
      observed_generation: 3,
      ready: true,
      image: 'ghcr.io/bestnathan/nession:' + role + '-aaaaaaa',
      image_id: 'ghcr.io/bestnathan/nession@sha256:' + String(index + 1).repeat(64),
      declared_repository: 'ghcr.io/bestnathan/nession',
      repository: 'ghcr.io/bestnathan/nession',
      digest: 'sha256:' + String(index + 1).repeat(64),
    })),
  };
  const source = {
    repository: 'BestNathan/nession',
    run_id: runId,
    run_attempt: 1,
    workflow_id: 42,
    event: 'workflow_run',
    head_sha: 'c'.repeat(40),
    head_branch: 'main',
  };
  return enrichReceipt(item, {
    source,
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/' + runId,
    recordPath: 'runs/2026-10-25/' + runId + '-1/deployment/staging.json',
  });
}

function storedIsolatedRecord({ runId, sourceSha, observedAt }) {
  const base = structuredClone(RECEIPT);
  const config = buildIdentity(sourceSha, '96', '14');
  base.schema_version = 2;
  base.source_sha = sourceSha;
  base.observed_at = observedAt;
  base.namespace = SHARED_RWX_STAGING_01.namespace;
  base.role_contract = {
    schema_version: 1, roles: base.images.map(image => image.role),
    overlays: [snapshotEnvironmentOverlayPath('staging-01', 'staging-01')],
  };
  base.build = {
    schema_version: 1, kind: 'nession_snapshot_build_source', repository: 'BestNathan/nession',
    source_sha: sourceSha, build_config_digest: config.build_config_digest,
    run_id: 900, run_attempt: 1, workflow_id: 9, event: 'workflow_dispatch',
    head_branch: 'main', head_sha: 'c'.repeat(40), path: '.github/workflows/release-snapshot.yml',
    artifact_id: 901, artifact_name: artifactName(config), artifact_digest: 'sha256:' + 'e'.repeat(64),
    provenance_sha256: 'f'.repeat(64),
  };
  for (const [index, image] of base.images.entries()) {
    image.tag = snapshotTag(image.role, config);
    image.pinned_digest = image.digest;
    const workload = base.workloads[index];
    workload.name += SHARED_RWX_STAGING_01.name_suffix;
    workload.namespace = base.namespace;
    workload.image = declaredImage({ repository: image.repository, tag: image.tag, digest: image.pinned_digest });
  }
  return enrichReceipt(base, {
    source: { repository: 'BestNathan/nession', run_id: runId, run_attempt: 1, workflow_id: 42,
      event: 'workflow_dispatch', head_sha: 'c'.repeat(40), head_branch: 'main' },
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/' + runId,
    recordPath: 'runs/2026-10-25/' + runId + '-1/deployment/staging-01.json',
  });
}

function selfTest() {
  const path100 = 'runs/2026-10-25/100-1/deployment/staging-01.json';
  const path101 = 'runs/2026-10-25/101-1/deployment/staging-01.json';
  const path200 = 'runs/2026-10-25/200-1/deployment/staging.json';

  const binding = selectDeploymentBinding({
    environmentId: 'staging-01',
    sourceSha: 'a'.repeat(40),
    records: [{ path: path100, record: storedRecord() }],
  });
  assert.equal(binding.environment_id, 'staging-01');
  assert.equal(binding.attested, true);
  assert.equal(binding.attestation_path, path100);
  assert.equal(binding.image_digests.server, 'sha256:' + '2'.repeat(64));
  assert.match(binding.attestation_execution_id, /^[0-9a-f]{64}$/);
  assert.equal(binding.identity_schema, 1);
  assert.deepEqual(binding.roles, ['agent', 'server', 'ui']);

  // #4798: a versioned four-role staging binding carries its contract and MCP
  // digest to the deployed-Case writer; legacy three-role bindings remain
  // readable under their original core contract.
  const path300 = 'runs/2026-10-25/300-1/deployment/staging.json';
  const fourBinding = selectDeploymentBinding({
    environmentId: 'staging',
    sourceSha: 'a'.repeat(40),
    records: [{ path: path300, record: storedFourRoleRecord() }],
  });
  assert.equal(fourBinding.identity_schema, 2);
  assert.deepEqual(fourBinding.roles, ['agent', 'server', 'ui', 'mcp']);
  assert.equal(fourBinding.image_digests.mcp, 'sha256:' + '4'.repeat(64));

  // A newer record for the same SHA wins.
  const newer = selectDeploymentBinding({
    environmentId: 'staging-01',
    sourceSha: 'a'.repeat(40),
    records: [
      { path: path100, record: storedRecord() },
      { path: path101, record: storedRecord({ runId: 101, observedAt: '2026-10-25T02:00:00Z' }) },
    ],
  });
  assert.equal(newer.attestation_path, path101);

  // A fresh observation requires the lane's newest SHA; a historical SHA stays
  // selectable only for already-executed Case evidence.
  const path102 = 'runs/2026-10-25/102-1/deployment/staging-01.json';
  const redeployed = [
    { path: path100, record: storedRecord() },
    { path: path102, record: storedRecord({ runId: 102, observedAt: '2026-10-25T03:00:00Z', sourceSha: 'b'.repeat(40) }) },
  ];
  assert.equal(selectFreshDeploymentBinding({
    environmentId: 'staging-01', sourceSha: 'b'.repeat(40), records: redeployed,
  }).source_sha, 'b'.repeat(40));
  assert.throws(() => selectFreshDeploymentBinding({
    environmentId: 'staging-01', sourceSha: 'a'.repeat(40), records: redeployed,
  }), /is stale: lane latest is/,
  'a historical SHA cannot authorize a new observation after a redeploy');
  assert.equal(selectDeploymentBinding({
    environmentId: 'staging-01', sourceSha: 'a'.repeat(40), records: redeployed,
  }).source_sha, 'a'.repeat(40),
  'historical selection remains available for already-executed evidence');

  // Ignore other environments and reject a stale source SHA.
  assert.throws(() => selectDeploymentBinding({
    environmentId: 'staging-01',
    sourceSha: 'd'.repeat(40),
    records: [{ path: path100, record: storedRecord() }],
  }), /does not match the requested source SHA/);
  assert.throws(() => selectDeploymentBinding({
    environmentId: 'staging',
    sourceSha: 'd'.repeat(40),
    records: [{ path: path100, record: storedRecord() }],
  }), /no deployment attestation exists for environment staging/);

  // Two different executions at the same newest timestamp are ambiguous.
  assert.throws(() => selectDeploymentBinding({
    environmentId: 'staging-01',
    sourceSha: 'a'.repeat(40),
    records: [
      { path: path100, record: storedRecord() },
      { path: path101, record: storedRecord({ runId: 101 }) },
    ],
  }), /ambiguous deployment attestation/);

  assert.throws(() => selectDeploymentBinding({
    environmentId: 'Staging_01',
    sourceSha: 'a'.repeat(40),
    records: [{ path: path100, record: storedRecord() }],
  }), /invalid deployment environment/);
  assert.throws(() => selectDeploymentBinding({
    environmentId: 'staging-01',
    sourceSha: 'short',
    records: [{ path: path100, record: storedRecord() }],
  }), /40-character/);
  assert.throws(() => selectDeploymentBinding({
    environmentId: 'staging-01',
    sourceSha: 'a'.repeat(40),
    records: [{ path: '../../etc/passwd', record: storedRecord() }],
  }), /unsafe deployment record path/);
  assert.throws(() => selectDeploymentBinding({
    environmentId: 'staging-01',
    sourceSha: 'a'.repeat(40),
    records: [{ path: path100, record: { ...storedRecord(), execution_id: 'f'.repeat(64) } }],
  }), /execution_id does not match/);

  const latest = latestDeploymentBinding({
    environmentId: 'staging-01',
    records: [
      { path: path100, record: storedRecord() },
      { path: path101, record: storedRecord({ runId: 101, observedAt: '2026-10-25T02:00:00Z' }) },
    ],
  });
  assert.equal(latest.attestation_path, path101);
  assert.equal(latest.source_sha, 'a'.repeat(40));
  assert.throws(() => latestDeploymentBinding({
    environmentId: 'staging-01', records: [{ path: path200, record: storedRecord({ runId: 200, environment: 'staging' }) }],
  }), /no deployment attestation exists for environment staging-01/);
  assert.throws(() => latestDeploymentBinding({
    environmentId: 'staging-01',
    records: [{ path: path100, record: storedRecord() }, { path: path101, record: storedRecord({ runId: 101 }) }],
  }), /ambiguous deployment attestation/);

  const isolatedPath = 'runs/2026-10-25/555-1/deployment/staging-01.json';
  const isolatedSha = 'e'.repeat(40);
  const isolated = { path: isolatedPath, record: storedIsolatedRecord({
    runId: 555, sourceSha: isolatedSha, observedAt: '2026-10-25T04:00:00Z',
  }) };
  const legacy = { path: path100, record: storedRecord() };
  const records = [legacy, isolated];
  assert.equal(latestDeploymentBinding({ environmentId: 'staging-01', records }).attestation_path, path100);
  assert.equal(selectFreshDeploymentBinding({ environmentId: 'staging-01', records,
    sourceSha: isolatedSha }).attestation_path, isolatedPath);
  assert.equal(selectFreshDeploymentBinding({ environmentId: 'staging-01', records,
    sourceSha: legacy.record.source_sha }).attestation_path, path100);
  const newerLegacy = { path: path101, record: storedRecord({
    runId: 101, observedAt: '2026-10-25T05:00:00Z',
  }) };
  assert.equal(selectFreshDeploymentBinding({ environmentId: 'staging-01', sourceSha: isolatedSha,
    records: [...records, newerLegacy] }).attestation_path, isolatedPath);
  const matchingBoth = { path: path101, record: storedRecord({ runId: 101, sourceSha: isolatedSha }) };
  assert.throws(() => selectFreshDeploymentBinding({ environmentId: 'staging-01', sourceSha: isolatedSha,
    records: [isolated, matchingBoth] }), /ambiguous deployment topology/);

  console.log('deployment binding lookup: environment/SHA selection, latest and ambiguity fixtures passed');
}

// Read compact deployment records from a checked-out acceptance-results tree.
// Only the canonical deployment record path participates; other modes and
// large artifacts are ignored.
export function collectDeploymentRecords(root) {
  const records = [];
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (/\/deployment\/[a-z][a-z0-9-]{0,62}\.json$/.test(full)) {
        const relative = path.relative(root, full).split(path.sep).join('/');
        records.push({ path: relative, record: JSON.parse(fs.readFileSync(full, 'utf8')) });
      }
    }
  };
  walk(root);
  return records;
}

function main() {
  if (process.argv[2] === 'self-test') {
    selfTest();
    return;
  }
  if (process.argv[2] === 'collect') {
    const [root, output] = process.argv.slice(3);
    if (!root || !output) throw new Error('usage: collect STORE_ROOT OUTPUT');
    fs.writeFileSync(output, JSON.stringify(collectDeploymentRecords(root)) + '\n');
    return;
  }
  if (process.argv[2] === 'latest') {
    const [environmentId, recordsFile, output] = process.argv.slice(3);
    if (!environmentId || !recordsFile) {
      throw new Error('usage: latest ENVIRONMENT RECORDS_JSON [OUTPUT]');
    }
    const records = JSON.parse(fs.readFileSync(recordsFile, 'utf8'));
    const binding = latestDeploymentBinding({ environmentId, records });
    const json = JSON.stringify(binding, null, 2) + '\n';
    if (output) fs.writeFileSync(output, json);
    else process.stdout.write(json);
    return;
  }
  if (process.argv[2] === 'select') {
    const [environmentId, sourceSha, recordsFile, output] = process.argv.slice(3);
    if (!environmentId || !sourceSha || !recordsFile) {
      throw new Error('usage: select ENVIRONMENT SOURCE_SHA RECORDS_JSON [OUTPUT]');
    }
    const records = JSON.parse(fs.readFileSync(recordsFile, 'utf8'));
    // The workflow uses this subcommand to authorize a NEW deployed Case
    // observation, so a redeployed lane fails closed here.
    const binding = selectFreshDeploymentBinding({ environmentId, sourceSha, records });
    const json = JSON.stringify(binding, null, 2) + '\n';
    if (output) fs.writeFileSync(output, json);
    else process.stdout.write(json);
    return;
  }
  throw new Error('usage: self-test | collect STORE_ROOT OUTPUT | latest ENVIRONMENT RECORDS_JSON [OUTPUT] | select ENVIRONMENT SOURCE_SHA RECORDS_JSON [OUTPUT]');
}

if (process.argv[1]?.endsWith('deployment-binding-lookup.mjs')) {
  try {
    main();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
