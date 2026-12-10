#!/usr/bin/env node
// Owner: #4798. Read-only promotion identity evidence for protected-main
// convergence. Artifact publication/GitOps desired state is not deployment
// proof: promotion requires the newest authenticated four-role Staging receipt
// for the exact candidate SHA and current effective GitOps target.
import assert from 'node:assert/strict';

import {
  STAGING_ROLES,
  parseEnvironmentContract,
  validateAttestation,
} from './deployment-identity-policy.mjs';
import { enrichReceipt, identityRunEnvironment as identityRunNameEnvironment,
  isIdentityWorkflowRunName, validateStoredRecord }
  from './deployment-attestation-ingest.mjs';
import { validateRunIndex } from './run-record-index-contract.mjs';

export const PROMOTION_ENVIRONMENT = 'staging';
export const IDENTITY_MAX_AGE_MS = 24 * 60 * 60 * 1000;
export const IDENTITY_REASONS = Object.freeze([
  'QUALIFIED',
  'ARTIFACT_NOT_READY',
  'DEPLOYMENT_ATTESTATION_PENDING',
  'DEPLOYMENT_NOT_READY',
  'DEPLOYMENT_IDENTITY_MISMATCH',
  'INFRA_UNAVAILABLE',
  'SUPERSEDED',
  'STALE_REQUIRED_STATUS',
]);

const REPO = 'BestNathan/nession';
const IDENTITY_WORKFLOW = 'Deploy / Identity';
const IDENTITY_PATH = '.github/workflows/deploy-identity.yml';
const ARTIFACT_PREFIX = 'nession-deployment-attestation-';
const GITOPS_PATHS = Object.freeze([
  'environments/staging/nession/kustomization.yaml',
  'environments/staging/mcp/kustomization.yaml',
  'environments/staging/mcp/deployment.yaml',
]);
const SHA = /^[0-9a-f]{40}$/;
const HEX64 = /^[0-9a-f]{64}$/;
const ENVIRONMENT = /^[a-z][a-z0-9-]{0,62}$/;
const IDENTITY_STEPS = Object.freeze([
  'Validate environment and read trusted GitOps state',
  'Verify read-only Kubernetes identity',
  'Wait boundedly for reconciled Staging workload identity',
  'Collect bounded remote-staging observations through existing tunnel',
  'Verify pinned GitOps revision remained unchanged during read-only observation',
]);
const BUILD_STEPS = Object.freeze(['Emit GHCR build provenance']);

function fail(message) {
  throw new Error(message);
}

function deny(reason, message) {
  return { ok: false, reason, message };
}

function positiveInt(value, label) {
  if (!Number.isSafeInteger(value) || value < 1) fail(label + ' must be a positive integer');
  return value;
}

function sameRun(run, id, attempt) {
  return Number(run?.id) === Number(id) && Number(run?.run_attempt) === Number(attempt);
}

function completedSuccess(run) {
  return run?.status === 'completed' && run?.conclusion === 'success';
}

function trustedRunIdentity(run, expected, { name, path, branch, event, sha } = {}) {
  if (!run || typeof run !== 'object' || Array.isArray(run)) fail('trusted source run is missing');
  if (run.repository?.full_name !== REPO || run.head_repository?.full_name !== REPO) {
    fail('trusted source run repository mismatch');
  }
  if (name && run.name !== name) fail('trusted source run workflow name mismatch');
  if (path && String(run.path ?? '').split('@')[0] !== path) {
    fail('trusted source run workflow path mismatch');
  }
  if (branch && run.head_branch !== branch) fail('trusted source run branch mismatch');
  if (event && !event.includes(run.event)) fail('trusted source run event mismatch');
  if (!SHA.test(String(run.head_sha ?? ''))) fail('trusted source run SHA is invalid');
  if (sha && run.head_sha !== sha) fail('trusted source run SHA mismatch');
  if (expected && !sameRun(run, expected.run_id, expected.run_attempt)) {
    fail('trusted source run id/attempt mismatch');
  }
  if (!completedSuccess(run)) fail('trusted source run is not a completed success');
  positiveInt(run.id, 'trusted source run id');
  positiveInt(run.run_attempt, 'trusted source run attempt');
  return run;
}

function jobInventory(raw, run) {
  const jobs = Array.isArray(raw?.jobs) ? raw.jobs : null;
  if (!jobs || jobs.length === 0 || jobs.length >= 100 ||
      (raw.total_count != null && raw.total_count !== jobs.length)) {
    fail('missing, truncated or ambiguous source jobs');
  }
  return jobs.filter((job) => Number(job?.run_id) === Number(run.id) &&
    Number(job?.run_attempt) === Number(run.run_attempt));
}

function requireJobWithSteps(raw, run, name, steps) {
  const matches = jobInventory(raw, run).filter((job) => job.name === name);
  if (matches.length !== 1 || matches[0].status !== 'completed' ||
      matches[0].conclusion !== 'success') {
    fail('missing or ambiguous successful ' + name + ' job');
  }
  for (const step of steps) {
    const found = (matches[0].steps ?? []).filter((entry) =>
      entry?.name === step && entry.status === 'completed' && entry.conclusion === 'success');
    if (found.length !== 1) fail('missing successful ' + name + ' step: ' + step);
  }
  return matches[0];
}

function artifactInventory(raw, { name, run }) {
  const artifacts = Array.isArray(raw?.artifacts) ? raw.artifacts : null;
  if (!artifacts || artifacts.length > 100 ||
      (raw.total_count != null && raw.total_count !== artifacts.length)) {
    fail('missing or unbounded source artifacts');
  }
  const matches = artifacts.filter((entry) => entry?.name === name && entry?.expired !== true);
  if (matches.length !== 1) fail('missing or ambiguous source artifact ' + name);
  positiveInt(matches[0].id, 'source artifact id');
  if (run && matches[0].workflow_run?.id !== undefined &&
      Number(matches[0].workflow_run.id) !== Number(run.id)) {
    fail('source artifact run mismatch');
  }
  return matches[0];
}

