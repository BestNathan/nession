#!/usr/bin/env node

import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { ISSUE_SESSION_PROFILE, verifyIssueSessionRun, selfTestIssueSessionCase } from './evidence/issue-session-case.mjs';
import { CHROME_STAGING_PROFILE, verifyChromeStagingRun, selfTestChromeStagingCase } from './evidence/chrome-staging-case.mjs';

import {
  applyAcceptanceResultToBody,
  buildAcceptanceContext,
  normalizeAcceptanceCaseResult,
} from './acceptance-executor.mjs';
import { extractSection, isAcceptanceIssue, parseAcceptanceReport, parsePreMergeIssueNumbers } from './requirement-acceptance.mjs';
import { artifactEvidence, validateArtifactEvidence } from './run-record-artifact-evidence.mjs';
import { makeRunIndex } from './run-record-index-contract.mjs';
import { enrichReceipt, sourceRunIdentity as deploymentRunIdentity } from './deployment-attestation-ingest.mjs';
import { completedStep, only, successfulJob } from './evidence/quality-attempt.mjs';
import { verifyDeployedProof } from './deployment-binding-lookup.mjs';
import { CORE_ROLES as DEPLOYMENT_ROLES, deployedApplicationCaseBlocker, requiredRolesForEnvironment } from './deployment-identity-policy.mjs';

export { verifyDeployedProof };

const RESULTS = new Set(['Pass', 'Fail', 'Pending', 'Error']);
const STAGES = new Set(['pr', 'pre-merge', 'staging', 'post-merge']); // legacy record reads only
const DEPLOYMENT_ENVIRONMENT = /^[a-z][a-z0-9-]{0,62}$/;
const IMAGE_DIGEST = /^sha256:[0-9a-f]{64}$/;
// GitHub evaluates this step name from the original workflow_dispatch inputs;
// target-controlled Case code cannot mutate the GitHub Jobs/Steps API metadata.
const MANUAL_STAGING_STEP = /^Authenticate manual Staging Case ([1-9][0-9]*) (SC-[0-9]{2,}) ([0-9a-f]{40})$/;
const MANUAL_POST_MERGE_STEP = /^Authenticate manual Post-Merge Case ([1-9][0-9]*) (SC-[0-9]{2,}) ([0-9a-f]{40})$/;
const NATIVE_EXECUTE_JOBS = new Set(['execute', 'execute-macos', 'execute-macos-self-hosted']);
const EXECUTE_BATCH_STEP = 'Execute selected Cases in one job-scoped batch';
const SELF_HOSTED_LABELS = ['self-hosted', 'macOS', 'ARM64', 'hs-mac'];

function positiveInt(value, label) {
  const n = Number(value);
  if (!Number.isSafeInteger(n) || n <= 0) throw new Error(label + ' must be a positive integer');
  return n;
}

function sha(value, length, label) {
  const text = String(value ?? '').trim().toLowerCase();
  if (!new RegExp('^[0-9a-f]{' + length + '}$').test(text)) {
    throw new Error(label + ' must be a ' + length + '-character hex digest');
  }
  return text;
}

function singleLine(value, label) {
  const text = String(value ?? '').trim();
  if (!text || /[\r\n]/.test(text)) throw new Error(label + ' must be a non-empty single line');
  return text;
}

function aggregate(verifiers) {
  if (verifiers.some((item) => item.result === 'Error')) return 'Error';
  if (verifiers.some((item) => item.result === 'Fail')) return 'Fail';
  if (verifiers.some((item) => item.result === 'Pending')) return 'Pending';
  return verifiers.length > 0 && verifiers.every((item) => item.result === 'Pass')
    ? 'Pass'
    : 'Pending';
}

export function validateCaseRecord(raw) {
  if (!raw || typeof raw !== 'object') throw new Error('Case record must be an object');
  if (Number(raw.schema_version) !== 1 || raw.kind !== 'acceptance_case_result') {
    throw new Error('unsupported Case record schema');
  }
  const issue = positiveInt(raw.issue, 'issue');
  const criterion = String(raw.criterion ?? '').trim().toUpperCase();
  if (!/^SC-\d{2,}$/.test(criterion)) throw new Error('invalid Case criterion');
  const stage = String(raw.stage ?? '').trim();
  if (!STAGES.has(stage)) throw new Error('invalid Case stage');
  const targetSha = sha(raw.target_sha, 40, 'target_sha');
  const caseRevision = sha(raw.case_revision, 40, 'case_revision');
  if (caseRevision !== targetSha) {
    throw new Error('source-aligned Case revision must equal target_sha');
  }
  const caseTreeSha = sha(raw.case_tree_sha, 40, 'case_tree_sha');
  const contractSha256 = sha(raw.contract_sha256, 64, 'contract_sha256');
  const executionId = sha(raw.execution_id, 64, 'execution_id');
  const runId = positiveInt(raw.run_id, 'run_id');
  const runAttempt = positiveInt(raw.run_attempt, 'run_attempt');
  // A deployed proof binds the Case to one attested environment and immutable
  // deployment identity. It is optional for legacy branch-stage records and
  // required only when the SC's plan says `when: deployed`.
  let deployment = null;
  if (raw.deployment !== undefined && raw.deployment !== null) {
    const block = raw.deployment;
    if (typeof block !== 'object' || Array.isArray(block)) {
      throw new Error('deployment binding must be an object');
    }
    const environmentId = String(block.environment_id ?? '');
    if (!DEPLOYMENT_ENVIRONMENT.test(environmentId)) {
      throw new Error('invalid deployment environment_id');
    }
    if (block.deployed_source_sha !== targetSha) {
      throw new Error('deployment source SHA must equal the Case target_sha');
    }
    const attestationExecutionId = sha(
      block.attestation_execution_id, 64, 'attestation_execution_id');
    const gitopsRevision = sha(block.gitops_revision, 40, 'gitops_revision');
    const identitySchema = block.identity_schema === undefined
      ? 1 : Number(block.identity_schema);
    if (![1, 2].includes(identitySchema)) {
      throw new Error('deployment identity_schema is invalid');
    }
    let roles;
    if (identitySchema === 2) {
      roles = requiredRolesForEnvironment(environmentId);
      if (block.roles !== undefined &&
          (!Array.isArray(block.roles) || block.roles.length !== roles.length ||
            !roles.every((role) => block.roles.includes(role)))) {
        throw new Error('deployment roles do not match the registered environment contract');
      }
    } else {
      if (block.roles !== undefined &&
          (!Array.isArray(block.roles) || block.roles.length !== DEPLOYMENT_ROLES.length ||
            !DEPLOYMENT_ROLES.every((role) => block.roles.includes(role)))) {
        throw new Error('legacy deployment binding must contain the core roles only');
      }
      roles = [...DEPLOYMENT_ROLES];
    }
    const digests = block.image_digests;
    if (!digests || typeof digests !== 'object' || Array.isArray(digests)) {
      throw new Error('deployment image_digests must be an object');
    }
    const unknown = Object.keys(digests).filter((role) => !roles.includes(role));
    if (unknown.length) throw new Error('unknown deployment image role');
    const normalized = {};
    for (const role of roles) {
      const value = String(digests[role] ?? '');
      if (!IMAGE_DIGEST.test(value)) {
        throw new Error(role + ' deployment image digest is not immutable');
      }
      normalized[role] = value;
    }
    deployment = {
      environment_id: environmentId,
      deployed_source_sha: targetSha,
      attestation_execution_id: attestationExecutionId,
      gitops_revision: gitopsRevision,
      ...(identitySchema === 2 ? { identity_schema: 2, roles: [...roles] } : {}),
      image_digests: normalized,
    };
  }
  if (raw.evidence !== undefined) {
    validateArtifactEvidence(raw.evidence, {
      mode: 'acceptance', run_id: runId, run_attempt: runAttempt,
      source_record_sha256: raw.provenance?.source_result_sha256,
      workflow_url: raw.provenance?.workflow_url,
    });
  }
  const result = String(raw.result ?? '');
  if (!RESULTS.has(result)) throw new Error('invalid Case result: ' + result);
  if (!Array.isArray(raw.verifiers) || raw.verifiers.length === 0) {
    throw new Error('Case record requires verifier outcomes');
  }
  for (const [index, verifier] of raw.verifiers.entries()) {
    if (!['browser', 'protocol', 'runtime'].includes(String(verifier.type))) {
      throw new Error('invalid verifier type at index ' + index);
    }
    if (!RESULTS.has(String(verifier.result))) {
      throw new Error('invalid verifier result at index ' + index);
    }
    for (const [evidenceIndex, evidence] of (verifier.evidence ?? []).entries()) {
      singleLine(evidence.type, 'verifier evidence type ' + index + '/' + evidenceIndex);
      singleLine(evidence.value, 'verifier evidence value ' + index + '/' + evidenceIndex);
    }
    if (verifier.result === 'Pass' && (!Array.isArray(verifier.evidence) || verifier.evidence.length === 0)) {
      throw new Error('passing verifier requires concrete evidence');
    }
  }
  const aggregated = aggregate(raw.verifiers);
  if (result !== aggregated) {
    throw new Error('Case result ' + result + ' disagrees with deterministic verifier aggregation ' + aggregated);
  }
  if (result === 'Pass' && raw.infrastructure_status !== 'ready') {
    throw new Error('passing Case requires ready infrastructure');
  }
  singleLine(raw.criterion_text, 'criterion_text');
  singleLine(raw.runtime_profile, 'runtime_profile');

  return {
    ...raw,
    issue,
    criterion,
    stage,
    target_sha: targetSha,
    case_revision: caseRevision,
    case_tree_sha: caseTreeSha,
    contract_sha256: contractSha256,
    execution_id: executionId,
    run_id: runId,
    run_attempt: runAttempt,
    deployment,
  };
}

// Bind untrusted JSON to the actual GitHub workflow_run event before ANY write.
// A digest of user-controlled fields alone is not an attestation.
export function sourceRunIdentity(event, repository, { readCompletedPair = false } = {}) {
  const run = event?.workflow_run;
  // GitHub's completed workflow_run event reports the dynamic run-name in
  // workflow_run.name, not the source workflow's static declaration name.
  // Issue-comment requests intentionally have a comment-bound run title; do
  // not lose their ingestion, but accept only the exact authenticated family.
  const commentRun = /^Comment Case #([1-9][0-9]*) (SC-[0-9]{2,}) comment:([1-9][0-9]*)$/
    .exec(run?.name ?? '');
  const prSmoke = run?.name === 'Acceptance / Case Smoke';
  if (!run || (run.name !== 'Acceptance / Cases' && !commentRun && !prSmoke)) {
    throw new Error('expected a completed Acceptance / Cases or Case Smoke workflow_run event');
  }
  if (prSmoke && run.event !== 'pull_request') {
    throw new Error('PR Case Smoke source must be a pull_request event');
  }
  if (commentRun && (run.event !== 'workflow_dispatch' || run.head_branch !== 'main')) {
    throw new Error('comment-named Case source requires trusted main workflow_dispatch');
  }
  const cancelledMainPair = readCompletedPair && run.conclusion === 'cancelled' &&
    run.name === 'Acceptance / Cases' && run.event === 'push' && run.head_branch === 'main';
  if (run.status !== 'completed' ||
      (!['success', 'failure'].includes(run.conclusion) && !cancelledMainPair) ||
      (prSmoke && run.conclusion !== 'success')) {
    throw new Error('Case source has no authenticated successful PR Smoke or supported terminal Cases conclusion');
  }
  if (run.repository?.full_name !== repository || run.head_repository?.full_name !== repository) {
    throw new Error('source workflow repository mismatch');
  }
  const branch = singleLine(run.head_branch, 'workflow_run.head_branch');
  // GitHub's workflow_run.path uses a repository-relative workflow path.
  // Some metadata variants qualify it with repo and ref. Accept precisely
  // these forms, never a suffix/substring match of attacker-controlled text.
  const definition = singleLine(run.path, 'workflow_run.path');
  const [workflowPath, workflowRef, ...extra] = definition.split('@');
  const canonicalPath = prSmoke ? '.github/workflows/acceptance-case-smoke.yml' :
    '.github/workflows/acceptance-cases.yml';
  const permittedRefs = prSmoke ? ['refs/heads/main', 'refs/heads/staging'] :
    ['refs/heads/' + branch];
  if (extra.length || ![canonicalPath, repository + '/' + canonicalPath].includes(workflowPath) ||
      (workflowRef && !permittedRefs.includes(workflowRef))) {
    throw new Error('unexpected source workflow definition path');
  }
  const sourceSha = sha(run.head_sha, 40, 'workflow_run.head_sha');
  const eventName = singleLine(run.event, 'workflow_run.event');
  if (prSmoke ? eventName !== 'pull_request' : !['push', 'workflow_dispatch'].includes(eventName)) {
    throw new Error('unsupported source workflow event ' + eventName);
  }
  if (!prSmoke && !['staging', 'main'].includes(branch)) {
    throw new Error('source workflow branch not eligible for ingestion: ' + branch);
  }
  return {
    repository,
    run_id: positiveInt(run.id, 'workflow_run.id'),
    run_attempt: positiveInt(run.run_attempt, 'workflow_run.run_attempt'),
    event: eventName,
    head_sha: sourceSha,
    head_branch: branch,
    workflow_id: positiveInt(run.workflow_id, 'workflow_run.workflow_id'),
    ...(prSmoke ? { source_kind: 'pr-smoke' } : {}),
    ...(commentRun ? { comment_case: {
      issue: Number(commentRun[1]), criterion: commentRun[2],
      comment_id: Number(commentRun[3]),
    } } : {}),
  };
}

// GitHub can cancel the unused comment waker after both trusted native jobs
// succeed. In that case require the exact completed attempt and its pair,
// including the ordered combine and artifact upload, from GitHub Jobs.
async function attestCaseRun(event, { repository, token, request }) {
  const source = sourceRunIdentity(event, repository, { readCompletedPair: true });
  if (event.workflow_run.conclusion !== 'cancelled') return source;

  const attempt = '/repos/' + repository + '/actions/runs/' + source.run_id +
    '/attempts/' + source.run_attempt;
  const run = await request(attempt, { token });
  const observed = sourceRunIdentity({ workflow_run: run }, repository, { readCompletedPair: true });
  if (run.conclusion !== 'cancelled' ||
      Object.keys(source).some(key => source[key] !== observed[key])) {
    throw new Error('cancelled Case source attempt disagrees with GitHub');
  }

  const inventory = await request(attempt + '/jobs?per_page=100', { token });
  const remote = inventory.jobs?.filter(job => job.name === 'execute-issue-session') ?? [];
  if (remote.length > 1 || remote.some(job => job.conclusion !== 'skipped' || job.run_id !== source.run_id ||
    job.run_attempt !== source.run_attempt || job.head_sha !== source.head_sha || job.runner_id != null || job.steps?.length)) {
    throw new Error('cancelled native Case has an unexpected executed remote job');
  }
  const jobs = inventory.jobs?.filter(job => job.name !== 'execute-issue-session');
  const total = inventory.total_count - remote.length;
  const expectedNames = total === 3
    ? ['execute', 'execute-macos', 'wake-comment-ingest']
    : total === 4
      ? ['execute', 'execute-macos', 'execute-macos-self-hosted', 'wake-comment-ingest']
      : null;
  if (!expectedNames || !Array.isArray(jobs) || jobs.length !== total || jobs.some(job =>
    !expectedNames.includes(job.name) ||
    job.run_id !== source.run_id || job.run_attempt !== source.run_attempt ||
    job.head_sha !== source.head_sha || job.status !== 'completed' ||
    !Number.isSafeInteger(job.id) || job.id < 1 || !Array.isArray(job.steps)
  ) || new Set(jobs.map(job => job.id)).size !== total ||
      new Set(jobs.map(job => job.name)).size !== total) {
    throw new Error('cancelled Case source lacks an exact completed native pair');
  }

  const linux = jobs.find(job => job.name === 'execute');
  const mac = jobs.find(job => job.name === 'execute-macos');
  const selfHostedMac = jobs.find(job => job.name === 'execute-macos-self-hosted');
  const wake = jobs.find(job => job.name === 'wake-comment-ingest');
  if (!wake || !['skipped', 'cancelled'].includes(wake.conclusion) ||
      wake.runner_id != null || wake.runner_name != null || wake.steps.length !== 0) {
    throw new Error('cancelled Case source has no unexecuted auxiliary job');
  }
  const checkout = 'Checkout exact target SHA';
  const execute = EXECUTE_BATCH_STEP;
  const upload = 'Upload compact Case results';
  const requireSteps = (job, steps, label) => {
    let previous = 0;
    for (const name of steps) {
      const matches = job.steps.filter(step => step.name === name);
      const [step] = matches;
      if (matches.length !== 1 || step.status !== 'completed' || step.conclusion !== 'success' ||
          !Number.isSafeInteger(step.number) || step.number <= previous) {
        throw new Error(label + ' lacks an ordered successful native step: ' + name);
      }
      previous = step.number;
    }
  };
  const unexecuted = (job, label) => {
    if (!['skipped', 'cancelled'].includes(job.conclusion) ||
        job.runner_id != null || job.runner_name != null || job.steps.length !== 0) {
      throw new Error('cancelled Case source has an invalid unexecuted native lane: ' + label);
    }
  };
  if (linux?.conclusion !== 'success' || linux.runner_group_name !== 'GitHub Actions' ||
      !linux.runner_name || linux.labels?.length !== 1 || linux.labels[0] !== 'ubuntu-24.04') {
    throw new Error('cancelled Case source lacks a successful GitHub-hosted native job: ubuntu-24.04');
  }
  requireSteps(linux, [checkout, execute, upload], 'cancelled Case source');
  if (mac?.conclusion !== 'success' && !(total === 4 && mac?.conclusion === 'skipped')) {
    throw new Error('cancelled Case source lacks a successful GitHub-hosted native job: macos-15-intel');
  }
  if (mac.conclusion === 'skipped') {
    unexecuted(mac, 'execute-macos');
  } else {
    if (mac.runner_group_name !== 'GitHub Actions' ||
        !mac.runner_name || mac.labels?.length !== 1 || mac.labels[0] !== 'macos-15-intel') {
      throw new Error('cancelled Case source lacks a successful GitHub-hosted native job: macos-15-intel');
    }
    requireSteps(mac, [checkout, 'Authorize isolated native launchd Case', execute,
      'Download same-run Linux native proof',
      'Combine exact-SHA native Linux and macOS proofs', upload], 'cancelled Case source');
  }
  if (selfHostedMac) {
    if (selfHostedMac.conclusion === 'skipped') {
      unexecuted(selfHostedMac, 'execute-macos-self-hosted');
    } else {
      const labels = Array.isArray(selfHostedMac.labels) ? [...selfHostedMac.labels].sort() : [];
      if (selfHostedMac.conclusion !== 'success' ||
          selfHostedMac.runner_group_name === 'GitHub Actions' ||
          !selfHostedMac.runner_group_name || !selfHostedMac.runner_name ||
          labels.join('\u0000') !== [...SELF_HOSTED_LABELS].sort().join('\u0000')) {
        throw new Error('cancelled Case source lacks a successful isolated self-hosted native job: execute-macos-self-hosted');
      }
      requireSteps(selfHostedMac, [checkout, execute,
        'Download same-run Linux native proof',
        'Combine exact-SHA native Linux and macOS proofs', upload],
      'cancelled Case source self-hosted lane');
    }
  }
  if (mac.conclusion !== 'success' && selfHostedMac?.conclusion !== 'success') {
    throw new Error('cancelled Case source lacks a successful GitHub-hosted or isolated self-hosted native job');
  }
  const completedNativePair = {
    linux_job_id: linux.id,
    macos_job_id: mac.conclusion === 'success' ? mac.id : selfHostedMac.id,
  };
  if (selfHostedMac?.conclusion === 'success') {
    completedNativePair.macos_self_hosted_job_id = selfHostedMac.id;
  }
  return { ...source, completed_native_pair: completedNativePair };
}