// The only identity receipt admissible for promotion is a versioned four-role
// Staging record whose own fields form one source -> overlays -> digests ->
// ready-workload chain.
export function validatePromotionReceipt({ receipt, laneSha, environmentId = PROMOTION_ENVIRONMENT }) {
  if (!SHA.test(String(laneSha ?? ''))) {
    fail('candidate lane SHA is invalid');
  }
  if (environmentId !== PROMOTION_ENVIRONMENT) {
    fail('promotion identity is only registered for staging');
  }
  const stored = validateStoredRecord(receipt);
  const { item } = stored;
  if (Number(item.schema_version) !== 2) {
    fail('legacy three-role receipt cannot satisfy promotion identity');
  }
  if (item.environment_id !== environmentId) {
    fail('deployment receipt environment disagrees with the promotion lane');
  }
  if (item.source_sha !== laneSha) {
    fail('deployment receipt source SHA disagrees with the candidate lane');
  }
  if (!item.role_contract || item.role_contract.roles.length !== STAGING_ROLES.length ||
      !STAGING_ROLES.every((role) => item.role_contract.roles.includes(role))) {
    fail('deployment receipt does not bind the four-role staging contract');
  }
  if (!item.build) fail('deployment receipt has no trusted build source');
  // A role-selective receipt intentionally retains older artifacts for some
  // roles; it is an Issue-lane continuity proof, never one lane build.
  if (item.components) fail('a role-selective deployment receipt cannot satisfy promotion identity');
  return { stored, item };
}

export function validatePromotionGitops({
  gitopsRevision, laneSha, corePath, coreText, supplementalOverlays = [],
}) {
  if (!SHA.test(String(gitopsRevision ?? ''))) fail('current GitOps revision is invalid');
  if (!SHA.test(String(laneSha ?? ''))) fail('candidate lane SHA is invalid');
  const overlay = parseEnvironmentContract({
    coreOverlayPath: corePath,
    coreOverlayText: coreText,
    supplementalOverlays,
  });
  if (overlay.environment_id !== PROMOTION_ENVIRONMENT) {
    fail('current GitOps overlay is not the registered staging environment');
  }
  if (overlay.roles.length !== STAGING_ROLES.length ||
      !STAGING_ROLES.every((role) => overlay.roles.includes(role))) {
    fail('current GitOps overlay does not declare the four-role staging contract');
  }
  const short = laneSha.slice(0, 7);
  for (const role of STAGING_ROLES) {
    const tag = overlay.images[role]?.tag;
    if (!tag || tag !== role + '-' + short) {
      fail('current GitOps ' + role + ' tag no longer targets the candidate SHA');
    }
  }
  return {
    revision: gitopsRevision,
    source_sha: laneSha,
    roles: [...overlay.roles],
    images: Object.fromEntries(STAGING_ROLES.map((role) => [role, {
      repository: overlay.images[role].repository,
      tag: overlay.images[role].tag,
    }])),
    expected_workloads: { ...overlay.expected_workloads },
    namespace: overlay.namespace,
    role_contract: overlay.role_contract,
  };
}

function identityRunEnvironment(run, artifactsByRun) {
  const title = String(run?.display_title ?? run?.run_name ?? '');
  const explicit = /^Deploy \/ Identity \((staging|staging-01)\)$/.exec(title);
  if (explicit) return explicit[1];
  if (run?.event === 'workflow_run') return 'staging';
  const names = artifactsByRun?.[run?.id] ?? [];
  const environments = names.map((name) =>
    String(name).startsWith(ARTIFACT_PREFIX) ? String(name).slice(ARTIFACT_PREFIX.length) : null)
    .filter((value) => value !== null);
  return environments.length === 1 ? environments[0] : null;
}

function newerRunsFor(identityRuns, selected) {
  return identityRuns
    .filter((run) => run && (Number(run.id) > Number(selected.run_id) ||
      (Number(run.id) === Number(selected.run_id) &&
        Number(run.run_attempt) > Number(selected.run_attempt))))
    .sort((a, b) => (a.id ?? 0) - (b.id ?? 0) ||
      (a.run_attempt ?? 0) - (b.run_attempt ?? 0));
}

// Pure, deterministic promotion decision. Every input is already fetched from
// a trusted source; this function still re-validates the receipts, run/job/
// artifact identities and effective GitOps target, and never trusts a caller
// verdict. A newer failed/cancelled/in-progress observation supersedes an
// older success; a target change invalidates the earlier positive evidence.
export function evaluatePromotionIdentity({
  laneSha, environmentId = PROMOTION_ENVIRONMENT, receipt, index,
  sourceRun, sourceJobs, artifacts,
  buildRun, buildJobs, buildArtifacts,
  gitops, identityRuns = [], now = new Date().toISOString(),
}) {
  const timestamp = Date.parse(now);
  if (!Number.isFinite(timestamp)) return deny('INFRA_UNAVAILABLE', 'promotion clock is invalid');
  if (!SHA.test(String(laneSha ?? ''))) {
    return deny('DEPLOYMENT_IDENTITY_MISMATCH', 'candidate lane SHA is invalid');
  }
  let validated;
  let stored;
  try {
    validated = validatePromotionReceipt({ receipt, laneSha, environmentId });
    stored = validated.stored;
  } catch (error) {
    return deny('DEPLOYMENT_IDENTITY_MISMATCH', error.message);
  }
  const { item } = validated;
  try {
    validateRunIndex(index);
    if (index.mode !== 'deployment') fail('store index is not a deployment index');
    if (index.target_sha !== laneSha) fail('store index target SHA disagrees with the candidate');
    if (index.environment_id !== environmentId) fail('store index environment disagrees');
    if (index.gitops_revision !== item.gitops_revision) fail('store index GitOps revision disagrees');
    if (index.execution_id !== stored.execution_id) fail('store index execution id disagrees');
    if (index.record !== stored.record_path) fail('store index record path disagrees');
    if (!index.record.endsWith('/deployment/' + environmentId + '.json')) {
      fail('store index record is not the canonical environment record');
    }
  } catch (error) {
    return deny('DEPLOYMENT_IDENTITY_MISMATCH', error.message);
  }
  try {
    trustedRunIdentity(sourceRun, stored.source, {
      path: IDENTITY_PATH, branch: 'main',
      event: ['workflow_dispatch', 'workflow_run'],
    });
    if (!isIdentityWorkflowRunName(sourceRun.name)) {
      fail('trusted source run workflow name mismatch');
    }
    const nameEnvironment = identityRunNameEnvironment(sourceRun.name);
    if (nameEnvironment && nameEnvironment !== environmentId) {
      fail('deployment identity run-name environment disagrees with the promotion lane');
    }
    if (sourceRun.event !== stored.source.event ||
        sourceRun.workflow_id !== stored.source.workflow_id ||
        sourceRun.head_sha !== stored.source.head_sha) {
      fail('deployment identity run event/workflow/head disagrees with the store receipt');
    }
    if (stored.source.run_environment &&
        stored.source.run_environment !== environmentId) {
      fail('stored deployment identity run-name environment disagrees with the promotion lane');
    }
    const sourceTitle = String(sourceRun.display_title ?? sourceRun.run_name ?? '');
    const sourceEnvironment = /^Deploy \/ Identity \((staging|staging-01)\)$/.exec(sourceTitle)?.[1];
    if (sourceEnvironment && sourceEnvironment !== environmentId) {
      fail('deployment identity run environment disagrees with the promotion lane');
    }
    requireJobWithSteps(sourceJobs, sourceRun, 'attest', IDENTITY_STEPS);
    const sourceArtifact = artifactInventory(artifacts, {
      name: ARTIFACT_PREFIX + environmentId, run: sourceRun,
    });
    if (!HEX64.test(String(sourceArtifact.digest ?? '').replace(/^sha256:/, ''))) {
      fail('deployment identity artifact has no immutable digest');
    }
  } catch (error) {
    return deny('DEPLOYMENT_IDENTITY_MISMATCH', error.message);
  }
  try {
    trustedRunIdentity(buildRun, {
      run_id: item.build.run_id, run_attempt: item.build.run_attempt,
    }, {
      path: item.build.path, branch: 'staging', event: ['push', 'workflow_dispatch'],
      sha: laneSha,
    });
    if (buildRun.name !== 'Release / Staging Artifacts') {
      fail('build source run workflow name mismatch');
    }
    if (buildRun.workflow_id !== item.build.workflow_id) {
      fail('build source workflow id disagrees with the receipt');
    }
    requireJobWithSteps(buildJobs, buildRun, 'provenance', BUILD_STEPS);
    const buildArtifact = artifactInventory(buildArtifacts, {
      name: item.build.artifact_name, run: buildRun,
    });
    if (buildArtifact.id !== item.build.artifact_id) {
      fail('build source artifact id disagrees with the receipt');
    }
    if (buildArtifact.digest !== item.build.artifact_digest) {
      fail('build source artifact digest disagrees with the receipt');
    }
    if (!item.build.head_sha || item.build.head_sha !== laneSha) {
      fail('build source SHA disagrees with the candidate lane');
    }
  } catch (error) {
    return deny('DEPLOYMENT_IDENTITY_MISMATCH', error.message);
  }
  let target;
  try {
    target = validatePromotionGitops({
      gitopsRevision: gitops?.revision,
      laneSha,
      corePath: gitops?.corePath,
      coreText: gitops?.coreText,
      supplementalOverlays: gitops?.supplementalOverlays ?? [],
    });
    for (const role of STAGING_ROLES) {
      const receiptImage = item.images.find((image) => image.role === role);
      if (!receiptImage || receiptImage.tag !== target.images[role].tag) {
        fail(role + ' current GitOps target disagrees with the deployment receipt');
      }
    }
    for (const workload of item.workloads) {
      if (workload.name !== target.expected_workloads[workload.role] ||
          workload.namespace !== target.namespace) {
        fail(workload.role + ' workload name/namespace disagrees with current GitOps state');
      }
    }
  } catch (error) {
    return deny('SUPERSEDED', error.message);
  }
  const newer = newerRunsFor(identityRuns.filter((run) =>
    run?.environment_id === environmentId), stored.source);
  if (newer.some((run) => run.status !== 'completed')) {
    return deny('DEPLOYMENT_ATTESTATION_PENDING',
      'a newer deployment identity observation is still in progress');
  }
  if (newer.some((run) => run.conclusion !== 'success')) {
    return deny('DEPLOYMENT_NOT_READY',
      'a newer failed/cancelled deployment identity observation supersedes the receipt');
  }
  if (newer.some((run) => run.conclusion === 'success')) {
    return deny('DEPLOYMENT_ATTESTATION_PENDING',
      'a newer successful deployment identity observation is not yet the selected receipt');
  }
  const observed = Date.parse(item.observed_at);
  if (!Number.isFinite(observed) || observed > timestamp ||
      timestamp - observed > IDENTITY_MAX_AGE_MS) {
    return deny('DEPLOYMENT_ATTESTATION_PENDING',
      'deployment identity receipt is stale and needs a fresh read-only observation');
  }
  return {
    ok: true,
    reason: 'QUALIFIED',
    evidence: {
      environment_id: environmentId,
      source_sha: laneSha,
      gitops_revision: item.gitops_revision,
      current_gitops_revision: target.revision,
      receipt_gitops_revision: item.gitops_revision,
      source_run_id: stored.source.run_id,
      source_run_attempt: stored.source.run_attempt,
      execution_id: stored.execution_id,
      receipt_path: stored.record_path,
      observed_at: item.observed_at,
      roles: [...STAGING_ROLES],
      workload_uids: Object.fromEntries(item.workloads.map((workload) =>
        [workload.role, { uid: workload.uid, generation: workload.generation,
          observed_generation: workload.observed_generation }])),
      image_digests: Object.fromEntries(item.images.map((image) =>
        [image.role, image.digest])),
      build: {
        run_id: item.build.run_id,
        run_attempt: item.build.run_attempt,
        artifact_id: item.build.artifact_id,
        artifact_digest: item.build.artifact_digest,
        provenance_sha256: item.build.provenance_sha256,
      },
    },
  };
}