/**
 * Convert a bot-origin explicit wake into an authenticated source event.
 * GITHUB_TOKEN dispatches do not produce a recursive workflow_run event; the
 * Case producer wakes us only after both source execution jobs have settled.
 * A run ID is a locator, NEVER permission to ingest an artifact.
 */
export async function resolveCaseIngestSourceEvent(event, {
  repository, token, request = githubRequest, pause = sleep,
  actor = process.env.GITHUB_ACTOR, ref = process.env.GITHUB_REF,
} = {}) {
  if (event?.workflow_run) {
    const source = await attestCaseRun(event, { repository, token, request });
    return { event, source };
  }

  if (event?.repository?.full_name !== repository ||
      event?.action !== 'nession-comment-case-ingest' ||
      event?.sender?.login !== 'github-actions[bot]' ||
      actor !== 'github-actions[bot]' || ref !== 'refs/heads/main' ||
      !event?.client_payload || Array.isArray(event.client_payload) ||
      Object.keys(event.client_payload).length !== 1 ||
      !Object.hasOwn(event.client_payload, 'source_run_id')) {
    throw new Error('Case Ingest dispatch requires the exact bot-owned main source-run locator');
  }
  const runId = positiveInt(event.client_payload.source_run_id, 'source_run_id');
  let run = null;
  for (let attempt = 0; attempt < 25; attempt += 1) {
    run = await request('/repos/' + repository + '/actions/runs/' + runId, { token });
    if (run?.status === 'completed') break;
    if (attempt < 24) await pause(2000);
  }
  if (run?.status !== 'completed') throw new Error('comment Case source Run did not complete within the bounded readback');
  // REST returns static workflow "name" and dynamic "display_title".
  // The original workflow_dispatch input binds the display title; never take
  // this name from the dispatch payload or from uploaded Case JSON.
  const sourceEvent = { workflow_run: { ...run, name: run.display_title } };
  const source = sourceRunIdentity(sourceEvent, repository);
  if (source.run_id !== runId || !source.comment_case ||
      source.event !== 'workflow_dispatch' || source.head_branch !== 'main' ||
      source.run_attempt !== 1 || run.actor?.login !== 'github-actions[bot]') {
    throw new Error('explicit Case Ingest wake is not an authenticated comment-bound bot Run');
  }
  return { event: sourceEvent, source };
}


// An authenticated source-run event (or an owner-authenticated historical
// replay) is not itself permission to project PR acceptance. Re-read the
// immutable GitHub Run, PR, Jobs/Steps, Artifact and required exact-head CI
// before creating a Store record. Source-controlled artifacts supply none of
// these GitHub-side facts.
export async function attestPrSmokeSource(record, source, {
  repository, token, request = githubRequest,
} = {}) {
  const item = validateCaseRecord(record);
  if (source.source_kind !== 'pr-smoke' || source.repository !== repository ||
      source.event !== 'pull_request' || item.stage !== 'pr' || item.deployment ||
      item.result !== 'Pass' || item.target_sha !== source.head_sha ||
      item.run_id !== source.run_id || item.run_attempt !== source.run_attempt) {
    throw new Error('PR Case requires successful, exact-head, Pass-only Smoke provenance');
  }
  const prefix = '/repos/' + repository;
  const run = await request(prefix + '/actions/runs/' + source.run_id, { token });
  const fetched = sourceRunIdentity({ workflow_run: { ...run, name: run?.name } }, repository);
  if (fetched.source_kind !== 'pr-smoke' || fetched.run_id !== source.run_id ||
      fetched.run_attempt !== source.run_attempt || fetched.head_sha !== source.head_sha ||
      fetched.head_branch !== source.head_branch || fetched.workflow_id !== source.workflow_id) {
    throw new Error('PR Case source GitHub Run/Attempt identity changed');
  }

  const linked = Array.isArray(run.pull_requests) && run.pull_requests.length
    ? run.pull_requests
    : await request(prefix + '/commits/' + source.head_sha + '/pulls?per_page=100', { token });
  if (!Array.isArray(linked) || linked.length === 0 || linked.length > 100) {
    throw new Error('PR Case has no bounded GitHub source PR association');
  }
  const associated = [];
  for (const entry of linked) {
    if (!Number.isSafeInteger(entry.number) || entry.number < 1) continue;
    const pr = await request(prefix + '/pulls/' + entry.number, { token });
    if (pr.head?.sha !== source.head_sha ||
        pr.head?.repo?.full_name !== repository ||
        pr.head?.ref !== source.head_branch ||
        pr.base?.repo?.full_name !== repository ||
        !['staging', 'main'].includes(pr.base?.ref) ||
        (pr.state !== 'open' && pr.merged !== true)) continue;
    const started = Date.parse(run.created_at ?? '');
    const opened = Date.parse(pr.created_at ?? '');
    const stopped = pr.merged ? Date.parse(pr.merged_at ?? '') : Infinity;
    if (!Number.isFinite(started) || !Number.isFinite(opened) ||
        started < opened || started > stopped) continue;
    if (!parsePreMergeIssueNumbers(pr.body, repository.split('/')[0],
      repository.split('/')[1], pr.title).includes(item.issue)) continue;
    associated.push(pr);
  }
  if (associated.length !== 1) {
    throw new Error('PR Case Issue/SC is not uniquely bound to an authenticated exact-head PR');
  }
  const pr = associated[0];

  const jobs = await request(prefix + '/actions/runs/' + source.run_id +
    '/attempts/' + source.run_attempt + '/jobs?per_page=100', { token });
  if (!Array.isArray(jobs.jobs) || jobs.total_count > 100) {
    throw new Error('PR Case source Job inventory unavailable or truncated');
  }
  const matches = jobs.jobs.filter(job => job.name === 'case-smoke');
  if (matches.length !== 1) throw new Error('PR Case source execution Job missing or ambiguous');
  const job = matches[0];
  if (job.status !== 'completed' || job.conclusion !== 'success' ||
      job.run_id !== source.run_id || job.run_attempt !== source.run_attempt ||
      job.head_sha !== source.head_sha || !Number.isSafeInteger(job.id) || job.id < 1 ||
      !Array.isArray(job.steps)) {
    throw new Error('PR Case source Job is not an exact-Run/Attempt success');
  }
  for (const name of [
    'Validate canonical Case contracts and generic selection',
    'Select PR-linked Case-method proofs (trusted main policy)',
    'Run selected source-aligned Cases through one job-scoped batch',
    'Run actions/upload-artifact@v4',
  ]) {
    const steps = job.steps.filter(step => step.name === name);
    if (steps.length !== 1 || steps[0].status !== 'completed' ||
        steps[0].conclusion !== 'success') {
      throw new Error('PR Case required GitHub-owned execution step did not pass: ' + name);
    }
  }

  const artifacts = await request(prefix + '/actions/runs/' + source.run_id +
    '/artifacts?per_page=100', { token });
  if (!Array.isArray(artifacts.artifacts) || artifacts.total_count > 100) {
    throw new Error('PR Case source artifact inventory unavailable or truncated');
  }
  const artifactsFound = artifacts.artifacts.filter(a =>
    a.name === 'acceptance-case-smoke-' + source.run_id + '-' + source.run_attempt &&
    a.expired === false && a.size_in_bytes > 0 &&
    (a.workflow_run == null || (a.workflow_run.id === source.run_id &&
      a.workflow_run.head_sha === source.head_sha)));
  if (artifactsFound.length !== 1 || !Number.isSafeInteger(artifactsFound[0].id)) {
    throw new Error('PR Case source artifact is absent, expired or ambiguous');
  }

  // The two independent exact-head CI families are required for PR Case
  // projection, rather than inferring a green state from the Case artifact.
  // GitHub clears run.pull_requests on many merged PRs; after PR identity,
  // merge time, branch and SHA are attested above, historic run association is
  // still source-bound without trusting any PR-authored metadata.
  const checks = await request(prefix + '/actions/runs?head_sha=' +
    source.head_sha + '&event=pull_request&per_page=100', { token });
  if (!Array.isArray(checks.workflow_runs) || checks.total_count > 100) {
    throw new Error('PR Case exact-head required CI inventory unavailable or truncated');
  }
  const required = [
    '.github/workflows/ci-quality.yml',
    '.github/workflows/e2e-tests.yml',
  ];
  const verified = [];
  for (const path of required) {
    const runs = checks.workflow_runs.filter(check =>
      check.path?.split('@')[0] === path &&
      check.event === 'pull_request' &&
      check.head_sha === source.head_sha &&
      check.head_branch === source.head_branch &&
      check.repository?.full_name === repository &&
      check.head_repository?.full_name === repository)
      .sort((a, b) => (b.run_number ?? 0) - (a.run_number ?? 0) ||
        (b.run_attempt ?? 0) - (a.run_attempt ?? 0) || (b.id ?? 0) - (a.id ?? 0));
    const latest = runs[0];
    if (!latest || latest.status !== 'completed' || latest.conclusion !== 'success' ||
        !Number.isSafeInteger(latest.id) || !Number.isSafeInteger(latest.run_attempt) ||
        Date.parse(latest.created_at ?? '') < Date.parse(pr.created_at ?? '') ||
        (pr.merged && Date.parse(latest.created_at ?? '') > Date.parse(pr.merged_at ?? ''))) {
      throw new Error('PR Case lacks completed exact-head required CI: ' + path);
    }
    verified.push(latest.id);
  }
  return { ...source, pr_binding: {
    pr_number: pr.number, issue: item.issue, head_sha: source.head_sha,
    case_job_id: job.id, artifact_id: artifactsFound[0].id,
    quality_run_id: verified[0], e2e_run_id: verified[1],
  } };
}

// Lane-aware proof boundary: a `when: deployed` criterion is eligible only
// with a deployment binding for its declared environment. Legacy branch-stage
// criteria keep their exact behaviour and must not carry a deployment block.
export function assertDeploymentBinding(record, planEntry) {
  const item = validateCaseRecord(record);
  if (planEntry?.when !== 'deployed') {
    if (item.deployment) {
      throw new Error('deployment proof is only valid for a when:deployed criterion');
    }
    return item;
  }
  if (!item.deployment) {
    throw new Error('deployed criterion requires a deployment proof binding');
  }
  const environment = String(planEntry.environment ?? '');
  if (!DEPLOYMENT_ENVIRONMENT.test(environment)) {
    throw new Error('deployed criterion has an invalid environment');
  }
  if (item.deployment.environment_id !== environment) {
    throw new Error('cross-lane deployment proof: ' +
      item.deployment.environment_id + ' != ' + environment);
  }
  return item;
}

export function assertSourceBoundRecord(record, source) {
  const item = assertRunIdentity(record, source);
  if (source.source_kind === 'pr-smoke') {
    const binding = source.pr_binding;
    if (source.event !== 'pull_request' || item.stage !== 'pr' ||
        item.deployment || item.target_sha !== source.head_sha ||
        !binding || binding.issue !== item.issue ||
        binding.head_sha !== item.target_sha ||
        !Number.isSafeInteger(binding.pr_number) || binding.pr_number < 1 ||
        !Number.isSafeInteger(binding.case_job_id) || binding.case_job_id < 1 ||
        !Number.isSafeInteger(binding.artifact_id) || binding.artifact_id < 1 ||
        !Number.isSafeInteger(binding.quality_run_id) || binding.quality_run_id < 1 ||
        !Number.isSafeInteger(binding.e2e_run_id) || binding.e2e_run_id < 1) {
      throw new Error('PR Case source has no authenticated exact-head PR/CI/Case binding');
    }
    return assertExecutionIdentity(item);
  }
  if (item.stage === 'pr' || item.stage === 'pre-merge') {
    throw new Error('PR Case record requires the authenticated Smoke source family');
  }
  // A trusted-main workflow_dispatch can target a different Staging commit.
  // The binding is NOT taken from the Case artifact: attestCaseRecord first
  // reads its GitHub-owned pre-target step identity at this exact Run/Attempt.
  const manual = source.event === 'workflow_dispatch' &&
    source.head_branch === 'main' && !item.deployment &&
    (item.stage === 'staging' ||
      (item.stage === 'post-merge' && item.target_sha !== source.head_sha));
  if (manual) {
    const binding = source.dispatch_binding;
    if (!binding || binding.stage !== item.stage ||
        binding.target_sha !== item.target_sha ||
        binding.issue !== item.issue || binding.criterion !== item.criterion ||
        !Number.isSafeInteger(binding.job_id) || binding.job_id < 1 ||
        !Number.isSafeInteger(binding.step_number) || binding.step_number < 1) {
      throw new Error('manual Staging Case target is not bound to authenticated dispatch inputs');
    }
  } else {
    // Push and ordinary main-head manual records keep the strict existing
    // branch-head binding. Deployed records have their own attestation owner.
    if (item.target_sha !== source.head_sha) {
      throw new Error('Case target SHA is not the authenticated source workflow head');
    }
    const expectedStage = source.head_branch === 'main' ? 'post-merge' : 'staging';
    if (item.stage !== expectedStage) {
      throw new Error('Case stage disagrees with authenticated workflow source branch');
    }
  }
  return assertExecutionIdentity(item);
}

/** The triggering run identity a Case record must belong to. */
function assertRunIdentity(record, source) {
  const item = validateCaseRecord(record);
  if (item.run_id !== source.run_id || item.run_attempt !== source.run_attempt) {
    throw new Error('Case record run identity disagrees with triggering workflow_run');
  }
  if (source.comment_case && (item.issue !== source.comment_case.issue ||
      item.criterion !== source.comment_case.criterion)) {
    throw new Error('Case record Issue/SC differs from GitHub-authenticated comment Run name');
  }
  return item;
}

/** The deterministic execution digest, checked for every source-bound record. */
function caseExecutionId(item) {
  const canonical = JSON.stringify({
    schema_version: 1,
    run_id: item.run_id,
    run_attempt: item.run_attempt,
    target_sha: item.target_sha,
    issue: item.issue,
    criterion: item.criterion,
    contract_sha256: item.contract_sha256,
    case_tree_sha: item.case_tree_sha,
  });
  return crypto.createHash('sha256').update(canonical).digest('hex');
}

function assertExecutionIdentity(item) {
  if (item.execution_id !== caseExecutionId(item)) {
    throw new Error('Case execution_id does not match canonical source identity digest');
  }
  return item;
}

/**
 * Source binding for an explicit `when: deployed` run (#2614).
 *
 * A `workflow_dispatch` run reports the ref's tip as `workflow_run.head_sha`,
 * never the deployed source SHA the operator asked it to verify — so the
 * branch-head rule above cannot authenticate a deployed record. The deployment
 * attestation replaces it: the record must carry a binding that
 * `verifyDeployedProof` re-derives byte-for-byte from the trusted store for
 * the same environment, source SHA, GitOps revision and all three image
 * digests. Run identity and the execution digest are still required.
 */
export function assertDeployedSourceRecord(record, source, deploymentRecords) {
  const item = assertRunIdentity(record, source);
  if (item.stage !== 'post-merge') {
    throw new Error('deployed Case record must use the post-merge compatibility stage');
  }
  if (!item.deployment) {
    throw new Error('deployed Case record requires a deployment proof binding');
  }
  if (!Array.isArray(deploymentRecords)) {
    throw new Error('deployed Case attestation requires trusted deployment records');
  }
  verifyDeployedProof(item, deploymentRecords);
  return assertExecutionIdentity(item);
}

/**
 * Derive manual merged-branch targets independently of untrusted Case JSON.
 * Staging and historical Main use two separately pinned SHAs; Main-head runs
 * preserve the old strict equality rule without requiring a new binding.
 * Unlike logs or uploaded artifacts, Jobs/Steps names are evaluated by GitHub
 * from original workflow_dispatch inputs in the trusted-main workflow. The
 * step must succeed BEFORE the exact-target checkout / untrusted execution.
 */