function contentPath(path) {
  return 'contents/' + path + '?ref=acceptance-results';
}

function decodeContent(file, label) {
  if (!file || file.type !== 'file' || file.encoding !== 'base64' ||
      typeof file.content !== 'string' || file.content.length > 1_000_000) {
    fail(label + ' content is invalid or unbounded');
  }
  try {
    return JSON.parse(Buffer.from(file.content.replace(/\s/g, ''), 'base64').toString('utf8'));
  } catch {
    fail(label + ' content is not valid JSON');
  }
}

function isNotFound(error) {
  return /404|Not Found/.test(String(error instanceof Error ? error.message : error ?? ''));
}

function identityEnvironmentFromRun(run, read) {
  const title = String(run?.display_title ?? run?.run_name ?? '');
  const explicit = /^Deploy \/ Identity \((staging|staging-01)\)$/.exec(title);
  if (explicit) return explicit[1];
  if (run?.event === 'workflow_run') return 'staging';
  let artifacts;
  try {
    artifacts = read('actions/runs/' + run.id + '/artifacts?per_page=100');
  } catch {
    return null;
  }
  const names = (artifacts?.artifacts ?? []).map((entry) => entry?.name);
  const environments = names
    .filter((name) => typeof name === 'string' && name.startsWith(ARTIFACT_PREFIX))
    .map((name) => name.slice(ARTIFACT_PREFIX.length))
    .filter((value) => ENVIRONMENT.test(value));
  return new Set(environments).size === 1 ? environments[0] : null;
}

function collectIdentityRuns(read, selected) {
  let inventory;
  try {
    inventory = read('actions/workflows/deploy-identity.yml/runs?per_page=100');
  } catch (error) {
    if (isNotFound(error)) return [];
    throw error;
  }
  const runs = Array.isArray(inventory?.workflow_runs) ? inventory.workflow_runs : null;
  if (!runs || runs.length > 100) {
    fail('unbounded deployment identity run inventory');
  }
  return runs
    .filter((run) => run && (Number(run.id) > Number(selected.run_id) ||
      (Number(run.id) === Number(selected.run_id) &&
        Number(run.run_attempt) > Number(selected.run_attempt))))
    .map((run) => {
      const environment = identityEnvironmentFromRun(run, read);
      if (!environment) return null;
      return {
        id: run.id,
        run_attempt: run.run_attempt,
        status: run.status,
        conclusion: run.conclusion,
        event: run.event,
        environment_id: environment,
      };
    }).filter(Boolean);
}