export async function attestManualStagingSource(record, source, {
  repository, token, request = githubRequest,
} = {}) {
  const item = validateCaseRecord(record);
  if (source.event !== 'workflow_dispatch' || source.head_branch !== 'main' ||
      item.deployment) return source;
  const dualSha = item.stage === 'staging' ||
    (item.stage === 'post-merge' && item.target_sha !== source.head_sha);
  if (!dualSha && !source.comment_case) return source;
  if (source.comment_case && !['staging', 'post-merge'].includes(item.stage)) {
    throw new Error('comment Case must target an eligible merged stage');
  }
  const manualPrefix = item.stage === 'staging'
    ? 'Authenticate manual Staging Case ' : 'Authenticate manual Post-Merge Case ';
  const manualPattern = item.stage === 'staging' ? MANUAL_STAGING_STEP : MANUAL_POST_MERGE_STEP;
  if (source.repository !== repository) throw new Error('manual Case repository mismatch');
  const jobs = await request('/repos/' + repository +
    '/actions/runs/' + source.run_id + '/attempts/' + source.run_attempt +
    '/jobs?per_page=100', { token });
  if (!Array.isArray(jobs?.jobs) || jobs.jobs.length > 100) {
    throw new Error('manual Case GitHub source job readback is unavailable or unbounded');
  }
  const matches = [];
  let authenticatedCommentJobs = 0;
  for (const job of jobs.jobs) {
    if (!NATIVE_EXECUTE_JOBS.has(job.name) || job.conclusion === 'skipped') continue;
    if (job.run_id !== source.run_id || job.run_attempt !== source.run_attempt ||
        job.head_sha !== source.head_sha || job.status !== 'completed' ||
        !['success', 'failure'].includes(job.conclusion) ||
        !Number.isSafeInteger(job.id) || job.id < 1 ||
        !Array.isArray(job.steps)) {
      throw new Error('manual Case GitHub source job identity is unverified');
    }
    const checkoutIndex = job.steps.findIndex(step => step.name === 'Checkout exact target SHA');
    if (source.comment_case) {
      const commentSteps = job.steps.map((step, index) => ({ step, index })).filter(
        ({ step }) => step.name === 'Verify original human Case comment and source-bound target');
      if (commentSteps.length !== 1 || commentSteps[0].index >= checkoutIndex ||
          commentSteps[0].step.status !== 'completed' ||
          commentSteps[0].step.conclusion !== 'success') {
        throw new Error('original human comment was not authenticated before target checkout');
      }
      authenticatedCommentJobs += 1;
    }
    if (!dualSha) continue;
    // A manual macOS dispatch schedules both host lanes. Only the lane that
    // actually executed its Case batch owns the requested Case; the other
    // lane authenticates the same dispatch but skips its batch as an empty
    // no-op. GitHub step metadata distinguishes them.
    const batchExecuted = job.steps.some(step =>
      step.name === EXECUTE_BATCH_STEP && step.status === 'completed' &&
      ['success', 'failure'].includes(String(step.conclusion)));
    if (!batchExecuted) continue;
    for (const [index, step] of job.steps.entries()) {
      if (!String(step.name ?? '').startsWith(manualPrefix)) continue;
      const fields = manualPattern.exec(step.name);
      if (!fields || index >= checkoutIndex ||
          step.status !== 'completed' || step.conclusion !== 'success' ||
          !Number.isSafeInteger(step.number) || step.number < 1) {
        throw new Error('manual Case target dispatch step is invalid or executed after target checkout');
      }
      matches.push({
        target_sha: fields[3], stage: item.stage, issue: Number(fields[1]),
        criterion: fields[2], job_id: job.id, step_number: step.number,
      });
    }
  }
  if (source.comment_case && authenticatedCommentJobs === 0) {
    throw new Error('no authenticated original human comment Case source job');
  }
  if (!dualSha) return source;
  if (matches.length !== 1) throw new Error('missing or ambiguous authenticated manual ' +
    item.stage + ' target step');
  return { ...source, dispatch_binding: matches[0] };
}

// A rollout attestation proves identity and readiness. Current Case execution
// profiles run an isolated local stack, which cannot observe the deployed
// application. Keep historical record validation available for readback.
function requireDeployedApplicationEvidence(item) {
  const blocker = deployedApplicationCaseBlocker(item.deployment?.environment_id);
  if (blocker) throw new Error(blocker);
}

const stagingMcpCaseKind = 'remote-staging-mcp';

function stagingMcpInputs(raw) {
  const {observation_run, end_run, target_sha, issue_criterion} = raw ?? {};
  const runAttempt = /^[1-9]\d*\/[1-9]\d*$/;
  if (!runAttempt.test(observation_run ?? '') || !runAttempt.test(end_run ?? '') ||
      !/^[a-f0-9]{40}$/.test(target_sha ?? '') ||
      !/^[1-9]\d*\/SC-\d{2,}$/.test(issue_criterion ?? '')) {
    throw new Error('remote Staging Case requires exact Run/Attempts, deployed SHA and Issue/SC');
  }
  return {observation_run, end_run, target_sha, issue_criterion};
}

async function stagingMcpHandoff(event, {repository, token, request = githubRequest}) {
  const source = deploymentRunIdentity(event, repository);
  const prefix = '/repos/' + repository + '/actions/runs/';
  const attemptPath = prefix + source.run_id + '/attempts/' + source.run_attempt;
  const run = await request(attemptPath, {token});
  assert.deepEqual(deploymentRunIdentity({workflow_run: run}, repository), source);
  assert.equal(source.run_environment, 'staging');
  assert.equal(run.event, 'workflow_dispatch');
  assert.equal(run.actor?.id, 26139217);
  assert.equal(run.triggering_actor?.id, 26139217);
  const jobs = await request(attemptPath + '/jobs?per_page=100', {token});
  assert.ok(jobs.jobs.length === jobs.total_count && jobs.total_count < 100, 'incomplete end Run inventory');
  const candidates = jobs.jobs.filter(job => job.name === 'staging-mcp-case-handoff' &&
    job.conclusion !== 'skipped');
  if (!candidates.length) return null;
  const job = only(candidates, 'Staging MCP Case handoff');
  successfulJob(job, run);
  const prefixStep = 'Bind Staging MCP observation ';
  const marker = only(job.steps.filter(step => step.name.startsWith(prefixStep)), 'Case handoff binding step');
  completedStep(job, marker.name);
  const [observationRun, issueCriterion, targetSha, ...extra] = marker.name.slice(prefixStep.length).split(' ');
  assert.equal(extra.length, 0, 'ambiguous Case handoff');
  return stagingMcpInputs({observation_run: observationRun, issue_criterion: issueCriterion,
    target_sha: targetSha, end_run: source.run_id + '/' + source.run_attempt});
}

async function waitForEndStagingRecord(input, {repository, token}) {
  // The Deployment Identity writer and this reader observe the same source
  // completion event. Wait only for the exact end Run's immutable SHA index.
  const suffix = input.end_run.replace('/', '-') + '-staging.json';
  const path = '/repos/' + repository + '/contents/indexes/by-sha/' + input.target_sha +
    '/deployment/' + suffix + '?ref=acceptance-results';
  for (let attempt = 1; attempt <= 20; attempt += 1) {
    try {
      await githubRequest(path, {token});
      return;
    } catch (error) {
      if (!String(error.message).includes(' failed: 404 ') || attempt === 20) throw error;
    }
    await sleep(5000);
  }
}

// Materialize a result from the trusted application assertion and both
// deployment receipts. No uploaded Case JSON can attest itself on this path.
async function readStagingMcpCase(raw, {repository, token, request = githubRequest, requirePending = false}) {
  assert.equal(repository, 'BestNathan/nession');
  const input = stagingMcpInputs(raw);
  const [endRun, endAttempt] = input.end_run.split('/');
  const final = await request('/repos/' + repository + '/actions/runs/' + endRun + '/attempts/' + endAttempt, {token});
  const handoff = await stagingMcpHandoff({workflow_run: final}, {repository, token, request});
  assert.deepEqual(handoff, input, 'end Run does not authenticate these exact Case inputs');
  const [{readStagingMcpCaseBinding}, {readStagingMcpObservation}] = await Promise.all([
    import('./evidence/staging-mcp-case-binding.mjs'), import('./evidence/staging-mcp-observation.mjs'),
  ]);
  const [runId] = input.observation_run.split('/');
  const binding = await readStagingMcpCaseBinding({locator: input.issue_criterion,
    target: input.target_sha, runId, requirePending, get: path => request(path, {token})});
  const observation = readStagingMcpObservation(input.observation_run, input.end_run, input.target_sha, binding);
  const source = {...observation.source, source_kind: stagingMcpCaseKind, remote_mcp_inputs: input,
    assertion_artifact: observation.assertion_artifact, start_record: observation.start_record,
    end_record: observation.end_record,
    ...(observation.deployment_demand ? {deployment_demand: observation.deployment_demand} : {})};
  const record = {
    schema_version: 1, kind: 'acceptance_case_result',
    issue: binding.issue, criterion: binding.criterion, criterion_text: binding.criterion_text,
    stage: 'post-merge', target_sha: input.target_sha,
    case_revision: input.target_sha, case_tree_sha: binding.case_tree_sha,
    contract_sha256: binding.contract_sha256,
    run_id: observation.initial_run, run_attempt: observation.initial_attempt,
    runtime_profile: 'remote-staging', result_policy: 'all-pass', result: 'Pass',
    infrastructure_status: 'ready', infrastructure_error: null,
    started_at: observation.started_at, finished_at: observation.completed_at,
    duration_ms: Date.parse(observation.completed_at) - Date.parse(observation.started_at),
    verifiers: [{type: 'protocol', entry: 'assertion.json', result: 'Pass',
      summary: 'Authenticated Staging tools/list returned the expected read capability; anonymous invocation returned 401',
      evidence: [{type: 'artifact', value: 'MCP catalog assertion ' + observation.assertion_artifact.id +
        ' (' + observation.assertion_artifact.digest + ')'}]}],
    deployment: observation.deployment,
  };
  return {item: validateCaseRecord({...record, execution_id: caseExecutionId(record)}), source};
}

async function readStoredStagingMcpCase(durablePath, {repository, token, request}) {
  const prefix = '/repos/' + repository + '/';
  const stored = await request(prefix + 'contents/' + durablePath + '?ref=acceptance-results', {token});
  assert.equal(stored.path, durablePath);
  assert.equal(stored.encoding, 'base64');
  assert.ok(stored.size > 0 && stored.size < 65536);
  const bytes = Buffer.from(stored.content, 'base64');
  assert.equal(bytes.length, stored.size);
  assert.equal(crypto.createHash('sha1').update('blob ' + bytes.length + '\0')
    .update(bytes).digest('hex'), stored.sha, 'remote Case blob identity mismatch');
  return validateCaseRecord(JSON.parse(bytes));
}

async function authenticateStoredStagingMcpCase(item, {repository, token, request}, alreadyRead = false) {
  const durablePath = recordPath(item);
  const source = item.provenance?.verified_source;
  assert.equal(source?.source_kind, stagingMcpCaseKind, 'remote Case has no verified source');
  if (!alreadyRead) {
    const stored = await readStoredStagingMcpCase(durablePath, {repository, token, request});
    assert.deepEqual(stored, item, 'remote Case differs from immutable Store');
  }
  const recomputed = await readStagingMcpCase(source.remote_mcp_inputs, {repository, token, request});
  assert.deepEqual(enrichCaseRecord(recomputed.item, {workflowUrl: 'https://github.com/' + repository +
    '/actions/runs/' + item.run_id, recordPath: durablePath, source: recomputed.source}), item);
}

function stagingMcpClosureLocator(evidence, environment = "staging") {
  const source = /^run ([1-9]\d*); ref ([a-f0-9]{40}); source case-runner; deployment (staging(?:-0[12])?); /.exec(evidence);
  const records = [...String(evidence ?? '').matchAll(/; record: (runs\/\d{4}-\d{2}-\d{2}\/[1-9]\d*-[1-9]\d*\/[1-9]\d*\/SC-\d{2,}\.json)(?=;)/g)];
  if (!source || source[3] !== environment || records.length !== 1) return null;
  return {run: Number(source[1]), target: source[2], path: records[0][1]};
}

export async function verifyStagingMcpCaseForClosure(issue, criterion, row, options) {
  assert.equal(row?.result, 'Pass', 'deployed Case closure requires a Pass');
  const locator = stagingMcpClosureLocator(row.evidence);
  assert.ok(locator, 'deployed Case row lacks its exact immutable result locator');
  const item = await readStoredStagingMcpCase(locator.path, options);
  assert.equal(recordPath(item), locator.path);
  assert.equal(item.issue, issue);
  assert.equal(item.criterion, criterion);
  assert.equal(item.run_id, locator.run);
  assert.equal(item.target_sha, locator.target);
  assert.equal(item.deployment?.environment_id, 'staging');
  assert.equal(item.result, 'Pass');
  if (item.runtime_profile === CHROME_STAGING_PROFILE) {
    await authenticateStoredChromeStaging(item, options, true);
    return item.target_sha;
  }
  assert.equal(item.runtime_profile, 'remote-staging');
  await authenticateStoredStagingMcpCase(item, options, true);
  return item.target_sha;
}

async function authenticateChromeStaging(item, source, {repository, token, request}, requirePending = false) {
  const verified = await verifyChromeStagingRun(item, source, p => request(p, {token}), {requirePending});
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-chrome-staging-case-'));
  try {
    execFileSync('gh', ['run', 'download', String(item.run_id), '--repo', repository,
      '--name', verified.assertion_artifact.name, '--dir', dir], {stdio: 'ignore', timeout: 30000,
      env: {...process.env, GH_TOKEN: token}});
    assert.deepEqual(fs.readdirSync(dir), ['chrome.case.json']);
    const file = path.join(dir, 'chrome.case.json');
    assert.ok(fs.statSync(file).size < 65536);
    const artifact = validateCaseRecord(JSON.parse(fs.readFileSync(file)));
    if (item.provenance) {
      assert.deepEqual(enrichCaseRecord(artifact, {workflowUrl: 'https://github.com/' + repository + '/actions/runs/' + item.run_id,
        recordPath: recordPath(item), source: verified}), item);
    } else assert.deepEqual(artifact, item);
  } finally { fs.rmSync(dir, {recursive: true, force: true}); }
  return verified;
}

async function authenticateStoredChromeStaging(item, options, alreadyRead = false) {
  if (!alreadyRead) assert.deepEqual(await readStoredStagingMcpCase(recordPath(item), options), item);
  const run = await options.request('/repos/' + options.repository + '/actions/runs/' + item.run_id +
    '/attempts/' + item.run_attempt, {token: options.token});
  const source = sourceRunIdentity({workflow_run: run}, options.repository);
  const verified = await authenticateChromeStaging(item, source, options);
  assert.deepEqual(item.provenance?.verified_source, verified);
}

// Download the exact named artifact independently at each trust boundary.
async function authenticateIssueSession(item, source, {repository, token, request}, requirePending = false) {
  const verified = await verifyIssueSessionRun(item, source, p => request(p, {token}), {requirePending});
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-session-case-'));
  try {
    execFileSync('gh', ['run', 'download', String(item.run_id), '--repo', repository,
      '--name', verified.assertion_artifact.name, '--dir', dir], {stdio:'ignore', timeout:30000,
      env:{...process.env, GH_TOKEN:token}});
    assert.deepEqual(fs.readdirSync(dir), ['session.case.json']);
    const file = path.join(dir, 'session.case.json');
    assert.ok(fs.statSync(file).size < 65536);
    const artifact = validateCaseRecord(JSON.parse(fs.readFileSync(file)));
    if (item.provenance) {
      assert.deepEqual(enrichCaseRecord(artifact, {workflowUrl:'https://github.com/' + repository + '/actions/runs/' + item.run_id,
        recordPath:recordPath(item),source:verified}), item);
    } else assert.deepEqual(artifact, item);
  } finally { fs.rmSync(dir, {recursive:true,force:true}); }
  return verified;
}

async function authenticateStoredIssueSession(item, options, alreadyRead = false) {
  if (!alreadyRead) assert.deepEqual(await readStoredStagingMcpCase(recordPath(item), options), item);
  const run = await options.request('/repos/' + options.repository + '/actions/runs/' + item.run_id +
    '/attempts/' + item.run_attempt, {token:options.token});
  const source = sourceRunIdentity({workflow_run:run}, options.repository);
  const verified = await authenticateIssueSession(item, source, options);
  assert.deepEqual(item.provenance?.verified_source, verified);
}

export async function verifyIssueSessionCaseForClosure(issue, criterion, row, options, environment = 'staging-01') {
  assert.equal(row?.result, 'Pass');
  assert.ok(['staging-01', 'staging-02'].includes(environment));
  const locator = stagingMcpClosureLocator(row.evidence, environment);
  assert.ok(locator);
  const item = await readStoredStagingMcpCase(locator.path, options);
  assert.equal(recordPath(item), locator.path);
  assert.equal(item.issue, issue);
  assert.equal(item.criterion, criterion);
  assert.equal(item.run_id, locator.run);
  assert.equal(item.target_sha, locator.target);
  assert.equal(item.deployment.environment_id, environment);
  await authenticateStoredIssueSession(item, options, true);
  return item.target_sha;
}

async function attestCaseRecord(record, {
  event, repository, token, request = githubRequest, deploymentRecords = null,
}) {
  const candidate = validateCaseRecord(record);
  if (event.remote_staging_mcp) {
    const {item, source} = await readStagingMcpCase(event.remote_staging_mcp, {repository, token, request});
    assert.deepEqual(candidate, item, 'remote Case result differs from verified observations');
    return {item: assertDeployedSourceRecord(item, source, deploymentRecords), source};
  }
  const original = await attestCaseRun(event, { repository, token, request });
  if (candidate.runtime_profile === ISSUE_SESSION_PROFILE) {
    const item = assertDeployedSourceRecord(candidate, original, deploymentRecords);
    const source = await authenticateIssueSession(item, original, {repository, token, request}, true);
    return {item, source};
  }
  if (candidate.runtime_profile === CHROME_STAGING_PROFILE) {
    const item = assertDeployedSourceRecord(candidate, original, deploymentRecords);
    const source = await authenticateChromeStaging(item, original, {repository, token, request}, true);
    return {item, source};
  }
  const source = original.source_kind === 'pr-smoke'
    ? await attestPrSmokeSource(candidate, original, { repository, token, request })
    : await attestManualStagingSource(candidate, original, { repository, token, request });
  const item = candidate.deployment
    ? assertDeployedSourceRecord(candidate, source, deploymentRecords)
    : assertSourceBoundRecord(candidate, source);
  requireDeployedApplicationEvidence(item);
  const [owner, repo] = repository.split('/');
  const commit = await request('/repos/' + owner + '/' + repo + '/git/commits/' + item.target_sha, { token });
  const tree = await request('/repos/' + owner + '/' + repo + '/git/trees/' + commit.tree.sha + '?recursive=1', { token });
  if (tree.truncated) throw new Error('source tree listing is truncated; cannot attest Case tree');
  // A source SHA may contain precisely one authoritative Case tree during
  // the canonical migration. Dual paths are ambiguous, not a fallback signal.
  // Never execute the target's Case discovery module in the trusted ingester.
  const caseSuffix = item.issue + '/' + item.criterion;
  const casePaths = [
    'e2e/acceptance/cases/' + caseSuffix,
    'acceptance/cases/' + caseSuffix,
  ];
  const actual = (tree.tree ?? []).filter((entry) =>
    entry.type === 'tree' && casePaths.includes(entry.path));
  if (actual.length !== 1 || actual[0].sha !== item.case_tree_sha) {
    throw new Error('Case Git tree does not match uniquely authenticated source SHA: ' + casePaths.join(' or '));
  }
  return { item, source };
}