// Trusted-main collector used by Convergence. The read/git callbacks are the
// caller's already-authenticated GitHub and Git access, not a new credential
// path; this function never writes.
export function collectPromotionIdentity({
  laneSha, environmentId = PROMOTION_ENVIRONMENT, read, git,
  now = new Date().toISOString(),
}) {
  if (!SHA.test(String(laneSha ?? ''))) fail('invalid promotion identity lane SHA');
  if (environmentId !== PROMOTION_ENVIRONMENT) fail('promotion identity is only registered for staging');
  let listing;
  try {
    listing = read(contentPath('indexes/by-sha/' + laneSha + '/deployment'));
  } catch (error) {
    if (isNotFound(error)) {
      return { present: false, reason: 'DEPLOYMENT_ATTESTATION_PENDING' };
    }
    throw error;
  }
  const files = Array.isArray(listing) ? listing : null;
  if (!files || files.length > 1000) fail('unbounded deployment identity index inventory');
  const indexName = new RegExp('^([1-9][0-9]*)-([1-9][0-9]*)-' + environmentId + '\\.json$');
  const indexes = files.map((entry) => {
    const match = entry?.type === 'file' ? indexName.exec(entry.name ?? '') : null;
    return match ? {
      entry,
      runId: Number(match[1]),
      attempt: Number(match[2]),
    } : null;
  }).filter(Boolean)
    .sort((a, b) => b.runId - a.runId || b.attempt - a.attempt)
    .slice(0, 40)
    .map((item) => item.entry);
  if (indexes.length === 0) {
    return { present: false, reason: 'DEPLOYMENT_ATTESTATION_PENDING' };
  }
  const candidates = [];
  for (const entry of indexes) {
    let index;
    let record;
    try {
      index = decodeContent(read(contentPath(entry.path)), entry.path);
      const recordPath = String(index?.record ?? '');
      if (!/^runs\/\d{4}-\d{2}-\d{2}\/[1-9][0-9]*-[1-9][0-9]*\/deployment\/[a-z][a-z0-9-]{0,62}\.json$/.test(recordPath)) {
        fail('deployment index record path is unsafe');
      }
      record = decodeContent(read(contentPath(recordPath)), recordPath);
    } catch (error) {
      if (isNotFound(error)) continue;
      throw error;
    }
    let stored;
    try {
      stored = validateStoredRecord(record);
    } catch {
      // A malformed present record is never positive evidence; the caller
      // fails closed when no valid four-role receipt remains.
      continue;
    }
    if (Number(stored.item.schema_version) !== 2) continue;
    if (stored.item.environment_id !== environmentId) continue;
    if (stored.item.source_sha !== laneSha) continue;
    candidates.push({ index, record, stored });
  }
  if (candidates.length === 0) {
    return { present: false, legacy: true, reason: 'DEPLOYMENT_ATTESTATION_PENDING' };
  }
  const newestAt = Math.max(...candidates.map((candidate) =>
    Date.parse(candidate.stored.item.observed_at)));
  if (!Number.isFinite(newestAt)) fail('deployment identity receipt timestamp is invalid');
  const newest = candidates.filter((candidate) =>
    Date.parse(candidate.stored.item.observed_at) === newestAt);
  if (new Set(newest.map((candidate) => candidate.stored.execution_id)).size !== 1) {
    fail('ambiguous deployment identity receipt at the newest observation timestamp');
  }
  const selected = newest[0];
  // validateStoredRecord returns the validated attestation as `item` and the
  // authenticated source separately. The attestation does not carry
  // `provenance`; reading item.provenance here would make every real receipt
  // fail closed as INFRA_UNAVAILABLE before any target check.
  const { item, source } = selected.stored;
  const sourceRun = read('actions/runs/' + source.run_id);
  const sourceJobs = read('actions/runs/' + source.run_id +
    '/attempts/' + source.run_attempt + '/jobs?per_page=100');
  const artifacts = read('actions/runs/' + source.run_id +
    '/artifacts?per_page=100');
  const buildRun = read('actions/runs/' + item.build.run_id);
  const buildJobs = read('actions/runs/' + item.build.run_id +
    '/attempts/' + item.build.run_attempt + '/jobs?per_page=100');
  const buildArtifacts = read('actions/runs/' + item.build.run_id + '/artifacts?per_page=100');
  git(['fetch', '--no-tags', 'origin', '+refs/heads/gitops:refs/remotes/origin/gitops']);
  const gitopsRevision = git(['rev-parse', 'origin/gitops']);
  const gitops = {
    revision: gitopsRevision,
    corePath: GITOPS_PATHS[0],
    coreText: git(['show', 'origin/gitops:' + GITOPS_PATHS[0]]),
    supplementalOverlays: [{
      role: 'mcp',
      kustomizationPath: GITOPS_PATHS[1],
      kustomizationText: git(['show', 'origin/gitops:' + GITOPS_PATHS[1]]),
      deploymentPath: GITOPS_PATHS[2],
      deploymentText: git(['show', 'origin/gitops:' + GITOPS_PATHS[2]]),
    }],
  };
  const identityRuns = collectIdentityRuns(read, source);
  return {
    present: true,
    evidence: {
      laneSha, environmentId, receipt: selected.record, index: selected.index,
      sourceRun, sourceJobs, artifacts, buildRun, buildJobs, buildArtifacts,
      gitops, identityRuns, now,
    },
  };
}

export function evaluateCollectedPromotionIdentity(collected) {
  if (!collected?.present) {
    return deny(collected?.reason ?? 'DEPLOYMENT_ATTESTATION_PENDING',
      collected?.legacy
        ? 'only legacy three-role deployment receipts exist for the candidate'
        : 'no four-role deployment identity receipt exists for the candidate');
  }
  const evidence = collected.evidence;
  return evaluatePromotionIdentity({ ...evidence });
}

// Re-read before publishing required qualification or merging. The expected
// execution and current GitOps revision must still be the newest authenticated
// evidence; otherwise a stale status must not be granted.
export function revalidatePromotionIdentity(collected, expected) {
  if (!collected?.present) {
    return deny(collected?.reason ?? 'DEPLOYMENT_ATTESTATION_PENDING',
      'deployment identity evidence disappeared');
  }
  const result = evaluateCollectedPromotionIdentity(collected);
  if (!result.ok) return result;
  if (result.evidence.execution_id !== expected?.execution_id) {
    return deny('STALE_REQUIRED_STATUS',
      'deployment identity receipt was superseded before qualification publish');
  }
  if (result.evidence.current_gitops_revision !== expected?.current_gitops_revision) {
    return deny('SUPERSEDED',
      'current GitOps target changed before qualification publish');
  }
  if (result.evidence.source_sha !== expected?.source_sha) {
    return deny('SUPERSEDED',
      'candidate source SHA changed before qualification publish');
  }
  return result;
}