export function recordPath(record) {
  const item = validateCaseRecord(record);
  const date = String(item.finished_at ?? item.started_at ?? '').slice(0, 10);
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) throw new Error('Case record requires ISO started_at/finished_at');
  return [
    'runs',
    date,
    item.run_id + '-' + item.run_attempt,
    String(item.issue),
    item.criterion + '.json',
  ].join('/');
}

export function enrichCaseRecord(record, { workflowUrl, recordPath: durablePath, source = null }) {
  const item = validateCaseRecord(record);
  const sourceResultSha256 = crypto
    .createHash('sha256')
    .update(JSON.stringify(item))
    .digest('hex');
  return {
    ...item,
    provenance: {
      ...(item.provenance ?? {}),
      ...(source ? { verified_source: source } : {}),
      workflow_url: singleLine(workflowUrl, 'workflow_url'),
      record_path: singleLine(durablePath, 'record_path'),
      source_result_sha256: sourceResultSha256,
    },
    evidence: artifactEvidence({
      mode: 'acceptance', run_id: item.run_id, run_attempt: item.run_attempt,
      source_record_sha256: sourceResultSha256, workflow_url: workflowUrl,
    }),
  };
}

/**
 * Canonical SHA index compatible with Scenario's indexes/by-sha tree.
 * This is trusted-only: a source Case cannot choose a path or forge metadata.
 */
export function caseIndexPath(record) {
  const item = validateCaseRecord(record);
  return 'indexes/by-sha/' + item.target_sha + '/acceptance/' +
    item.run_id + '-' + item.run_attempt + '-' + item.issue + '-' + item.criterion + '.json';
}
export function caseIndexRecord(record, { deploymentRecords = null } = {}) {
  const item = validateCaseRecord(record);
  const source = item.provenance?.verified_source;
  if (!source || typeof source !== 'object') {
    throw new Error('Case index requires authenticated source workflow identity');
  }
  if (item.deployment) {
    assertDeployedSourceRecord(item, source, deploymentRecords);
  } else {
    assertSourceBoundRecord(item, source);
  }
  const durable = recordPath(item);
  if (item.provenance.record_path !== durable) {
    throw new Error('Case index record path differs from immutable persisted record');
  }
  return makeRunIndex({
    schema_version: 1,
    mode: 'acceptance',
    source,
    record: durable,
    execution_id: item.execution_id,
    target_sha: item.target_sha,
    issue: item.issue,
    criterion: item.criterion,
    stage: item.stage,
    case_tree_sha: item.case_tree_sha,
    contract_sha256: item.contract_sha256,
    // A deployed record's source is bound by the attested deployment, not by
    // the dispatch ref tip (#2614).
    ...(item.deployment ? {
      deployment: {
        environment_id: item.deployment.environment_id,
        source_sha: item.target_sha,
        gitops_revision: item.deployment.gitops_revision,
        attestation_execution_id: item.deployment.attestation_execution_id,
      },
    } : {}),
  });
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function githubRequest(apiPath, { token, method = 'GET', body } = {}) {
  if (!token) throw new Error('GITHUB_TOKEN/GH_TOKEN is required');
  const attempts = 4;
  let lastError = null;

  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    try {
      const response = await fetch('https://api.github.com' + apiPath, {
        method,
        headers: {
          Accept: 'application/vnd.github+json',
          Authorization: 'Bearer ' + token,
          'X-GitHub-Api-Version': '2022-11-28',
          'User-Agent': 'nession-acceptance-case-ingest',
          ...(body ? { 'Content-Type': 'application/json' } : {}),
        },
        body: body ? JSON.stringify(body) : undefined,
      });

      if (response.ok) return response.status === 204 ? null : response.json();

      const detail = await response.text();
      const retriable = response.status === 429 || response.status >= 500;
      const error = new Error(
        'GitHub API ' + method + ' ' + apiPath + ' failed: ' + response.status + ' ' + detail,
      );
      if (!retriable || attempt === attempts) throw error;
      lastError = error;
    } catch (error) {
      lastError = error;
      if (attempt === attempts) throw error;
    }

    await sleep(250 * (2 ** (attempt - 1)));
  }

  throw lastError ?? new Error('GitHub API request failed without an error');
}

async function issueIsAssociatedWithSha(owner, name, issueNumber, targetSha, token, request = githubRequest) {
  const pulls = await request(
    '/repos/' + owner + '/' + name + '/commits/' + targetSha + '/pulls?per_page=100',
    { token },
  );
  for (const pr of pulls ?? []) {
    const numbers = parsePreMergeIssueNumbers(pr.body, owner, name, pr.title);
    if (numbers.includes(issueNumber)) return true;
  }
  return false;
}

async function currentStageSha(owner, name, stage, token, request = githubRequest) {
  const branch = stage === 'staging' ? 'staging' : stage === 'post-merge' ? 'main' : null;
  if (!branch) return null;
  const ref = await request('/repos/' + owner + '/' + name + '/git/ref/heads/' + branch, { token });
  return String(ref.object?.sha ?? '');
}

/**
 * An authenticated Case proves its merged commit, not whatever unrelated
 * commit becomes the branch tip while an async evidence ingest is running.
 *
 * A historical Case can be projected only when its SHA is verified as a
 * strict ancestor of the current branch tip. A successful workflow or a
 * syntactically valid merge SHA alone does NOT establish ancestry.
 */
export function classifyCaseBranchAncestry(target, current, comparison) {
  const targetSha = sha(target, 40, 'target');
  const currentSha = sha(current, 40, 'current');
  if (targetSha === currentSha) return 'exact-head';
  if (!comparison || comparison.status !== 'ahead' ||
      comparison.base_commit?.sha !== targetSha ||
      comparison.merge_base_commit?.sha !== targetSha ||
      !Number.isSafeInteger(comparison.ahead_by) || comparison.ahead_by < 1 ||
      comparison.behind_by !== 0) return 'unproven';
  return 'verified-ancestor';
}

/**
 * Historical merge-SHA proof must not overwrite an existing SC conclusion.
 *
 * A `Pending` row is not a conclusion. The first automatic run records a
 * `run <id>;` prefix, which used to make the row permanently unsupersedable;
 * a release-dependent Case therefore could never pass after an earlier
 * Pending observation. A strictly newer authenticated run may supersede a
 * Pending row; `Pass`/`Fail` rows and older or equal runs never may.
 */
export function historicalCaseMayProject(issueBody, criterion, newRunId) {
  const { rows, errors } = parseAcceptanceReport(extractSection(issueBody, 'Acceptance Report'));
  if (errors.length) return false;
  const previous = rows.get(criterion);
  if (!previous || previous.result.toLowerCase() !== 'pending') return false;
  const previousRun = /^run\s+([1-9]\d*)\s*;/i.exec(previous.evidence)?.[1];
  if (!previousRun) return true;
  const next = Number(newRunId);
  return Number.isSafeInteger(next) && next > Number(previousRun);
}

async function issueSlotGitopsUnchanged(item, currentGitopsSha, { repository, token, request }) {
  if (!item?.issue_session_evidence || !currentGitopsSha) return false;
  try {
    const envId = item.deployment.environment_id;
    const [expectedEntries, currentEntries, poolFile] = await Promise.all([
      request('/repos/' + repository + '/contents/environments/' + envId + '?ref=' + item.deployment.gitops_revision, { token }),
      request('/repos/' + repository + '/contents/environments/' + envId + '?ref=' + currentGitopsSha, { token }),
      request('/repos/' + repository + '/contents/environments/issue-pool.json?ref=' + currentGitopsSha, { token }),
    ]);
    const normalize = entries => Array.isArray(entries) && entries.length > 0
      ? entries.map(x => `${x.name}:${x.type}:${x.sha}`).sort().join('\n') : null;
    const expNorm = normalize(expectedEntries);
    const curNorm = normalize(currentEntries);
    const pool = JSON.parse(Buffer.from(poolFile.content, 'base64').toString('utf8'));
    const slot = pool.slots?.find(x => x.environment_id === envId);
    return Boolean(
      expNorm && curNorm === expNorm &&
      slot?.state === 'allocated' &&
      slot?.owner_issue === item.issue &&
      slot?.allocation_id === item.issue_session_evidence.allocation_id &&
      slot?.desired?.source_sha === item.target_sha
    );
  } catch {
    return false;
  }
}

async function stagingEnvironmentGitopsUnchanged(item, currentGitopsSha, { repository, token, request }) {
  if (!currentGitopsSha || item?.deployment?.environment_id !== "staging") return false;
  if (item.runtime_profile !== CHROME_STAGING_PROFILE && item.runtime_profile !== "remote-staging") return false;
  try {
    const [expectedEntries, currentEntries] = await Promise.all([
      request("/repos/" + repository + "/contents/environments/staging?ref=" + item.deployment.gitops_revision, { token }),
      request("/repos/" + repository + "/contents/environments/staging?ref=" + currentGitopsSha, { token }),
    ]);
    const normalize = entries => Array.isArray(entries) && entries.length > 0
      ? entries.map(x => `${x.name}:${x.type}:${x.sha}`).sort().join("\n") : null;
    const expNorm = normalize(expectedEntries);
    const curNorm = normalize(currentEntries);
    return Boolean(expNorm && curNorm === expNorm);
  } catch {
    return false;
  }
}

export async function applyCaseRecord(record, { repository, token, request = githubRequest, deploymentRecords = null }) {
  const item = validateCaseRecord(record);
  const remoteMcp = item.runtime_profile === 'remote-staging' && item.deployment?.environment_id === 'staging';
  if (remoteMcp) await authenticateStoredStagingMcpCase(item, {repository, token, request});
  else if (item.runtime_profile === ISSUE_SESSION_PROFILE) await authenticateStoredIssueSession(item, {repository, token, request});
  else if (item.runtime_profile === CHROME_STAGING_PROFILE) await authenticateStoredChromeStaging(item, {repository, token, request});
  else requireDeployedApplicationEvidence(item);
  const [owner, name] = String(repository ?? '').split('/');
  if (!owner || !name) throw new Error('repository must be owner/name');

  if (item.stage === 'pr' || item.stage === 'pre-merge') {
    const trusted = item.provenance?.verified_source;
    if (item.stage !== 'pr' || !trusted || trusted.source_kind !== 'pr-smoke' ||
        item.provenance?.record_path !== recordPath(item) ||
        item.provenance?.workflow_url !== 'https://github.com/' + repository +
          '/actions/runs/' + item.run_id) {
      throw new Error('PR Case projection requires its immutable trusted Store provenance');
    }
    // Re-read authenticated GitHub identities at the Issue-write boundary too.
    // A crafted record on a workstation cannot become an Acceptance Pass.
    const original = await request('/repos/' + repository +
      '/actions/runs/' + item.run_id, { token });
    const source = sourceRunIdentity({
      workflow_run: { ...original, name: original.name },
    }, repository);
    const rebound = await attestPrSmokeSource(item, source, { repository, token, request });
    if (JSON.stringify(rebound) !== JSON.stringify(trusted)) {
      throw new Error('PR Case stored provenance differs from verified original Run/PR/CI');
    }
    assertSourceBoundRecord(item, rebound);
    const issue = await request('/repos/' + owner + '/' + name + '/issues/' + item.issue, { token });
    if (!isAcceptanceIssue(issue)) throw new Error('#' + item.issue + ' must be labeled bug or requirement');
    if (String(issue.state).toLowerCase() !== 'open') {
      return { projected: false, reason: 'Requirement #' + item.issue + ' is not open' };
    }
    if (!historicalCaseMayProject(issue.body, item.criterion, item.run_id)) {
      return { projected: false, reason: 'PR Case cannot replay or overwrite an existing SC verdict' };
    }
    const context = buildAcceptanceContext(issue, 'pr', {
      method: 'case', targetRef: item.target_sha, runId: item.run_id,
    });
    const normalized = normalizeAcceptanceCaseResult(context, item, 'case-runner');
    const updatedBody = applyAcceptanceResultToBody(issue.body, normalized);
    if (updatedBody === issue.body) return { projected: true, changed: false };
    await request('/repos/' + owner + '/' + name + '/issues/' + item.issue, {
      token, method: 'PATCH', body: { body: updatedBody },
    });
    return { projected: true, changed: true };
  }

  if (item.deployment) {
    // Deployed proof: the exact attestation replaces branch ancestry and
    // Issue↔SHA association as the authorization for projection.
    const binding = verifyDeployedProof(item, deploymentRecords);
    const issue = await request('/repos/' + owner + '/' + name + '/issues/' + item.issue, { token });
    if (!isAcceptanceIssue(issue)) throw new Error('#' + item.issue + ' must be labeled bug or requirement');
    if (String(issue.state).toLowerCase() !== 'open') {
      return { projected: false, reason: 'Requirement #' + item.issue + ' is not open' };
    }
    if (!historicalCaseMayProject(issue.body, item.criterion, item.run_id)) {
      return {projected: false, reason: 'deployed Case cannot replay or overwrite an existing verdict'};
    }
    const {issueDeploymentHeld} = await import('./issue-environment-demand.mjs');
    if (issueDeploymentHeld(issue)) return {projected: false, reason: 'Issue is held'};
    const revision = await request('/repos/' + repository + '/git/ref/heads/gitops', {token});
    if (revision.object?.sha !== item.deployment.gitops_revision) {
      const gitopsUnchanged = await issueSlotGitopsUnchanged(item, revision.object?.sha, {
        repository, token, request,
      }) || await stagingEnvironmentGitopsUnchanged(item, revision.object?.sha, {
        repository, token, request,
      });
      if (!gitopsUnchanged) {
        return {projected: false, reason: 'deployed Case GitOps revision is stale'};
      }
    }
    const context = buildAcceptanceContext(issue, item.stage, {
      method: 'case',
      targetRef: item.target_sha,
      deployment: item.deployment.environment_id,
      deploymentBinding: binding,
      runId: item.run_id,
    });
    const normalized = normalizeAcceptanceCaseResult(context, item, 'case-runner');
    const updatedBody = applyAcceptanceResultToBody(issue.body, normalized, { deploymentBinding: binding });
    if (updatedBody === issue.body) return { projected: true, changed: false };
    await request('/repos/' + owner + '/' + name + '/issues/' + item.issue, {
      token,
      method: 'PATCH',
      body: { body: updatedBody },
    });
    return { projected: true, changed: true };
  }

  const currentSha = await currentStageSha(owner, name, item.stage, token, request);
  let ancestry = classifyCaseBranchAncestry(item.target_sha, currentSha, null);
  if (ancestry === 'unproven') {
    // GitHub's compare API authenticates the merge-base against the actual
    // current branch tip; off-branch/diverged histories must fail closed.
    const comparison = await request(
      '/repos/' + owner + '/' + name + '/compare/' + item.target_sha + '...' + currentSha,
      { token },
    );
    ancestry = classifyCaseBranchAncestry(item.target_sha, currentSha, comparison);
    if (ancestry !== 'verified-ancestor') {
      return { projected: false, reason: 'historical Case SHA is not an authenticated ancestor of current ' + item.stage + ' tip' };
    }
  }
  if (!await issueIsAssociatedWithSha(owner, name, item.issue, item.target_sha, token, request)) {
    return { projected: false, reason: 'target SHA is not associated with Requirement #' + item.issue };
  }

  const issue = await request('/repos/' + owner + '/' + name + '/issues/' + item.issue, { token });
  if (!isAcceptanceIssue(issue)) throw new Error('#' + item.issue + ' must be labeled bug or requirement');
  if (String(issue.state).toLowerCase() !== 'open') {
    return { projected: false, reason: 'Requirement #' + item.issue + ' is not open' };
  }
  if (ancestry === 'verified-ancestor' && !historicalCaseMayProject(issue.body, item.criterion, item.run_id)) {
    return { projected: false, reason: 'historical merged-SHA Case cannot supersede an existing SC verdict or run' };
  }

  const context = buildAcceptanceContext(issue, item.stage, {
    method: 'case',
    targetRef: item.target_sha,
    deployment: item.stage,
    runId: item.run_id,
  });
  const normalized = normalizeAcceptanceCaseResult(context, item, 'case-runner');
  const updatedBody = applyAcceptanceResultToBody(issue.body, normalized);
  if (updatedBody === issue.body) return { projected: true, changed: false };

  await request('/repos/' + owner + '/' + name + '/issues/' + item.issue, {
    token,
    method: 'PATCH',
    body: { body: updatedBody },
  });
  return { projected: true, changed: true };
}

function fixtureRecord(overrides = {}) {
  return {
    schema_version: 1,
    kind: 'acceptance_case_result',
    execution_id: 'a'.repeat(64),
    run_id: 100,
    run_attempt: 1,
    issue: 1474,
    criterion: 'SC-14',
    criterion_text: 'browser and protocol case completes',
    stage: 'staging',
    target_sha: 'b'.repeat(40),
    contract_sha256: 'c'.repeat(64),
    case_revision: 'b'.repeat(40),
    case_tree_sha: 'd'.repeat(40),
    runtime_profile: 'full-stack-local',
    result_policy: 'all-pass',
    result: 'Pass',
    infrastructure_status: 'ready',
    infrastructure_error: null,
    started_at: '2026-10-08T00:00:00.000Z',
    finished_at: '2026-10-08T00:00:01.000Z',
    duration_ms: 1000,
    verifiers: [{
      type: 'browser',
      entry: 'verify.spec.ts',
      result: 'Pass',
      summary: 'browser passed',
      evidence: [{ type: 'browser', value: 'shell visible' }],
    }],
    ...overrides,
  };
}