function policyFixture(sourceSha = 'abcdef1' + 'a'.repeat(33)) {
  const source = sourceSha;
  const short = source.slice(0, 7);
  const core = [
    'apiVersion: kustomize.config.k8s.io/v1beta1',
    'kind: Kustomization',
    'namespace: nession',
    'nameSuffix: -staging',
    'commonLabels:',
    '  env: staging',
    'images:',
    '- name: ghcr.io/bestnathan/nession-agent',
    '  newName: ghcr.io/bestnathan/nession',
    '  newTag: agent-' + short,
    '- name: ghcr.io/bestnathan/nession-server',
    '  newName: ghcr.io/bestnathan/nession',
    '  newTag: server-' + short,
    '- name: ghcr.io/bestnathan/nession-ui',
    '  newName: ghcr.io/bestnathan/nession',
    '  newTag: ui-' + short,
  ].join('\n');
  const mcpKustomization = [
    'apiVersion: kustomize.config.k8s.io/v1beta1',
    'kind: Kustomization',
    'namespace: nession',
    'commonLabels:',
    '  env: staging',
    'images:',
    '- name: ghcr.io/bestnathan/nession-mcp',
    '  newName: ghcr.io/bestnathan/nession',
    '  newTag: mcp-' + short,
  ].join('\n');
  const mcpDeployment = [
    'apiVersion: apps/v1',
    'kind: Deployment',
    'metadata:',
    '  name: nession-mcp-staging',
    '  namespace: nession',
    '  labels:',
    '    env: staging',
  ].join('\n');
  const contract = {
    schema_version: 1,
    roles: ['agent', 'server', 'ui', 'mcp'],
    overlays: [
      'environments/staging/nession/kustomization.yaml',
      'environments/staging/mcp/kustomization.yaml',
      'environments/staging/mcp/deployment.yaml',
    ],
  };
  const images = ['agent', 'server', 'ui', 'mcp'].map((role, index) => ({
    role,
    repository: 'ghcr.io/bestnathan/nession',
    declared_repository: 'ghcr.io/bestnathan/nession',
    tag: role + '-' + short,
    digest: 'sha256:' + String(index + 1).repeat(64),
  }));
  const receipt = validateAttestation({
    schema_version: 2,
    kind: 'nession_deployment_attestation',
    status: 'Attested',
    environment_id: 'staging',
    namespace: 'nession',
    cluster_context: 'ci',
    gitops_revision: 'b'.repeat(40),
    observed_at: '2026-11-30T15:00:00Z',
    source_sha: source,
    role_contract: contract,
    build: {
      schema_version: 1,
      kind: 'nession_staging_build_source',
      repository: REPO,
      run_id: 900,
      run_attempt: 1,
      workflow_id: 42,
      event: 'push',
      head_branch: 'staging',
      head_sha: source,
      path: '.github/workflows/release-staging.yml',
      artifact_id: 901,
      artifact_name: 'nession-build-provenance',
      artifact_digest: 'sha256:' + 'e'.repeat(64),
      provenance_sha256: 'f'.repeat(64),
    },
    images,
    workloads: images.map((image) => ({
      role: image.role,
      name: image.role === 'mcp' ? 'nession-mcp-staging' : 'nession-' + image.role + '-staging',
      namespace: 'nession',
      uid: 'uid-' + image.role,
      generation: 3,
      observed_generation: 3,
      ready: true,
      image: image.repository + ':' + image.tag,
      image_id: image.repository + '@' + image.digest,
      digest: image.digest,
    })),
  });
  const sourceIdentity = {
    repository: REPO,
    run_id: 800,
    run_attempt: 1,
    workflow_id: 7,
    event: 'workflow_run',
    head_sha: 'c'.repeat(40),
    head_branch: 'main',
  };
  const recordPath = 'runs/2026-11-30/800-1/deployment/staging.json';
  const stored = enrichReceipt(receipt, {
    source: sourceIdentity,
    workflowUrl: 'https://github.com/' + REPO + '/actions/runs/800',
    recordPath,
  });
  const index = {
    schema_version: 1,
    mode: 'deployment',
    source: {
      repository: REPO,
      run_id: 800,
      run_attempt: 1,
      workflow_id: 7,
      head_sha: 'c'.repeat(40),
      head_branch: 'main',
    },
    target_sha: source,
    environment_id: 'staging',
    gitops_revision: 'b'.repeat(40),
    record: recordPath,
    execution_id: stored.execution_id,
  };
  const sourceRun = {
    id: 800,
    run_attempt: 1,
    workflow_id: 7,
    name: IDENTITY_WORKFLOW,
    path: IDENTITY_PATH,
    event: 'workflow_run',
    head_branch: 'main',
    head_sha: 'c'.repeat(40),
    display_title: 'Deploy / Identity (staging)',
    status: 'completed',
    conclusion: 'success',
    repository: { full_name: REPO },
    head_repository: { full_name: REPO },
  };
  const step = (name) => ({ name, status: 'completed', conclusion: 'success' });
  const sourceJobs = {
    total_count: 1,
    jobs: [{
      name: 'attest',
      run_id: 800,
      run_attempt: 1,
      status: 'completed',
      conclusion: 'success',
      steps: IDENTITY_STEPS.map(step),
    }],
  };
  const sourceArtifacts = {
    total_count: 1,
    artifacts: [{
      id: 801,
      name: ARTIFACT_PREFIX + 'staging',
      expired: false,
      digest: 'sha256:' + 'a'.repeat(64),
      workflow_run: { id: 800 },
    }],
  };
  const buildRun = {
    id: 900,
    run_attempt: 1,
    workflow_id: 42,
    name: 'Release / Staging Artifacts',
    path: '.github/workflows/release-staging.yml',
    event: 'push',
    head_branch: 'staging',
    head_sha: source,
    status: 'completed',
    conclusion: 'success',
    repository: { full_name: REPO },
    head_repository: { full_name: REPO },
  };
  const buildJobs = {
    total_count: 1,
    jobs: [{
      name: 'provenance',
      run_id: 900,
      run_attempt: 1,
      status: 'completed',
      conclusion: 'success',
      steps: BUILD_STEPS.map(step),
    }],
  };
  const buildArtifacts = {
    total_count: 1,
    artifacts: [{
      id: 901,
      name: 'nession-build-provenance',
      expired: false,
      digest: 'sha256:' + 'e'.repeat(64),
      workflow_run: { id: 900 },
    }],
  };
  return {
    source, core, mcpKustomization, mcpDeployment, receipt, stored, index,
    sourceRun, sourceJobs, sourceArtifacts, buildRun, buildJobs, buildArtifacts,
  };
}

function evidenceFixture({ sourceSha, laneSha, now, ...overrides } = {}) {
  const fixture = policyFixture(sourceSha);
  return {
    laneSha: laneSha ?? fixture.source,
    environmentId: 'staging',
    receipt: fixture.stored,
    index: fixture.index,
    sourceRun: fixture.sourceRun,
    sourceJobs: fixture.sourceJobs,
    artifacts: fixture.sourceArtifacts,
    buildRun: fixture.buildRun,
    buildJobs: fixture.buildJobs,
    buildArtifacts: fixture.buildArtifacts,
    gitops: {
      revision: 'b'.repeat(40),
      corePath: 'environments/staging/nession/kustomization.yaml',
      coreText: fixture.core,
      supplementalOverlays: [{
        role: 'mcp',
        kustomizationPath: 'environments/staging/mcp/kustomization.yaml',
        kustomizationText: fixture.mcpKustomization,
        deploymentPath: 'environments/staging/mcp/deployment.yaml',
        deploymentText: fixture.mcpDeployment,
      }],
    },
    identityRuns: [{
      id: 800,
      run_attempt: 1,
      status: 'completed',
      conclusion: 'success',
      event: 'workflow_run',
      environment_id: 'staging',
    }],
    now: now ?? '2026-11-30T15:10:00Z',
    ...overrides,
  };
}

// Deterministic positive evidence for other canonical self-tests. This is not
// production evidence and performs no I/O.
export function promotionIdentityTestEvidence({
  laneSha = 'abcdef1' + 'a'.repeat(33),
  now = '2026-11-30T15:10:00Z',
} = {}) {
  return { present: true, evidence: evidenceFixture({ sourceSha: laneSha, laneSha, now }) };
}