async function selfTest() {
  selfTestIssueSessionCase();
  selfTestChromeStagingCase();
  const caseRow = 'run 100; ref ' + 'a'.repeat(40) + '; source case-runner; deployment staging; ';
  const locator = 'runs/2026-12-17/100-1/5383/SC-06.json';
  assert.deepEqual(stagingMcpClosureLocator(caseRow + 'case: fixture; record: ' + locator + '; summary: known'),
    {run: 100, target: 'a'.repeat(40), path: locator});
  assert.equal(stagingMcpClosureLocator(caseRow + 'record: ' + locator + '; record: ' + locator + '; end'), null);
  assert.equal(stagingMcpClosureLocator(caseRow.replace('case-runner', 'agent-qwen') +
    'record: ' + locator + '; end'), null);
  const handoffRun = {
    name: 'Deploy / Identity (staging)', id: 102, run_attempt: 1, workflow_id: 104,
    path: '.github/workflows/deploy-identity.yml', event: 'workflow_dispatch',
    head_branch: 'main', head_sha: 'b'.repeat(40), status: 'completed', conclusion: 'success',
    repository: {full_name: 'BestNathan/nession'}, head_repository: {full_name: 'BestNathan/nession'},
    actor: {id: 26139217}, triggering_actor: {id: 26139217},
  };
  const job = {id: 123, run_id: 102, run_attempt: 1, head_sha: handoffRun.head_sha,
    name: 'staging-mcp-case-handoff', status: 'completed', conclusion: 'success',
    steps: [{name: 'Bind Staging MCP observation 100/1 5383/SC-06 ' + 'a'.repeat(40),
      number: 2, status: 'completed', conclusion: 'success'}]};
  const authenticateHandoff = (run, jobs) => stagingMcpHandoff({workflow_run: run}, {
    repository: 'BestNathan/nession', token: 'fixture',
    request: async path => path.endsWith('/jobs?per_page=100') ? {jobs, total_count: jobs.length} : run,
  });
  assert.deepEqual(await authenticateHandoff(handoffRun, [job]), {
    observation_run: '100/1', issue_criterion: '5383/SC-06', target_sha: 'a'.repeat(40), end_run: '102/1',
  });
  assert.equal(await authenticateHandoff(handoffRun, [{...job, conclusion: 'skipped'}]), null);
  await assert.rejects(authenticateHandoff(handoffRun, [{...job, run_attempt: 2}]), /foreign attempt/);
  await assert.rejects(authenticateHandoff({...handoffRun, triggering_actor: {id: 2}}, [job]));
  await assert.rejects(authenticateHandoff(handoffRun, [{...job, steps: [
    {...job.steps[0], conclusion: 'skipped'},
  ]}]), /unsuccessful step/);

  // Async ingestion must recognize validated ancestor evidence but refuse
  // unmerged/foreign refs, incomplete comparisons, or replacement of a later
  // Issue decision. No network or mutable GitHub fixtures required.
  const ancestor = 'a'.repeat(40), latest = 'b'.repeat(40);
  const comparison = {
    status: 'ahead', base_commit: { sha: ancestor },
    merge_base_commit: { sha: ancestor }, ahead_by: 2, behind_by: 0,
  };
  assert.equal(classifyCaseBranchAncestry(ancestor, ancestor, null), 'exact-head');
  assert.equal(classifyCaseBranchAncestry(ancestor, latest, comparison), 'verified-ancestor');
  for (const mutated of [
    { ...comparison, status: 'diverged' },
    { ...comparison, status: 'behind' },
    { ...comparison, merge_base_commit: { sha: latest } },
    { ...comparison, base_commit: { sha: latest } },
    { ...comparison, behind_by: 1 },
    { ...comparison, ahead_by: 0 },
    null,
  ]) {
    assert.equal(classifyCaseBranchAncestry(ancestor, latest, mutated), 'unproven');
  }
  assert.throws(() => classifyCaseBranchAncestry('bad-sha', latest, comparison), /40-character/);
  const report = (result, evidence) =>
    '## Acceptance Report\n| Criterion | Result | Evidence |\n|---|---|---|\n| SC-07 | ' +
    result + ' | ' + evidence + ' |\n';
  assert.equal(historicalCaseMayProject(report('Pending', 'Post-merge proof not yet run'), 'SC-07'), true);
  assert.equal(historicalCaseMayProject(report('Pass', 'proof'), 'SC-07'), false);
  assert.equal(historicalCaseMayProject(report('Fail', 'failure'), 'SC-07'), false);
  const pendingWithRun = report('Pending', 'run 900; ref ' + latest);
  // A strictly newer authenticated run may supersede an earlier Pending
  // observation; equal/older runs and Pass/Fail rows never may.
  assert.equal(historicalCaseMayProject(pendingWithRun, 'SC-07', 901), true);
  assert.equal(historicalCaseMayProject(pendingWithRun, 'SC-07', 900), false);
  assert.equal(historicalCaseMayProject(pendingWithRun, 'SC-07', 899), false);
  assert.equal(historicalCaseMayProject(pendingWithRun, 'SC-07'), false,
    'a missing new run identity cannot supersede a recorded run');
  assert.equal(historicalCaseMayProject(report('Pending', '-'), 'SC-08'), false);

  // End-to-end mock of the actual authenticated projector: a newer unrelated
  // main merge must not strand a passed Case for its verified merged ancestor.
  const historicalIssueBody = [
    '## Success Criteria',
    '- [ ] SC-07 Verify the exact merged SHA by a real browser Case.',
    '## Acceptance Plan',
    '```yaml',
    'acceptance:',
    '  SC-07:',
    '    when: merged',
    '    branch: main',
    '    method: case',
    '```',
    '## Acceptance Report',
    '| Criterion | Result | Evidence |',
    '|---|---|---|',
    '| SC-07 | Pending | - |',
  ].join('\n');
  const historicalIssue = {
    number:1792,title:'Pages browser proof',state:'open',
    labels:[{name:'requirement'}],body:historicalIssueBody,
  };
  const historicalContext = buildAcceptanceContext(historicalIssue,'post-merge',{
    targetRef:ancestor,runId:100,
  });
  const historicalRecord = fixtureRecord({
    issue:1792,criterion:'SC-07',
    criterion_text:'Verify the exact merged SHA by a real browser Case.',
    stage:'post-merge',target_sha:ancestor,case_revision:ancestor,
    contract_sha256:historicalContext.contract_sha256,
  });
  historicalRecord.execution_id=crypto.createHash('sha256').update(JSON.stringify({
    schema_version:1,run_id:historicalRecord.run_id,run_attempt:historicalRecord.run_attempt,
    target_sha:historicalRecord.target_sha,issue:historicalRecord.issue,
    criterion:historicalRecord.criterion,contract_sha256:historicalRecord.contract_sha256,
    case_tree_sha:historicalRecord.case_tree_sha,
  })).digest('hex');
  let currentHistoricalIssue={...historicalIssue};
  let historicalWrites=0;
  const historicalApi=async(apiPath, options={})=>{
    if(apiPath.endsWith('/git/ref/heads/main'))return {object:{sha:latest}};
    if(apiPath.includes('/compare/'))return comparison;
    if(apiPath.includes('/commits/'+ancestor+'/pulls'))return [{title:'Pages browser proof',body:'Refs #1792'}];
    if(apiPath.endsWith('/issues/1792')){
      if(options.method==='PATCH'){
        currentHistoricalIssue={...currentHistoricalIssue,body:options.body.body};
        historicalWrites++;
      }
      return currentHistoricalIssue;
    }
    throw Error('Unmocked historical ingest source: '+apiPath);
  };
  const once=await applyCaseRecord(historicalRecord,{
    repository:'BestNathan/nession',token:'offline-proof',request:historicalApi,
  });
  assert.deepEqual(once,{projected:true,changed:true});
  assert.match(currentHistoricalIssue.body, /- \[x\] SC-07/);
  assert.match(currentHistoricalIssue.body, /\| SC-07 \| Pass \| run 100;/);
  assert.match(currentHistoricalIssue.body, new RegExp(ancestor));
  const replay=await applyCaseRecord(historicalRecord,{
    repository:'BestNathan/nession',token:'offline-proof',request:historicalApi,
  });
  assert.equal(replay.projected,false);
  assert.equal(historicalWrites,1,'historical Case may never overwrite its existing verdict');

  // Bug-only acceptance Case must follow the identical authenticated source
  // and deterministic projection path; labels do not replace SHA/SC checks.
  currentHistoricalIssue={...historicalIssue,labels:[{name:'bug'}]};
  const bugResult=await applyCaseRecord(historicalRecord,{
    repository:'BestNathan/nession',token:'offline-proof',request:historicalApi,
  });
  assert.deepEqual(bugResult,{projected:true,changed:true});
  assert.match(currentHistoricalIssue.body, /- \[x\] SC-07/);
  assert.equal(historicalWrites,2);
  currentHistoricalIssue={...historicalIssue,labels:[{name:'ci'}]};
  await assert.rejects(()=>applyCaseRecord(historicalRecord,{
    repository:'BestNathan/nession',token:'offline-proof',request:historicalApi,
  }),/must be labeled bug or requirement/);
  currentHistoricalIssue={...historicalIssue,labels:[{name:'bug'},{name:'requirement'}]};
  await assert.rejects(()=>applyCaseRecord(historicalRecord,{
    repository:'BestNathan/nession',token:'offline-proof',request:historicalApi,
  }),/must be labeled bug or requirement/);

  currentHistoricalIssue={...historicalIssue};
  const rejected=await applyCaseRecord(historicalRecord,{
    repository:'BestNathan/nession',token:'offline-proof',
    request:async(apiPath,options)=>apiPath.includes('/compare/')
      ? {...comparison,status:'diverged'}:historicalApi(apiPath,options),
  });
  assert.equal(rejected.projected,false);
  assert.equal(historicalWrites,2,'diverged SHA cannot mutate Issue SC');
  const valid = fixtureRecord();
  const canonical = JSON.stringify({
    schema_version: 1, run_id: valid.run_id, run_attempt: valid.run_attempt,
    target_sha: valid.target_sha, issue: valid.issue, criterion: valid.criterion,
    contract_sha256: valid.contract_sha256, case_tree_sha: valid.case_tree_sha,
  });
  valid.execution_id = crypto.createHash('sha256').update(canonical).digest('hex');
  const source = {
    repository: 'BestNathan/nession', run_id: 100, run_attempt: 1,
    event: 'push', head_sha: valid.target_sha, head_branch: 'staging', workflow_id: 9,
  };
  assert.equal(assertSourceBoundRecord(valid, source).issue, 1474);
  assert.throws(() => assertSourceBoundRecord({ ...valid, run_id: 999 }, source), /run identity/);
  assert.throws(() => assertSourceBoundRecord({ ...valid, target_sha: 'e'.repeat(40), case_revision: 'e'.repeat(40) }, source), /target SHA/);
  assert.throws(() => assertSourceBoundRecord({ ...valid, stage: 'post-merge' }, source), /stage disagrees/);
  assert.throws(() => assertSourceBoundRecord({ ...valid, execution_id: 'a'.repeat(64) }, source), /execution_id/);
  const fixtureEvent = { workflow_run: {
    name: 'Acceptance / Cases', status: 'completed', conclusion: 'success',
    repository: { full_name: 'BestNathan/nession' },
    head_repository: { full_name: 'BestNathan/nession' },
    head_branch: 'staging', head_sha: valid.target_sha, event: 'push',
    path: '.github/workflows/acceptance-cases.yml',
    id: 100, run_attempt: 1, workflow_id: 9,
  }};
  const cancelledRun = { ...fixtureEvent.workflow_run, head_branch: 'main', conclusion: 'cancelled' };
  const completedNativeJob = {
    run_id: 100, run_attempt: 1, head_sha: valid.target_sha, status: 'completed',
    runner_group_name: 'GitHub Actions', runner_name: 'GitHub Actions 12', runner_id: 12,
    conclusion: 'success',
  };
  const successfulSteps = names => names.map((name, index) => ({
    name, number: index + 1, status: 'completed', conclusion: 'success',
  }));
  const pairedJobs = [
    { ...completedNativeJob, id: 901, name: 'execute', labels: ['ubuntu-24.04'],
      steps: successfulSteps(['Checkout exact target SHA', 'Execute selected Cases in one job-scoped batch',
        'Upload compact Case results']) },
    { ...completedNativeJob, id: 902, name: 'execute-macos', labels: ['macos-15-intel'],
      steps: successfulSteps(['Checkout exact target SHA', 'Authorize isolated native launchd Case',
        'Execute selected Cases in one job-scoped batch', 'Download same-run Linux native proof', 'Combine exact-SHA native Linux and macOS proofs',
        'Upload compact Case results']) },
    { ...completedNativeJob, id: 903, name: 'wake-comment-ingest', conclusion: 'cancelled',
      runner_group_name: null, runner_name: null, runner_id: null, steps: [] },
  ];
  const selfHostedNativeJob = {
    ...completedNativeJob, id: 904, name: 'execute-macos-self-hosted',
    runner_group_name: 'Default', runner_name: 'nathan-hs-mac', runner_id: 21,
    labels: ['self-hosted', 'macOS', 'ARM64', 'hs-mac'],
    steps: successfulSteps(['Checkout exact target SHA',
      'Execute selected Cases in one job-scoped batch', 'Download same-run Linux native proof',
      'Combine exact-SHA native Linux and macOS proofs', 'Upload compact Case results']),
  };
  const skippedHostedNativeJob = {
    ...pairedJobs[1], conclusion: 'skipped', runner_group_name: null,
    runner_name: null, runner_id: null, steps: [],
  };
  const skippedSelfHostedNativeJob = {
    ...selfHostedNativeJob, conclusion: 'skipped', runner_group_name: null,
    runner_name: null, runner_id: null, steps: [],
  };
  const pairedJobsWithSelfHosted = [
    pairedJobs[0], pairedJobs[1], selfHostedNativeJob, pairedJobs[2],
  ];
  const recoverCancelledPair = ({
    original = cancelledRun, readback = cancelledRun, jobs = pairedJobs, total = jobs.length,
  } = {}) => resolveCaseIngestSourceEvent({ workflow_run: original }, {
    repository: 'BestNathan/nession',
    request: async apiPath => {
      const endpoint = '/repos/BestNathan/nession/actions/runs/100/attempts/1';
      if (apiPath === endpoint) return readback;
      assert.equal(apiPath, endpoint + '/jobs?per_page=100');
      return { jobs, total_count: total };
    },
  });
  assert.throws(() => sourceRunIdentity({ workflow_run: cancelledRun }, 'BestNathan/nession'), /terminal/);
  assert.deepEqual((await recoverCancelledPair()).source.completed_native_pair,
    { linux_job_id: 901, macos_job_id: 902 });
  assert.deepEqual((await recoverCancelledPair({
    jobs: pairedJobsWithSelfHosted, total: 4,
  })).source.completed_native_pair, {
    linux_job_id: 901, macos_job_id: 902, macos_self_hosted_job_id: 904,
  });
  assert.deepEqual((await recoverCancelledPair({
    jobs: [pairedJobs[0], skippedHostedNativeJob, selfHostedNativeJob, pairedJobs[2]], total: 4,
  })).source.completed_native_pair, {
    linux_job_id: 901, macos_job_id: 904, macos_self_hosted_job_id: 904,
  });
  assert.deepEqual((await recoverCancelledPair({
    jobs: [pairedJobs[0], pairedJobs[1], skippedSelfHostedNativeJob, pairedJobs[2]], total: 4,
  })).source.completed_native_pair, { linux_job_id: 901, macos_job_id: 902 });
  for (const [overrides, error] of [
    [{ original: { ...cancelledRun, event: 'workflow_dispatch' } }, /terminal/],
    [{ original: { ...cancelledRun, head_branch: 'staging' } }, /terminal/],
    [{ readback: { ...cancelledRun, run_attempt: 2 } }, /disagrees/],
    [{ jobs: pairedJobs.slice(1) }, /exact completed native pair/],
    [{ total: 4 }, /exact completed native pair/],
    [{ jobs: [{ ...pairedJobs[0], head_sha: 'e'.repeat(40) }, ...pairedJobs.slice(1)] }, /exact completed native pair/],
    [{ jobs: [pairedJobs[0], { ...pairedJobs[1], conclusion: 'cancelled' }, pairedJobs[2]] }, /successful GitHub-hosted/],
    [{ jobs: [pairedJobs[0], { ...pairedJobs[1], runner_group_name: 'self-hosted' }, pairedJobs[2]] }, /successful GitHub-hosted/],
    [{ jobs: [pairedJobs[0], { ...pairedJobs[1], steps: pairedJobs[1].steps.filter(step =>
      step.name !== 'Combine exact-SHA native Linux and macOS proofs') }, pairedJobs[2]] }, /successful native step/],
    [{ jobs: [pairedJobs[0], { ...pairedJobs[1], steps: successfulSteps(['Checkout exact target SHA', 'Authorize isolated native launchd Case',
      'Execute selected Cases in one job-scoped batch', 'Upload compact Case results',
      'Download same-run Linux native proof', 'Combine exact-SHA native Linux and macOS proofs']) },
      pairedJobs[2]] }, /ordered successful native step/],
    [{ jobs: [...pairedJobs.slice(0, 2), { ...pairedJobs[2], runner_id: 213 }] }, /unexecuted auxiliary/],
    [{ jobs: [pairedJobs[0], skippedHostedNativeJob, skippedSelfHostedNativeJob,
      pairedJobs[2]], total: 4 }, /GitHub-hosted or isolated self-hosted/],
    [{ jobs: pairedJobsWithSelfHosted.map(job => job.name === 'execute-macos-self-hosted'
      ? { ...job, runner_group_name: 'GitHub Actions' } : job), total: 4 }, /isolated self-hosted/],
    [{ jobs: pairedJobsWithSelfHosted.map(job => job.name === 'execute-macos-self-hosted'
      ? { ...job, labels: ['self-hosted', 'macOS', 'hs-mac'] } : job), total: 4 }, /isolated self-hosted/],
    [{ jobs: pairedJobsWithSelfHosted.map(job => job.name === 'execute-macos-self-hosted'
      ? { ...job, steps: job.steps.filter(step =>
        step.name !== 'Combine exact-SHA native Linux and macOS proofs') } : job), total: 4 },
    /self-hosted lane lacks an ordered successful native step/],
  ]) {
    await assert.rejects(() => recoverCancelledPair(overrides), error);
  }
  // Dynamic comment run names are GitHub-owned dispatch metadata, never an
  // alternative source Workflow/path/branch identity. Test both good and
  // hostile completed workflow_run payloads with the original Case record.
  const commentEvent = { workflow_run: {
    ...fixtureEvent.workflow_run,
    name: 'Comment Case #1474 SC-14 comment:999',
    head_branch: 'main', event: 'workflow_dispatch',
  } };
  const commentSource = sourceRunIdentity(commentEvent, 'BestNathan/nession');
  assert.deepEqual(commentSource.comment_case, {
    issue: 1474, criterion: 'SC-14', comment_id: 999,
  });
  assert.equal(assertSourceBoundRecord({ ...valid, stage: 'post-merge' }, commentSource).issue, 1474);
  assert.throws(() => assertSourceBoundRecord({ ...valid, stage: 'post-merge',
    criterion: 'SC-15' }, commentSource), /GitHub-authenticated comment Run name/);
  assert.throws(() => assertSourceBoundRecord({ ...valid, stage: 'post-merge',
    issue: 1700 }, commentSource), /GitHub-authenticated comment Run name/);
  for (const name of [
    'Comment Case #1474 SC-14 comment:999 extra',
    'Comment Case #1474 SC-14 comment:0',
    'Comment Case #bad SC-14 comment:999',
    'Comment Case #1474 SC-14 comment:999\\ninjected',
    'Unrelated Workflow',
  ]) {
    assert.throws(() => sourceRunIdentity({
      workflow_run: { ...commentEvent.workflow_run, name },
    }, 'BestNathan/nession'), /expected a completed Acceptance/);
  }
  assert.throws(() => sourceRunIdentity({ workflow_run: {
    ...commentEvent.workflow_run, event: 'push',
  } }, 'BestNathan/nession'), /trusted main workflow_dispatch/);
  assert.throws(() => sourceRunIdentity({ workflow_run: {
    ...commentEvent.workflow_run, head_branch: 'staging',
  } }, 'BestNathan/nession'), /trusted main workflow_dispatch/);
  assert.throws(() => sourceRunIdentity({ workflow_run: {
    ...commentEvent.workflow_run, path: '.github/workflows/untrusted.yml',
  } }, 'BestNathan/nession'), /unexpected source workflow definition path/);
  assert.throws(() => sourceRunIdentity({ workflow_run: {
    ...commentEvent.workflow_run, repository: { full_name: 'other/nession' },
  } }, 'BestNathan/nession'), /repository mismatch/);
  // Explicit GITHUB_TOKEN comment wakes must re-fetch GitHub's Run, not
  // reconstruct evidence from a caller-selected display name or artifact.
  const wakeEvent = { repository: { full_name: 'BestNathan/nession' },
    action: 'nession-comment-case-ingest', sender: { login: 'github-actions[bot]' },
    client_payload: { source_run_id: '100' } };
  const wakeRun = { ...commentEvent.workflow_run, id: 100,
    name: 'Acceptance / Cases', display_title: commentEvent.workflow_run.name,
    actor: { login: 'github-actions[bot]' } };
  const wakeOptions = { repository: 'BestNathan/nession',
    actor: 'github-actions[bot]', ref: 'refs/heads/main',
    request: async () => wakeRun, pause: async () => {} };
  const verifiedWake = await resolveCaseIngestSourceEvent(wakeEvent, wakeOptions);
  assert.equal(verifiedWake.source.comment_case.comment_id, 999);
  for (const denied of [
    { actor: 'attacker' }, { ref: 'refs/heads/staging' },
    { request: async () => ({ ...wakeRun, actor: { login: 'attacker' } }) },
    { request: async () => ({ ...wakeRun, display_title: 'Other workflow' }) },
    { request: async () => ({ ...wakeRun, path: '.github/workflows/other.yml' }) },
    { request: async () => ({ ...wakeRun, id: 101 }) },
    { request: async () => ({ ...wakeRun, run_attempt: 2 }) },
    { request: async () => ({ ...wakeRun, status: 'queued' }) },
  ]) {
    await assert.rejects(() => resolveCaseIngestSourceEvent(wakeEvent,
      { ...wakeOptions, ...denied }), /Case Ingest|Case source|completed Acceptance|workflow definition|source_run_id|not an authenticated|expected a completed/);
  }
  await assert.rejects(() => resolveCaseIngestSourceEvent({
    ...wakeEvent, client_payload: { source_run_id: '100', other: 'payload' },
  }, wakeOptions), /Case Ingest dispatch/);
  await assert.rejects(() => resolveCaseIngestSourceEvent({
    ...wakeEvent, sender: { login: 'attacker' },
  }, wakeOptions), /Case Ingest dispatch/);
  await assert.rejects(() => resolveCaseIngestSourceEvent({
    ...wakeEvent, action: 'unrelated',
  }, wakeOptions), /Case Ingest dispatch/);
  // Exercise the actual attest path without credentials: a fetched source commit
  // must contain the exact Case tree claimed by the immutable record.
  const sourceTree = 'f'.repeat(40);
  const expectedPath = 'acceptance/cases/1474/SC-14';
  const attestationRequest = async (apiPath) => {
    if (apiPath.endsWith('/git/commits/' + valid.target_sha)) return { tree: { sha: sourceTree } };
    if (apiPath.includes('/git/trees/' + sourceTree)) return {
      truncated: false, tree: [{ path: expectedPath, type: 'tree', sha: valid.case_tree_sha }],
    };
    throw new Error('unexpected API path in test: ' + apiPath);
  };
  const attestation = { event: fixtureEvent, repository: 'BestNathan/nession',
    token: 'self-test', request: attestationRequest };
  assert.equal((await attestCaseRecord(valid, attestation)).item.case_tree_sha, valid.case_tree_sha);
  // #3316: GitHub-owned step metadata (evaluated from workflow_dispatch
  // inputs before target checkout) binds manual Staging proof separately from
  // the trusted-main workflow code SHA. A Case artifact cannot create it.
  const manualSource = {
    ...source, event: 'workflow_dispatch', head_branch: 'main',
    head_sha: 'e'.repeat(40),
  };
  const manualStep = {
    number: 3, status: 'completed', conclusion: 'success',
    name: 'Authenticate manual Staging Case 1474 SC-14 ' + valid.target_sha,
  };
  const manualJob = {
    id: 700, name: 'execute', run_id: valid.run_id,
    run_attempt: valid.run_attempt, head_sha: manualSource.head_sha,
    status: 'completed', conclusion: 'success',
    steps: [
      { number: 2, name: 'Checkout trusted discovery tooling' },
      manualStep,
      { number: 4, name: 'Resolve target identity' },
      { number: 5, name: 'Checkout exact target SHA' },
      { number: 6, name: 'Execute selected Cases in one job-scoped batch',
        status: 'completed', conclusion: 'success' },
    ],
  };
  const manualJobPath = '/repos/BestNathan/nession/actions/runs/100/attempts/1/jobs?per_page=100';
  const manualJobs = { jobs: [manualJob, {
    id: 701, name: 'execute-macos', conclusion: 'skipped',
    status: 'completed', run_id: 100, run_attempt: 1,
  }] };
  const manuallyBound = await attestManualStagingSource(valid, manualSource, {
    repository: 'BestNathan/nession', token: 'self-test',
    request: async (apiPath) => {
      assert.equal(apiPath, manualJobPath);
      return manualJobs;
    },
  });
  assert.equal(manuallyBound.dispatch_binding.target_sha, valid.target_sha);
  assert.equal(manuallyBound.dispatch_binding.job_id, 700);
  // The same GitHub-derived proof works when manual selection runs only
  // on macOS; the platform-skipped Linux job must not block ingestion.
  const macOSBound = await attestManualStagingSource(valid, manualSource, {
    repository: 'BestNathan/nession', token: 'self-test',
    request: async () => ({ jobs: [
      { ...manualJob, status: 'completed', conclusion: 'skipped', steps: [] },
      { ...manualJob, id: 702, name: 'execute-macos' },
    ] }),
  });
  assert.equal(macOSBound.dispatch_binding.job_id, 702);
  // A manual macOS dispatch schedules both host lanes. Both authenticate the
  // dispatch before checkout, but only the lane that executed its Case batch
  // owns the requested Case; the other lane's skipped batch is a no-op.
  const skippedBatchSteps = steps => steps.map(step =>
    step.name === 'Execute selected Cases in one job-scoped batch'
      ? { ...step, status: 'completed', conclusion: 'skipped' } : step);
  const skippedLinuxJob = {
    ...manualJob, status: 'completed', conclusion: 'skipped', steps: [],
  };
  const skippedHostedBatch = {
    ...manualJob, id: 703, name: 'execute-macos',
    steps: skippedBatchSteps(manualJob.steps),
  };
  const selfHostedBatchJob = { ...manualJob, id: 704, name: 'execute-macos-self-hosted' };
  const selfHostedLaneBound = await attestManualStagingSource(valid, manualSource, {
    repository: 'BestNathan/nession', token: 'self-test',
    request: async () => ({ jobs: [skippedLinuxJob, skippedHostedBatch, selfHostedBatchJob] }),
  });
  assert.equal(selfHostedLaneBound.dispatch_binding.job_id, 704);
  const hostedLaneWithSelfHostedNoop = await attestManualStagingSource(valid, manualSource, {
    repository: 'BestNathan/nession', token: 'self-test',
    request: async () => ({ jobs: [skippedLinuxJob, {
      ...manualJob, name: 'execute-macos',
    }, {
      ...selfHostedBatchJob, steps: skippedBatchSteps(manualJob.steps),
    }] }),
  });
  assert.equal(hostedLaneWithSelfHostedNoop.dispatch_binding.job_id, 700);
  await assert.rejects(() => attestManualStagingSource(valid, manualSource, {
    repository: 'BestNathan/nession', token: 'self-test',
    request: async () => ({ jobs: [
      skippedLinuxJob,
      { ...manualJob, steps: skippedBatchSteps(manualJob.steps) },
      { ...selfHostedBatchJob, steps: skippedBatchSteps(manualJob.steps) },
    ] }),
  }), /missing or ambiguous/);
  assert.equal(assertSourceBoundRecord(valid, manuallyBound).criterion, valid.criterion);
  assert.throws(() => assertSourceBoundRecord(valid, manualSource), /not bound/);
  const manualEvent = { workflow_run: {
    ...fixtureEvent.workflow_run, event: 'workflow_dispatch',
    head_sha: manualSource.head_sha, head_branch: 'main',
    path: '.github/workflows/acceptance-cases.yml',
  } };
  const manualRequest = async (apiPath) =>
    apiPath === manualJobPath ? manualJobs : attestationRequest(apiPath);
  const manualAttested = await attestCaseRecord(valid, {
    event: manualEvent, repository: 'BestNathan/nession',
    token: 'self-test', request: manualRequest,
  });
  assert.equal(manualAttested.source.dispatch_binding.issue, 1474);
  // A historical Main merge Case also has a distinct product SHA. The source
  // is only permitted after its *own* GitHub-owned post-merge dispatch step,
  // not by relabeling an authenticated Staging step or trusting the artifact.
  const historicalMain = { ...valid, stage: 'post-merge' };
  const mainStep = { ...manualStep,
    name: 'Authenticate manual Post-Merge Case 1474 SC-14 ' + valid.target_sha };
  const mainJob = { ...manualJob, steps: [
    { number: 1, name: 'Checkout trusted discovery tooling' },
    { number: 2, name: 'Verify original human Case comment and source-bound target',
      status: 'completed', conclusion: 'success' },
    mainStep,
    { number: 4, name: 'Resolve target identity' },
    { number: 5, name: 'Checkout exact target SHA' },
    { number: 6, name: 'Execute selected Cases in one job-scoped batch',
      status: 'completed', conclusion: 'success' },
  ] };
  const mainJobs = { jobs: [mainJob] };
  const currentMainComment = await attestManualStagingSource(historicalMain, commentSource, {
    repository: 'BestNathan/nession', token: 'self-test',
    request: async () => ({ jobs: [{ ...mainJob, head_sha: historicalMain.target_sha }] }),
  });
  assert.equal(currentMainComment.dispatch_binding, undefined,
    'current main SHA does not require a distinct historical target binding');
  await assert.rejects(() => attestManualStagingSource(historicalMain, commentSource, {
    repository: 'BestNathan/nession', token: 'self-test',
    request: async () => ({ jobs: [{ ...mainJob,
      head_sha: historicalMain.target_sha,
      steps: mainJob.steps.filter(step =>
        step.name !== 'Verify original human Case comment and source-bound target') }] }),
  }), /original human comment/);
  const historicalBound = await attestManualStagingSource(historicalMain, manualSource, {
    repository: 'BestNathan/nession', token: 'self-test',
    request: async () => mainJobs,
  });
  assert.equal(historicalBound.dispatch_binding.stage, 'post-merge');
  assert.equal(assertSourceBoundRecord(historicalMain, historicalBound).issue, 1474);
  assert.throws(() => assertSourceBoundRecord(historicalMain, manualSource), /not bound/);
  const commentManualEvent = { workflow_run: {
    ...manualEvent.workflow_run,
    name: 'Comment Case #1474 SC-14 comment:999',
  } };
  const mainAttested = await attestCaseRecord(historicalMain, {
    event: commentManualEvent, repository: 'BestNathan/nession',
    token: 'self-test',
    request: async p => p === manualJobPath ? mainJobs : attestationRequest(p),
  });
  assert.equal(mainAttested.source.dispatch_binding.stage, 'post-merge');
  assert.equal(caseIndexRecord(enrichCaseRecord(historicalMain, {
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/100',
    recordPath: recordPath(historicalMain), source: mainAttested.source,
  })).stage, 'post-merge');
  assert.equal((await attestManualStagingSource(historicalMain, {
    ...manualSource, head_sha: historicalMain.target_sha,
  }, { repository: 'BestNathan/nession', request: async () => {
    throw Error('historical/main-head equality must not fetch input binding');
  } })).dispatch_binding, undefined);
  for (const tampered of [
    { jobs: [{ ...mainJob, steps: mainJob.steps.filter(x => x !== mainStep) }] },
    { jobs: [{ ...mainJob, steps: [mainStep, { number: 5,
      name: 'Checkout exact target SHA' }, mainStep] }] },
    { jobs: [{ ...mainJob, steps: [{ ...mainStep, conclusion: 'failure' },
      { number: 5, name: 'Checkout exact target SHA' }] }] },
    { jobs: [{ ...mainJob, head_sha: 'f'.repeat(40) }] },
    { jobs: [{ ...mainJob, run_attempt: 999 }] },
  ]) {
    await assert.rejects(() => attestManualStagingSource(historicalMain, manualSource, {
      repository: 'BestNathan/nession', token: 'self-test',
      request: async () => tampered,
    }), /manual Case|missing or ambiguous/);
  }
  const stagingStepOnly = await assert.rejects(() => attestManualStagingSource(
    historicalMain, manualSource, {
      repository: 'BestNathan/nession', token: 'self-test',
      request: async () => manualJobs,
    }), /missing or ambiguous/);
  void stagingStepOnly;
  assert.equal(caseIndexRecord(enrichCaseRecord(valid, {
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/100',
    recordPath: recordPath(valid), source: manualAttested.source,
  })).target_sha, valid.target_sha);
  for (const bad of [
    { jobs: [{ ...manualJob, steps: manualJob.steps.filter(s => s !== manualStep) }] },
    { jobs: [{ ...manualJob, steps: [{ number: 2, name: 'Checkout exact target SHA' }, manualStep] }] },
    { jobs: [{ ...manualJob, steps: [{ ...manualStep, conclusion: 'failure' },
      { number: 5, name: 'Checkout exact target SHA' }] }] },
    { jobs: [{ ...manualJob, run_attempt: 2 }] },
    { jobs: [{ ...manualJob, head_sha: 'f'.repeat(40) }] },
    { jobs: [{ ...manualJob, steps: [
      { ...manualStep, name: 'Authenticate manual Staging Case 1474 SC-14 ' + 'c'.repeat(40) },
      { number: 5, name: 'Checkout exact target SHA' },
      { number: 6, name: 'Execute selected Cases in one job-scoped batch',
        status: 'completed', conclusion: 'success' },
    ] }] },
    { jobs: [{ ...manualJob, steps: [
      { number: 2, name: 'Checkout trusted discovery tooling' },
      manualStep, manualStep,
      { number: 5, name: 'Checkout exact target SHA' },
      { number: 6, name: 'Execute selected Cases in one job-scoped batch',
        status: 'completed', conclusion: 'success' },
    ] }] },
  ]) {
    if (bad.jobs[0].steps?.[0]?.name?.endsWith('c'.repeat(40))) {
      const forged = await attestManualStagingSource(valid, manualSource, {
        repository: 'BestNathan/nession', token: 'self-test',
        request: async () => bad,
      });
      assert.throws(() => assertSourceBoundRecord(valid, forged), /not bound/);
    } else {
      await assert.rejects(() => attestManualStagingSource(valid, manualSource, {
        repository: 'BestNathan/nession', token: 'self-test',
        request: async () => bad,
      }), /manual Case|missing or ambiguous/);
    }
  }
  assert.throws(() => assertSourceBoundRecord(
    { ...valid, issue: 1499 }, manuallyBound), /not bound/);
  assert.throws(() => assertSourceBoundRecord(
    { ...valid, criterion: 'SC-15' }, manuallyBound), /not bound/);
  assert.throws(() => assertSourceBoundRecord(
    { ...valid, run_attempt: 2 }, manuallyBound), /run identity/);
  // Correct run/attempt and input target still cannot attest a forged Case
  // tree; the tree must physically exist at the GitHub target commit.
  const forgedTree = { ...valid, case_tree_sha: 'f'.repeat(40) };
  forgedTree.execution_id = crypto.createHash('sha256').update(JSON.stringify({
    schema_version: 1, run_id: forgedTree.run_id, run_attempt: forgedTree.run_attempt,
    target_sha: forgedTree.target_sha, issue: forgedTree.issue,
    criterion: forgedTree.criterion, contract_sha256: forgedTree.contract_sha256,
    case_tree_sha: forgedTree.case_tree_sha,
  })).digest('hex');
  await assert.rejects(() => attestCaseRecord(forgedTree, {
    event: manualEvent, repository: 'BestNathan/nession',
    token: 'self-test', request: manualRequest,
  }), /Case Git tree does not match/);
  const replaceSourceTrees = (transform) => async (apiPath) => {
    const response = await attestationRequest(apiPath);
    if (response.tree && Array.isArray(response.tree)) return { ...response, tree: transform(response.tree) };
    return response;
  };
  // Canonical path is accepted only when the same source commit Git tree
  // authenticates its blob. No target-supplied manifest or alias is trusted.
  await attestCaseRecord(valid, { ...attestation,
    request: replaceSourceTrees((entries) => entries.map((entry) => ({
      ...entry, path: 'e2e/acceptance/cases/1474/SC-14',
    }))) });
  await assert.rejects(() => attestCaseRecord(valid, { ...attestation,
    request: replaceSourceTrees((entries) => [...entries,
      { ...entries[0], path: 'e2e/acceptance/cases/1474/SC-14' }]) }),
  /uniquely authenticated/);
  await assert.rejects(() => attestCaseRecord(valid, { ...attestation,
    request: replaceSourceTrees(() => []) }),
  /uniquely authenticated/);
  await assert.rejects(() => attestCaseRecord({ ...valid, execution_id: 'a'.repeat(64) }, attestation), /execution_id/);
  await assert.rejects(() => attestCaseRecord(valid, {
    ...attestation,
    request: async (apiPath) => {
      const response = await attestationRequest(apiPath);
      return response.tree && Array.isArray(response.tree)
        ? { ...response, tree: [{ ...response.tree[0], sha: 'e'.repeat(40) }] }
        : response;
    },
  }), /Case Git tree does not match/);
  await assert.rejects(() => attestCaseRecord(valid, {
    ...attestation,
    request: async (apiPath) => {
      const response = await attestationRequest(apiPath);
      return response.tree && Array.isArray(response.tree)
        ? { ...response, truncated: true }
        : response;
    },
  }), /truncated/);
  assert.equal(sourceRunIdentity(fixtureEvent, 'BestNathan/nession').head_sha, valid.target_sha);
  for (const path of [
    '.github/workflows/acceptance-cases.yml',
    'BestNathan/nession/.github/workflows/acceptance-cases.yml',
    '.github/workflows/acceptance-cases.yml@refs/heads/staging',
    'BestNathan/nession/.github/workflows/acceptance-cases.yml@refs/heads/staging',
  ]) {
    assert.equal(sourceRunIdentity({ workflow_run: {
      ...fixtureEvent.workflow_run, path,
    } }, 'BestNathan/nession').run_id, valid.run_id);
  }
  for (const path of [
    'other/.github/workflows/acceptance-cases.yml',
    '.github/workflows/acceptance-cases.yml@refs/heads/main',
    '.github/workflows/other.yml',
    '.github/workflows/acceptance-cases.yml/../acceptance-cases.yml',
    '.github/workflows/acceptance-cases.yml@refs/heads/staging@other',
    undefined,
  ]) {
    assert.throws(() => sourceRunIdentity({ workflow_run: {
      ...fixtureEvent.workflow_run, path,
    } }, 'BestNathan/nession'), /workflow_run.path|unexpected source workflow definition path/);
  }
  assert.throws(() => sourceRunIdentity({ workflow_run: { ...fixtureEvent.workflow_run, repository: {full_name: 'other/repo'} } }, 'BestNathan/nession'), /repository mismatch/);
  assert.equal(validateCaseRecord(valid).result, 'Pass');
  assert.equal(recordPath(valid), 'runs/2026-10-08/100-1/1474/SC-14.json');
  assert.throws(() => validateCaseRecord({ ...valid, case_revision: 'e'.repeat(40) }), /must equal target_sha/);
  assert.throws(() => validateCaseRecord({ ...valid, result: 'Pending' }), /disagrees/);
  assert.throws(
    () => validateCaseRecord({ ...valid, verifiers: [{ ...valid.verifiers[0], evidence: [] }] }),
    /requires concrete evidence/,
  );
  const enriched = enrichCaseRecord(valid, {
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/100',
    recordPath: recordPath(valid),
  });
  assert.match(enriched.provenance.source_result_sha256, /^[0-9a-f]{64}$/);
  assert.equal(enriched.evidence.artifact_name, 'acceptance-case-results-100-1');
  assert.equal(enriched.evidence.retention_days, 90);
  assert.equal(enriched.evidence.digest_scope, 'validated-source-record-json');
  assert.match(enriched.evidence.durability, /time-limited/);
  assert.throws(() => validateCaseRecord({ ...enriched, evidence: {
    ...enriched.evidence, retention_days: 3650 } }), /artifact evidence/);
  assert.throws(() => validateCaseRecord({ ...enriched, evidence: {
    ...enriched.evidence, sha256: '0'.repeat(64) } }), /artifact evidence/);
  const sourceEnriched = enrichCaseRecord(valid, {
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/100',
    recordPath: recordPath(valid), source,
  });
  const sourceIndex = caseIndexRecord(sourceEnriched);
  assert.equal(sourceIndex.schema_version, 1);
  assert.equal(sourceIndex.mode, 'acceptance');
  assert.equal(sourceIndex.source.head_sha, valid.target_sha);
  assert.equal(sourceIndex.execution_id, valid.execution_id);
  assert.equal(sourceIndex.record, recordPath(valid));
  assert.equal(caseIndexPath(sourceEnriched),
    'indexes/by-sha/' + valid.target_sha + '/acceptance/100-1-1474-SC-14.json');
  assert.throws(() => caseIndexRecord(valid), /authenticated source/);
  assert.throws(() => caseIndexRecord({...sourceEnriched,
    provenance: {...sourceEnriched.provenance, verified_source: {...source, run_id: 999}}}),
    /run identity/);
  assert.throws(() => caseIndexRecord({...sourceEnriched,
    provenance: {...sourceEnriched.provenance, record_path: 'runs/forged.json'}}),
    /record path differs/);
  // Lane-aware proof binding: deployed criteria require the exact environment
  // and immutable deployment identity; legacy criteria must not carry one.
  const deployment = {
    environment_id: 'staging-01',
    deployed_source_sha: 'b'.repeat(40),
    attestation_execution_id: 'e'.repeat(64),
    gitops_revision: 'f'.repeat(40),
    image_digests: {
      agent: 'sha256:' + '1'.repeat(64),
      server: 'sha256:' + '2'.repeat(64),
      ui: 'sha256:' + '3'.repeat(64),
    },
  };
  const deployedEntry = { when: 'deployed', environment: 'staging-01', method: 'case' };
  const bound = fixtureRecord({ deployment });
  assert.equal(assertDeploymentBinding(bound, deployedEntry).deployment.environment_id, 'staging-01');
  assert.throws(() => assertDeploymentBinding(fixtureRecord(), deployedEntry),
    /requires a deployment proof binding/);
  assert.throws(() => assertDeploymentBinding(bound, { when: 'pr', method: 'case' }),
    /only valid for a when:deployed/);
  assert.throws(() => assertDeploymentBinding(
    fixtureRecord({ deployment: { ...deployment, environment_id: 'staging' } }), deployedEntry),
  /cross-lane deployment proof/);
  assert.throws(() => assertDeploymentBinding(
    fixtureRecord({ deployment: { ...deployment, deployed_source_sha: 'c'.repeat(40) } }), deployedEntry),
  /must equal the Case target_sha/);
  assert.throws(() => validateCaseRecord(fixtureRecord({
    deployment: { ...deployment, image_digests: { ...deployment.image_digests, agent: 'latest' } },
  })), /agent deployment image digest is not immutable/);
  assert.throws(() => validateCaseRecord(fixtureRecord({
    deployment: { ...deployment, image_digests: { agent: deployment.image_digests.agent } },
  })), /server deployment image digest is not immutable/);
  assert.throws(() => validateCaseRecord(fixtureRecord({
    deployment: { ...deployment, attestation_execution_id: 'short' },
  })), /attestation_execution_id/);
  assert.throws(() => validateCaseRecord(fixtureRecord({
    deployment: { ...deployment, environment_id: 'Staging_01' },
  })), /invalid deployment environment_id/);
  // Deployed projection: only the exact stored attestation authorizes it.
  const deploySource = 'b'.repeat(40);
  const deployReceipt = {
    schema_version: 1, kind: 'nession_deployment_attestation', status: 'Attested',
    environment_id: 'staging-01', namespace: 'nession-staging-01',
    cluster_context: 'ci', gitops_revision: 'f'.repeat(40),
    observed_at: '2026-10-25T01:00:00Z', source_sha: deploySource,
    images: [
      { role: 'agent', declared_repository: 'ghcr.io/bestnathan/nession', repository: 'ghcr.io/bestnathan/nession', tag: 'agent-bbbbbbb', digest: 'sha256:' + '1'.repeat(64) },
      { role: 'server', declared_repository: 'ghcr.io/bestnathan/nession', repository: 'ghcr.io/bestnathan/nession', tag: 'server-bbbbbbb', digest: 'sha256:' + '2'.repeat(64) },
      { role: 'ui', declared_repository: 'ghcr.io/bestnathan/nession', repository: 'ghcr.io/bestnathan/nession', tag: 'ui-bbbbbbb', digest: 'sha256:' + '3'.repeat(64) },
    ],
    workloads: ['agent', 'server', 'ui'].map((role, index) => ({
      role, name: 'nession-' + role, namespace: 'nession-staging-01',
      uid: 'uid-' + role, generation: 3, observed_generation: 3, ready: true,
      image: 'ghcr.io/bestnathan/nession:' + role + '-bbbbbbb',
      image_id: 'ghcr.io/bestnathan/nession@sha256:' + String(index + 1).repeat(64),
      declared_repository: 'ghcr.io/bestnathan/nession',
      repository: 'ghcr.io/bestnathan/nession',
      digest: 'sha256:' + String(index + 1).repeat(64),
    })),
  };
  const deployAttestation = enrichReceipt(deployReceipt, {
    source: { repository: 'BestNathan/nession', run_id: 700, run_attempt: 1,
      workflow_id: 7, event: 'workflow_dispatch', head_sha: 'c'.repeat(40), head_branch: 'main' },
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/700',
    recordPath: 'runs/2026-10-25/700-1/deployment/staging-01.json',
  });
  const deployBinding = {
    environment_id: 'staging-01',
    deployed_source_sha: deploySource,
    attestation_execution_id: deployAttestation.execution_id,
    gitops_revision: deployReceipt.gitops_revision,
    image_digests: { agent: deployReceipt.images[0].digest, server: deployReceipt.images[1].digest, ui: deployReceipt.images[2].digest },
  };
  const deployedIssueBody = [
    '## Success Criteria', '- [ ] SC-07 Deployed proof.', '',
    '## Acceptance Plan', '\x60\x60\x60yaml', 'acceptance:', '  SC-07:',
    '    when: deployed', '    environment: staging-01', '    method: case',
    '\x60\x60\x60', '',
    '## Acceptance Report', '| Criterion | Result | Evidence |', '|---|---|---|',
    '| SC-07 | Pending | - |',
  ].join('\n').replace(/\\x60/g, '\x60');
  const deployedIssue = { number: 1799, title: 'deployed', state: 'open',
    labels: [{ name: 'requirement' }], body: deployedIssueBody };
  const deployContext = buildAcceptanceContext(deployedIssue, 'post-merge', {
    method: 'case', targetRef: deploySource, deployment: 'staging-01',
    deploymentBinding: { ...deployBinding, attested: true }, runId: 100,
  });
  const deployedRecord = fixtureRecord({
    issue: 1799, criterion: 'SC-07', criterion_text: deployContext.criteria[0].text,
    stage: 'post-merge', target_sha: deploySource, case_revision: deploySource,
    contract_sha256: deployContext.contract_sha256,
    deployment: deployBinding,
  });
  for (const runtimeProfile of ['full-stack-local', 'claimed-remote-staging']) {
    await assert.rejects(() => applyCaseRecord({...deployedRecord, runtime_profile: runtimeProfile}, {
      repository: 'BestNathan/nession', token: 'offline-proof',
      request: () => assert.fail('local or caller-claimed runtime must not access the Issue writer'),
      deploymentRecords: [{path: 'runs/2026-10-25/700-1/deployment/staging-01.json', record: deployAttestation}],
    }), /requires an authorized remote application runtime/);
  }
  assert.throws(() => verifyDeployedProof(deployedRecord, null),
    /requires trusted deployment records/);
  assert.throws(() => verifyDeployedProof({
    ...deployedRecord, deployment: { ...deployBinding, environment_id: 'staging' },
  }, [{ path: 'x', record: deployAttestation }]), /environment disagrees/);
  assert.throws(() => verifyDeployedProof({
    ...deployedRecord, deployment: { ...deployBinding,
      image_digests: { ...deployBinding.image_digests, agent: 'sha256:' + '9'.repeat(64) } },
  }, [{ path: 'x', record: deployAttestation }]), /agent deployed Case digest disagrees/);

  assert.throws(() => verifyDeployedProof(deployedRecord,
    [{path: 'first', record: deployAttestation}, {path: 'ambiguous', record: deployAttestation}]),
  /missing or ambiguous/);
  assert.throws(() => verifyDeployedProof({...deployedRecord, target_sha: 'f'.repeat(40)},
    [{path: 'first', record: deployAttestation}]), /target SHA disagrees/);
  assert.throws(() => verifyDeployedProof({...deployedRecord, deployment: {
    ...deployedRecord.deployment, gitops_revision: 'e'.repeat(40),
  }}, [{path: 'first', record: deployAttestation}]), /GitOps revision disagrees/);

  // #2614: a `workflow_dispatch` run reports the ref tip as
  // workflow_run.head_sha, not the deployed SHA. The attested deployment
  // record authorizes the source; the branch-head rule must not, and the run
  // identity plus execution digest are still enforced.
  const deployedSource = {
    repository: 'BestNathan/nession', run_id: deployedRecord.run_id,
    run_attempt: deployedRecord.run_attempt, event: 'workflow_dispatch',
    head_sha: 'c'.repeat(40), head_branch: 'main', workflow_id: 9,
  };
  const deployedRecords = [{ path: 'runs/2026-10-25/700-1/deployment/staging-01.json', record: deployAttestation }];
  // The Case runner mints execution_id from the record's own fields; the bare
  // fixture default is not that digest, so derive it before the positive case.
  const deployedExecution = crypto.createHash('sha256').update(JSON.stringify({
    schema_version: 1, run_id: deployedRecord.run_id, run_attempt: deployedRecord.run_attempt,
    target_sha: deployedRecord.target_sha, issue: deployedRecord.issue,
    criterion: deployedRecord.criterion, contract_sha256: deployedRecord.contract_sha256,
    case_tree_sha: deployedRecord.case_tree_sha,
  })).digest('hex');
  const boundDeployed = { ...deployedRecord, execution_id: deployedExecution };
  assert.equal(assertDeployedSourceRecord(boundDeployed, deployedSource, deployedRecords).issue, 1799);
  assert.throws(() => assertDeployedSourceRecord({ ...boundDeployed, run_id: 7 }, deployedSource, deployedRecords),
    /run identity/);
  assert.throws(() => assertDeployedSourceRecord(boundDeployed, deployedSource, null),
    /requires trusted deployment records/);
  assert.throws(() => assertDeployedSourceRecord({ ...boundDeployed, stage: 'staging' }, deployedSource, deployedRecords),
    /post-merge compatibility stage/);
  assert.throws(() => assertDeployedSourceRecord({
    ...boundDeployed,
    deployment: { ...boundDeployed.deployment, environment_id: 'staging' },
  }, deployedSource, deployedRecords), /environment disagrees/);
  assert.throws(() => assertDeployedSourceRecord({ ...boundDeployed, execution_id: 'a'.repeat(64) },
    deployedSource, deployedRecords), /execution_id/);
  assert.throws(() => assertSourceBoundRecord(boundDeployed, deployedSource),
    /not the authenticated source workflow head/);

  // The SHA index carries the deployment binding instead of the branch head.
  const deployedEnriched = enrichCaseRecord(boundDeployed, {
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/100',
    recordPath: recordPath(boundDeployed), source: deployedSource,
  });
  const deployedIndex = caseIndexRecord(deployedEnriched, { deploymentRecords: deployedRecords });
  assert.equal(deployedIndex.target_sha, deployedRecord.target_sha);
  assert.equal(deployedIndex.deployment.environment_id, 'staging-01');
  assert.equal(deployedIndex.deployment.source_sha, deployedRecord.target_sha);
  assert.notEqual(deployedIndex.source.head_sha, deployedIndex.target_sha);
  assert.throws(() => caseIndexRecord(deployedEnriched), /requires trusted deployment records/);
  assert.throws(() => caseIndexRecord(deployedEnriched, { deploymentRecords: [] }),
    /missing or ambiguous/);

  // #5560: an unrelated gitops advance (e.g. shared staging) must not block
  // projecting an Issue-slot deployed Case when the slot overlay and allocation
  // are unchanged; any overlay or allocation mutation must still fail closed.
  const newerGitops = 'e'.repeat(40);
  const slotOverlay = [{ name: 'isolated', type: 'dir', sha: 'a'.repeat(40) }];
  const slotPool = (overrides = {}) => ({
    content: Buffer.from(JSON.stringify({
      schema_version: 1,
      slots: [{
        environment_id: 'staging-01',
        state: 'allocated',
        owner_issue: 1799,
        allocation_id: 'alloc-5560',
        desired: { source_sha: deploySource },
        ...overrides,
      }],
    })).toString('base64'),
  });
  const issueSlotRecord = {
    ...deployedEnriched,
    issue_session_evidence: { allocation_id: 'alloc-5560' },
  };
  const makeSlotApi = ({ currentOverlay = slotOverlay, poolOverrides = {} } = {}) => async (apiPath) => {
    if (apiPath === `/repos/BestNathan/nession/contents/environments/staging-01?ref=${deployBinding.gitops_revision}`) {
      return slotOverlay;
    }
    if (apiPath === `/repos/BestNathan/nession/contents/environments/staging-01?ref=${newerGitops}`) {
      return currentOverlay;
    }
    if (apiPath === `/repos/BestNathan/nession/contents/environments/issue-pool.json?ref=${newerGitops}`) {
      return slotPool(poolOverrides);
    }
    throw new Error('unexpected slot fence API path: ' + apiPath);
  };
  assert.equal(
    await issueSlotGitopsUnchanged(issueSlotRecord, newerGitops, {
      repository: 'BestNathan/nession', token: 'offline-proof', request: makeSlotApi(),
    }),
    true,
    'unchanged slot overlay and allocation must pass fence',
  );
  for (const [label, opts] of [
    ['changed overlay', { currentOverlay: [{ name: 'isolated', type: 'dir', sha: 'b'.repeat(40) }] }],
    ['changed allocation', { poolOverrides: { allocation_id: 'alloc-other' } }],
    ['changed owner', { poolOverrides: { owner_issue: 9999 } }],
    ['released slot', { poolOverrides: { state: 'free' } }],
  ]) {
    assert.equal(
      await issueSlotGitopsUnchanged(issueSlotRecord, newerGitops, {
        repository: 'BestNathan/nession', token: 'offline-proof', request: makeSlotApi(opts),
      }),
      false,
      label + ' must fail closed',
    );
  }
  assert.equal(
    await issueSlotGitopsUnchanged(deployedEnriched, newerGitops, {
      repository: 'BestNathan/nession', token: 'offline-proof', request: makeSlotApi(),
    }),
    false,
    'non-issue-session record must not use slot fence',
  );
  const stagingTree = [{ name: 'nession', type: 'dir', sha: 'c'.repeat(40) }, { name: 'mcp', type: 'dir', sha: 'd'.repeat(40) }];
  const chromeStagingRecord = {
    ...deployedEnriched,
    runtime_profile: CHROME_STAGING_PROFILE,
    deployment: { ...deployedEnriched.deployment, environment_id: 'staging' },
  };
  const makeStagingTreeApi = (currentTree = stagingTree) => async (apiPath) => {
    if (apiPath === `/repos/BestNathan/nession/contents/environments/staging?ref=${chromeStagingRecord.deployment.gitops_revision}`) {
      return stagingTree;
    }
    if (apiPath === `/repos/BestNathan/nession/contents/environments/staging?ref=${newerGitops}`) {
      return currentTree;
    }
    throw new Error('unexpected staging fence API path: ' + apiPath);
  };
  assert.equal(
    await stagingEnvironmentGitopsUnchanged(chromeStagingRecord, newerGitops, {
      repository: 'BestNathan/nession', token: 'offline-proof', request: makeStagingTreeApi(),
    }),
    true,
    'unchanged staging overlay must pass fence across unrelated gitops commits',
  );
  assert.equal(
    await stagingEnvironmentGitopsUnchanged(chromeStagingRecord, newerGitops, {
      repository: 'BestNathan/nession', token: 'offline-proof',
      request: makeStagingTreeApi([{ name: 'nession', type: 'dir', sha: 'e'.repeat(40) }]),
    }),
    false,
    'changed staging overlay must fail closed',
  );
  assert.equal(
    await stagingEnvironmentGitopsUnchanged(deployedEnriched, newerGitops, {
      repository: 'BestNathan/nession', token: 'offline-proof', request: makeStagingTreeApi(),
    }),
    false,
    'non-staging-profile record must fail closed',
  );

  // #3611: historical exact-head PR Case ingestion and negative trust fixtures.
  const smokeSha = 'b'.repeat(40);
  const smokeIssueBody = [
    '## Success Criteria',
    '- [ ] SC-14 Browser Session metadata invalidates on new incarnation.',
    '## Acceptance Plan',
    '~~~yaml',
    'acceptance:',
    '  SC-14:',
    '    when: pr',
    '    method: case',
    '~~~',
    '## Acceptance Report',
    '| Criterion | Result | Evidence |',
    '|---|---|---|',
    '| SC-14 | Pending | Awaiting exact-head browser Case |',
  ].join('\n').replaceAll('~~~', String.fromCharCode(96).repeat(3));
  let smokeIssue = { number: 1474, title: 'Browser metadata cache',
    state: 'open', labels: [{ name: 'bug' }], body: smokeIssueBody };
  const smokeContext = buildAcceptanceContext(smokeIssue, 'pr', {
    method: 'case', targetRef: smokeSha, runId: 100,
  });
  const smokeRecord = fixtureRecord({ stage: 'pr', target_sha: smokeSha,
    case_revision: smokeSha,
    criterion_text: 'Browser Session metadata invalidates on new incarnation.',
    contract_sha256: smokeContext.contract_sha256 });
  smokeRecord.execution_id = crypto.createHash('sha256').update(JSON.stringify({
    schema_version: 1, run_id: smokeRecord.run_id,
    run_attempt: smokeRecord.run_attempt, target_sha: smokeRecord.target_sha,
    issue: smokeRecord.issue, criterion: smokeRecord.criterion,
    contract_sha256: smokeRecord.contract_sha256,
    case_tree_sha: smokeRecord.case_tree_sha,
  })).digest('hex');
  const smokeRun = { ...fixtureEvent.workflow_run,
    name: 'Acceptance / Case Smoke',
    path: '.github/workflows/acceptance-case-smoke.yml',
    event: 'pull_request', head_branch: 'fix/1474-cache',
    head_sha: smokeSha, workflow_id: 17,
    created_at: '2026-11-14T19:19:11Z', run_number: 1, pull_requests: [] };
  const smokeSource = sourceRunIdentity({ workflow_run: smokeRun }, 'BestNathan/nession');
  assert.equal(smokeSource.source_kind, 'pr-smoke');
  for (const bad of [
    { path: '.github/workflows/acceptance-cases.yml' },
    { event: 'workflow_dispatch' },
    { conclusion: 'failure' },
  ]) {
    assert.throws(() => sourceRunIdentity({
      workflow_run: { ...smokeRun, ...bad },
    }, 'BestNathan/nession'));
  }
  const smokePr = { number: 70, title: 'fix: metadata', body: 'Refs #1474',
    state: 'closed', merged: true,
    head: { sha: smokeSha, ref: smokeRun.head_branch,
      repo: { full_name: 'BestNathan/nession' } },
    base: { ref: 'staging', repo: { full_name: 'BestNathan/nession' } },
    created_at: '2026-11-14T18:00:00Z', merged_at: '2026-11-14T20:00:00Z' };
  const stepNames = ['Validate canonical Case contracts and generic selection',
    'Select PR-linked Case-method proofs (trusted main policy)',
    'Run selected source-aligned Cases through one job-scoped batch',
    'Run actions/upload-artifact@v4'];
  const smokeJob = { id: 41, name: 'case-smoke', run_id: 100,
    run_attempt: 1, head_sha: smokeSha, status: 'completed',
    conclusion: 'success', steps: stepNames.map((name, index) => ({
      name, number: index + 1, status: 'completed', conclusion: 'success' })) };
  const smokeArtifact = { id: 55, name: 'acceptance-case-smoke-100-1',
    expired: false, size_in_bytes: 1024,
    workflow_run: { id: 100, head_sha: smokeSha } };
  const smokeQuality = ['ci-quality.yml', 'e2e-tests.yml'].map((name, index) => ({
    id: 80 + index, path: '.github/workflows/' + name,
    event: 'pull_request', head_sha: smokeSha, head_branch: smokeRun.head_branch,
    repository: { full_name: 'BestNathan/nession' },
    head_repository: { full_name: 'BestNathan/nession' },
    status: 'completed', conclusion: 'success', run_attempt: 1,
    run_number: 1, created_at: smokeRun.created_at }));
  const smokeApi = async (path, options = {}, overrides = {}) => {
    if (path.endsWith('/actions/runs/100')) return overrides.run ?? smokeRun;
    if (path.endsWith('/commits/' + smokeSha + '/pulls?per_page=100'))
      return overrides.linked ?? [{ number: 70 }];
    if (path.endsWith('/pulls/70')) return overrides.pr ?? smokePr;
    if (path.endsWith('/attempts/1/jobs?per_page=100'))
      return { total_count: 1, jobs: [overrides.job ?? smokeJob] };
    if (path.endsWith('/runs/100/artifacts?per_page=100'))
      return { total_count: 1, artifacts: [overrides.artifact ?? smokeArtifact] };
    if (path.includes('/actions/runs?head_sha=' + smokeSha))
      return { total_count: 2, workflow_runs: overrides.checks ?? smokeQuality };
    if (path.endsWith('/issues/1474')) {
      if (options.method === 'PATCH') smokeIssue = { ...smokeIssue, body: options.body.body };
      return smokeIssue;
    }
    throw Error('unmocked PR Case source: ' + path);
  };
  const smokeOptions = { repository: 'BestNathan/nession', token: 'offline-proof' };
  const certifiedSmoke = await attestPrSmokeSource(smokeRecord, smokeSource, {
    ...smokeOptions, request: smokeApi });
  assert.equal(certifiedSmoke.pr_binding.pr_number, 70);
  assert.equal(certifiedSmoke.pr_binding.artifact_id, 55);
  assert.equal(assertSourceBoundRecord(smokeRecord, certifiedSmoke).stage, 'pr');
  assert.throws(() => assertSourceBoundRecord(smokeRecord, smokeSource));
  assert.throws(() => assertSourceBoundRecord({
    ...smokeRecord, contract_sha256: 'f'.repeat(64),
  }, certifiedSmoke), /execution_id/);
  assert.throws(() => assertSourceBoundRecord({
    ...smokeRecord, run_attempt: 2,
  }, certifiedSmoke), /run identity/);
  for (const [label, overrides] of [
    ['stale head', { pr: { ...smokePr, head: { ...smokePr.head, sha: 'f'.repeat(40) } } }],
    ['wrong issue', { pr: { ...smokePr, body: 'Refs #9000' } }],
    ['wrong base', { pr: { ...smokePr, base: { ...smokePr.base, ref: 'unknown' } } }],
    ['unmerged closure', { pr: { ...smokePr, merged: false, state: 'closed' } }],
    ['run after merge', { run: { ...smokeRun, created_at: '2026-11-15T20:00:00Z' } }],
    ['skipped execution', { job: { ...smokeJob,
      steps: smokeJob.steps.map(step => step.name.startsWith('Run selected')
        ? { ...step, conclusion: 'skipped' } : step) } }],
    ['failed source job', { job: { ...smokeJob, conclusion: 'failure' } }],
    ['wrong job attempt', { job: { ...smokeJob, run_attempt: 2 } }],
    ['expired artifact', { artifact: { ...smokeArtifact, expired: true } }],
    ['wrong artifact attempt', { artifact: { ...smokeArtifact, name: 'acceptance-case-smoke-100-2' } }],
    ['required E2E pending', { checks: smokeQuality.map((run, index) =>
      index === 1 ? { ...run, conclusion: 'skipped' } : run) }],
    ['required CI wrong SHA', { checks: smokeQuality.map((run, index) =>
      index === 0 ? { ...run, head_sha: 'f'.repeat(40) } : run) }],
  ]) {
    await assert.rejects(() => attestPrSmokeSource(smokeRecord, smokeSource, {
      ...smokeOptions, request: (path, opts) => smokeApi(path, opts, overrides),
    }), undefined, label + ' must fail closed');
  }
  await assert.rejects(() => attestPrSmokeSource({
    ...smokeRecord, result: 'Pending',
    verifiers: [{ ...smokeRecord.verifiers[0], result: 'Pending' }],
  }, smokeSource, { ...smokeOptions, request: smokeApi }), /Pass-only/);
  const smokeEnriched = enrichCaseRecord(smokeRecord, {
    workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/100',
    recordPath: recordPath(smokeRecord), source: certifiedSmoke });
  const smokeIndex = caseIndexRecord(smokeEnriched);
  assert.equal(smokeIndex.stage, 'pr');
  assert.equal(smokeIndex.source.pr_binding.case_job_id, 41);
  await assert.rejects(() => applyCaseRecord(smokeRecord, {
    ...smokeOptions, request: smokeApi,
  }), /immutable trusted Store provenance/);
  assert.deepEqual(await applyCaseRecord(smokeEnriched, {
    ...smokeOptions, request: smokeApi,
  }), { projected: true, changed: true });
  assert.match(smokeIssue.body, /- \[x\] SC-14/);
  assert.match(smokeIssue.body, /\| SC-14 \| Pass \| run 100;/);
  assert.equal((await applyCaseRecord(smokeEnriched, {
    ...smokeOptions, request: smokeApi,
  })).projected, false, 'replay cannot rewrite accepted SC');
  smokeIssue = { ...smokeIssue, body: smokeIssueBody.replace('method: case', 'method: agent') };
  await assert.rejects(() => applyCaseRecord(smokeEnriched, {
    ...smokeOptions, request: smokeApi,
  }), /contract digest|selected method/);

  console.log('acceptance Case ingest self-test: provenance, deployment binding and record validation passed');
}