export function selfTest() {
  const fixture = policyFixture();
  assert.equal(validatePromotionReceipt({
    receipt: fixture.stored, laneSha: fixture.source,
  }).item.role_contract.roles.length, 4);
  const positive = evaluatePromotionIdentity(evidenceFixture());
  assert.equal(positive.ok, true, positive.message);
  assert.equal(positive.reason, 'QUALIFIED');
  assert.deepEqual(positive.evidence.roles, ['agent', 'server', 'ui', 'mcp']);
  assert.equal(positive.evidence.image_digests.mcp, 'sha256:' + '4'.repeat(64));

  // #4798: workflow_run.name is the run-name when the workflow sets one.
  // The exact environment run-name is accepted; a cross-lane or invalid name
  // is not a legacy bare-name success.
  const named = evidenceFixture();
  named.sourceRun.name = 'Deploy / Identity (staging)';
  named.sourceRun.display_title = 'Deploy / Identity (staging)';
  assert.equal(evaluatePromotionIdentity(named).ok, true);
  const crossLane = evidenceFixture();
  crossLane.sourceRun.name = 'Deploy / Identity (staging-01)';
  crossLane.sourceRun.display_title = 'Deploy / Identity (staging-01)';
  assert.equal(evaluatePromotionIdentity(crossLane).reason,
    'DEPLOYMENT_IDENTITY_MISMATCH');
  const invalidName = evidenceFixture();
  invalidName.sourceRun.name = 'Deploy / Identity (staging) extra';
  invalidName.sourceRun.display_title = invalidName.sourceRun.name;
  assert.equal(evaluatePromotionIdentity(invalidName).reason,
    'DEPLOYMENT_IDENTITY_MISMATCH');
  const storedLane = evidenceFixture();
  storedLane.sourceRun.name = 'Deploy / Identity (staging-01)';
  storedLane.sourceRun.display_title = 'Deploy / Identity (staging-01)';
  storedLane.receipt.provenance.verified_source.run_environment = 'staging-01';
  storedLane.receipt.execution_id = '9'.repeat(64);
  assert.equal(evaluatePromotionIdentity(storedLane).reason,
    'DEPLOYMENT_IDENTITY_MISMATCH');

  const rejected = (mutate, reason) => {
    const evidence = evidenceFixture();
    mutate(evidence);
    const result = evaluatePromotionIdentity(evidence);
    assert.equal(result.ok, false);
    assert.equal(result.reason, reason, result.message);
  };
  rejected((next) => { delete next.receipt.role_contract; },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => {
    next.receipt.role_contract.roles = ['agent', 'server', 'ui'];
  }, 'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => {
    next.receipt.images = next.receipt.images.slice(0, 3);
    next.receipt.workloads = next.receipt.workloads.slice(0, 3);
  }, 'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.receipt.source_sha = '9'.repeat(40); },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.index.target_sha = '9'.repeat(40); },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.sourceRun.event = 'push'; },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.sourceRun.head_branch = 'staging'; },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.sourceRun.conclusion = 'failure'; },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.sourceJobs.jobs[0].steps.pop(); },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.artifacts.artifacts[0].name = 'unexpected'; },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.buildRun.head_sha = '9'.repeat(40); },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.buildJobs.jobs[0].steps = []; },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.buildArtifacts.artifacts[0].digest = 'sha256:' + '9'.repeat(64); },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => { next.receipt.build.artifact_id = 999; },
    'DEPLOYMENT_IDENTITY_MISMATCH');
  rejected((next) => {
    next.gitops.coreText = next.gitops.coreText.replace('agent-abcdef1', 'agent-deadbee');
  }, 'SUPERSEDED');
  rejected((next) => {
    next.gitops.supplementalOverlays[0].kustomizationText =
      next.gitops.supplementalOverlays[0].kustomizationText.replace('mcp-abcdef1', 'mcp-deadbee');
  }, 'SUPERSEDED');
  rejected((next) => {
    next.identityRuns.push({ id: 801, run_attempt: 1, status: 'in_progress',
      conclusion: null, event: 'workflow_run', environment_id: 'staging' });
  }, 'DEPLOYMENT_ATTESTATION_PENDING');
  rejected((next) => {
    next.identityRuns.push({ id: 801, run_attempt: 1, status: 'completed',
      conclusion: 'failure', event: 'workflow_run', environment_id: 'staging' });
  }, 'DEPLOYMENT_NOT_READY');
  rejected((next) => {
    next.identityRuns.push({ id: 801, run_attempt: 1, status: 'completed',
      conclusion: 'success', event: 'workflow_run', environment_id: 'staging' });
  }, 'DEPLOYMENT_ATTESTATION_PENDING');
  const otherLane = evidenceFixture();
  otherLane.identityRuns.push({ id: 802, run_attempt: 1, status: 'completed',
    conclusion: 'failure', event: 'workflow_dispatch', environment_id: 'staging-01' });
  assert.equal(evaluatePromotionIdentity(otherLane).ok, true,
    'another lane\'s failed observation is not staging evidence');
  rejected((next) => { next.now = '2026-12-02T15:00:00Z'; },
    'DEPLOYMENT_ATTESTATION_PENDING');
  rejected((next) => {
    next.receipt.observed_at = '2026-12-01T15:00:00Z';
  }, 'DEPLOYMENT_IDENTITY_MISMATCH'); // execution id no longer matches the new bytes

  const notPresent = evaluateCollectedPromotionIdentity({ present: false,
    reason: 'DEPLOYMENT_ATTESTATION_PENDING' });
  assert.equal(notPresent.ok, false);
  assert.equal(notPresent.reason, 'DEPLOYMENT_ATTESTATION_PENDING');
  const staleStatus = revalidatePromotionIdentity({
    present: true,
    evidence: evidenceFixture(),
  }, { execution_id: '9'.repeat(64), current_gitops_revision: 'b'.repeat(40),
    source_sha: fixture.source });
  assert.equal(staleStatus.reason, 'STALE_REQUIRED_STATUS');
  const changedTarget = revalidatePromotionIdentity({
    present: true,
    evidence: evidenceFixture(),
  }, { execution_id: positive.evidence.execution_id,
    current_gitops_revision: 'c'.repeat(40), source_sha: fixture.source });
  assert.equal(changedTarget.reason, 'SUPERSEDED');
  const current = revalidatePromotionIdentity({
    present: true,
    evidence: evidenceFixture(),
  }, positive.evidence);
  assert.equal(current.ok, true);

  // #4798: the real collector must read the authenticated source from
  // validateStoredRecord's returned {item, source}; the validated attestation
  // never carries `provenance`. This round-trips the same stored record shape
  // the acceptance-results store serves, so a collector that reads
  // item.provenance fails the self-test instead of failing production with
  // INFRA_UNAVAILABLE on every real four-role receipt.
  {
    const fixture = policyFixture();
    const content = (path, value) => ({
      type: 'file', path, encoding: 'base64',
      size: Buffer.byteLength(JSON.stringify(value)),
      content: Buffer.from(JSON.stringify(value)).toString('base64'),
    });
    const prefix = 'indexes/by-sha/' + fixture.source + '/deployment';
    const indexPath = prefix + '/800-1-staging.json';
    const recordPath = 'runs/2026-11-30/800-1/deployment/staging.json';
    const store = {
      [contentPath(prefix)]: [{ type: 'file', path: indexPath, name: '800-1-staging.json' }],
      [contentPath(indexPath)]: content(indexPath, fixture.index),
      [contentPath(recordPath)]: content(recordPath, fixture.stored),
    };
    const read = (route) => {
      if (route in store) return store[route];
      if (route === 'actions/runs/800') return fixture.sourceRun;
      if (route === 'actions/runs/800/attempts/1/jobs?per_page=100') return fixture.sourceJobs;
      if (route === 'actions/runs/800/artifacts?per_page=100') return fixture.sourceArtifacts;
      if (route === 'actions/runs/900') return fixture.buildRun;
      if (route === 'actions/runs/900/attempts/1/jobs?per_page=100') return fixture.buildJobs;
      if (route === 'actions/runs/900/artifacts?per_page=100') return fixture.buildArtifacts;
      if (route === 'actions/workflows/deploy-identity.yml/runs?per_page=100') {
        return { workflow_runs: [fixture.sourceRun] };
      }
      throw new Error('unexpected collector request: ' + route);
    };
    const git = (args) => {
      if (args[0] === 'fetch') return '';
      if (args[0] === 'rev-parse') return 'b'.repeat(40);
      if (args[0] === 'show') {
        if (args[1].endsWith('nession/kustomization.yaml')) return fixture.core;
        if (args[1].endsWith('mcp/kustomization.yaml')) return fixture.mcpKustomization;
        if (args[1].endsWith('mcp/deployment.yaml')) return fixture.mcpDeployment;
      }
      throw new Error('unexpected collector git call: ' + args.join(' '));
    };
    const collected = collectPromotionIdentity({
      laneSha: fixture.source, read, git, now: '2026-11-30T15:10:00Z',
    });
    assert.equal(collected.present, true,
      'a real stored four-role receipt must be collected, not treated as absent');
    const collectedResult = evaluateCollectedPromotionIdentity(collected);
    assert.equal(collectedResult.ok, true, collectedResult.message);
    assert.equal(collectedResult.reason, 'QUALIFIED');
    assert.equal(collectedResult.evidence.source_run_id, 800);
    assert.equal(collectedResult.evidence.source_run_attempt, 1);
    assert.equal(collectedResult.evidence.execution_id, fixture.stored.execution_id);
    assert.deepEqual(collectedResult.evidence.roles, ['agent', 'server', 'ui', 'mcp']);
  }

  console.log('deployment promotion identity: four-role, source/run/job/artifact, GitOps target, newer-adverse and stale-status fixtures passed');
}

if (process.argv[1]?.endsWith('deployment-promotion-identity.mjs')) {
  if (process.argv[2] === 'self-test') {
    selfTest();
  } else if (process.argv[2] === 'resolve') {
    // Local diagnostics only; the trusted controller uses the exported
    // functions with its authenticated read/git callbacks.
    process.stderr.write('use the exported collectPromotionIdentity/readiness qualify API\n');
    process.exitCode = 2;
  } else {
    console.error('usage: deployment-promotion-identity.mjs self-test');
    process.exitCode = 2;
  }
}