/**
 * The trusted deployment store records the ingest job collected (or null).
 * Set by the workflow after it clones the append-only results branch.
 */
function deploymentRecordsFromEnv() {
  const path = process.env.DEPLOYMENT_RECORDS_JSON ?? '';
  return path ? JSON.parse(fs.readFileSync(path, 'utf8')) : null;
}

async function main() {
  const command = process.argv[2];
  if (command === 'self-test') return selfTest();
  if (command === 'validate') {
    const record = validateCaseRecord(JSON.parse(fs.readFileSync(process.argv[3], 'utf8')));
    process.stdout.write(JSON.stringify(record) + '\n');
    return;
  }
  if (command === 'record-path') {
    process.stdout.write(recordPath(JSON.parse(fs.readFileSync(process.argv[3], 'utf8'))) + '\n');
    return;
  }
  if (command === 'index') {
    const record = JSON.parse(fs.readFileSync(process.argv[3], 'utf8'));
    const output = process.argv[4];
    if (!output) throw new Error('index RECORD OUTPUT required');
    const entry = caseIndexRecord(record, { deploymentRecords: deploymentRecordsFromEnv() });
    fs.writeFileSync(output, JSON.stringify(entry, null, 2) + '\n');
    process.stdout.write(caseIndexPath(record) + '\n');
    return;
  }
  if (command === 'prepare-deployed') {
    const [input, output, result] = process.argv.slice(3);
    const event = JSON.parse(fs.readFileSync(input, 'utf8'));
    const repository = process.env.GITHUB_REPOSITORY;
    const token = process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN;
    const bindings = await stagingMcpHandoff(event, {repository, token});
    if (!bindings) {
      const source = deploymentRunIdentity(event, repository);
      process.stdout.write(JSON.stringify({run_id: source.run_id, run_attempt: source.run_attempt,
        source_kind: 'no-case', source_conclusion: 'success',
        source_url: 'https://github.com/' + repository + '/actions/runs/' + source.run_id}) + '\n');
      return;
    }
    await waitForEndStagingRecord(bindings, {repository, token});
    const {item} = await readStagingMcpCase(bindings, {repository, token, requirePending: true});
    fs.writeFileSync(output, JSON.stringify({remote_staging_mcp: bindings}) + '\n', {flag: 'wx'});
    fs.writeFileSync(result, JSON.stringify(item) + '\n', {flag: 'wx'});
    process.stdout.write(JSON.stringify({
      run_id: item.run_id, run_attempt: item.run_attempt, source_kind: stagingMcpCaseKind,
      source_conclusion: 'success', source_url: 'https://github.com/' + repository + '/actions/runs/' + item.run_id,
    }) + '\n');
    return;
  }
  if (command === 'prepare-event') {
    const input = process.argv[3] || process.env.GITHUB_EVENT_PATH;
    const output = process.argv[4];
    if (!input || !output) throw new Error('prepare-event EVENT OUT required');
    const event = JSON.parse(fs.readFileSync(input, 'utf8'));
    const resolved = await resolveCaseIngestSourceEvent(event, {
      repository: process.env.GITHUB_REPOSITORY,
      token: process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN,
    });
    fs.writeFileSync(output, JSON.stringify(resolved.event) + '\n', { flag: 'wx' });
    process.stdout.write(JSON.stringify({
      run_id: resolved.source.run_id, run_attempt: resolved.source.run_attempt,
      source_kind: resolved.source.source_kind ?? 'merged-case',
      source_conclusion: resolved.event.workflow_run.conclusion,
      source_url: 'https://github.com/' + resolved.source.repository +
        '/actions/runs/' + resolved.source.run_id,
    }) + '\n');
    return;
  }
  if (command === 'attest') {
    const record = JSON.parse(fs.readFileSync(process.argv[3], 'utf8'));
    const event = JSON.parse(fs.readFileSync(process.argv[4] || process.env.GITHUB_EVENT_PATH, 'utf8'));
    await attestCaseRecord(record, {
      event, repository: process.env.GITHUB_REPOSITORY,
      token: process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN,
      deploymentRecords: deploymentRecordsFromEnv(),
    });
    process.stdout.write(recordPath(record) + '\n');
    return;
  }
  if (command === 'enrich') {
    const input = JSON.parse(fs.readFileSync(process.argv[3], 'utf8'));
    const output = process.argv[4];
    const event = JSON.parse(fs.readFileSync(process.argv[7] || process.env.GITHUB_EVENT_PATH, 'utf8'));
    const { source } = await attestCaseRecord(input, {
      event, repository: process.env.GITHUB_REPOSITORY,
      token: process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN,
      deploymentRecords: deploymentRecordsFromEnv(),
    });
    const enriched = enrichCaseRecord(input, {
      workflowUrl: process.argv[5],
      recordPath: process.argv[6],
      source,
    });
    fs.writeFileSync(output, JSON.stringify(enriched, null, 2) + '\n');
    return;
  }
  if (command === 'apply') {
    const record = JSON.parse(fs.readFileSync(process.argv[3], 'utf8'));
    const result = await applyCaseRecord(record, {
      repository: process.env.GITHUB_REPOSITORY,
      token: process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN,
      deploymentRecords: deploymentRecordsFromEnv(),
    });
    process.stdout.write(JSON.stringify(result) + '\n');
    return;
  }
  throw new Error('usage: node scripts/acceptance-case-ingest.mjs <self-test|validate FILE|prepare-event EVENT OUT|attest FILE EVENT|record-path FILE|index RECORD OUTPUT|enrich IN OUT WORKFLOW_URL RECORD_PATH EVENT|apply FILE>');
}

if (import.meta.url === 'file://' + process.argv[1]) {
  main().catch((error) => {
    console.error(error instanceof Error ? error.stack ?? error.message : String(error));
    process.exitCode = 1;
  });
}
