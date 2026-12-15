// Protected Main Quality policy readback (#5231 SC-05). Re-authenticates the
// exact ordinary main push and a subsequent ordinary PR Quality execution,
// their archived protected-policy pins, and an owner-sanitized effective
// branch-protection configuration readback committed on protected Main.
// Evidence only: this module never grants an SC verdict or changes protection.
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {readMainPolicyHealth} from './ci/quality-plan-review.mjs';
import {verifyJobArtifact} from './ci/quality-impact-receipts.mjs';
import {readQualityArtifact} from './evidence/quality-artifact.mjs';
import {collectQualityHistory} from './evidence/quality-history.mjs';
import {completedStep, only, successfulJob} from './evidence/quality-attempt.mjs';
import {readAttemptJobs} from './evidence/reader.mjs';

const REPO = 'BestNathan/nession';
const SHA = /^[a-f0-9]{40}$/;
const DIGEST = /^[0-9a-f]{64}$/;
const positive = value => Number.isSafeInteger(value) && value > 0;
const sorted = values => [...values].sort();

function fail(message) {
  throw new Error('Quality policy readback: ' + message);
}

function requireFact(ok, message) {
  if (!ok) fail(message);
}

function configuredPinText(text, expectedSha, label) {
  requireFact(typeof text === 'string' && text === expectedSha + '\n',
    label + ' archived pin content differs from the exact protected Main revision');
  requireFact(SHA.test(expectedSha), label + ' expected pin SHA is invalid');
}

function executedGateIdsFromJobs(jobsPayload, expectedCount, label) {
  requireFact(Array.isArray(jobsPayload?.jobs), label + ' job inventory is missing');
  const ids = [];
  for (const job of jobsPayload.jobs) {
    if (!String(job?.name ?? '').startsWith('Gate ')) continue;
    for (const step of job.steps ?? []) {
      if (!String(step?.name ?? '').startsWith('Execute Gate ') ||
          step.conclusion === 'skipped') continue;
      requireFact(step.status === 'completed' && step.conclusion === 'success',
        label + ' Gate step did not succeed: ' + step.name);
      ids.push(step.name.slice('Execute Gate '.length));
    }
  }
  ids.sort();
  requireFact(new Set(ids).size === ids.length, label + ' executed Gate IDs are not unique');
  requireFact(ids.length === expectedCount, label + ' executed Gate ID count differs from plan');
  return ids;
}

function checkMainAndPullIdentity({
  repository, targetSha, observation, mainHealth, pullReceipt, mainRun, prRun,
}) {
  const o = observation;
  requireFact(repository === REPO && o.repository === REPO, 'foreign repository');
  requireFact(SHA.test(targetSha) && targetSha === o.main.head,
    'target differs from exact protected Main push evidence');
  for (const value of [o.main.head, o.main.base, o.pull.head, o.pull.base, o.pull.policySha]) {
    requireFact(SHA.test(value), 'invalid observation SHA');
  }
  requireFact(o.pull.base === o.main.head && o.pull.policySha === o.main.head,
    'PR observation base/policy is not the exact Main push SHA');
  requireFact(mainHealth?.head === o.main.head && mainHealth?.policy === o.main.head &&
    mainHealth?.base === o.main.base, 'main health source/policy/base differs from observation');
  requireFact(String(mainHealth.health?.run) === String(o.main.runId) &&
    String(mainHealth.health?.attempt) === String(o.main.attempt),
    'main health Run/Attempt differs from observation');
  requireFact(positive(mainHealth.health?.job), 'missing main verifier job');
  requireFact(mainHealth.health?.artifact === o.main.planArtifactId &&
    mainHealth.health?.artifactDigest === o.main.planArtifactDigest,
    'main plan artifact differs from observation');
  requireFact(mainHealth.health?.planDigest === o.main.reportDigest,
    'main plan digest differs from observation');
  requireFact(mainHealth.health?.selected === o.main.selected &&
    mainHealth.health?.executed === o.main.selected,
    'main plan execution is incomplete or differs from observation');
  requireFact(String(o.main.attempt) === '1' && String(o.pull.attempt) === '1',
    'pin archive evidence requires the first attempt');

  requireFact(pullReceipt?.pr === o.pull.prNumber &&
    pullReceipt?.head_sha === o.pull.head &&
    pullReceipt?.policy_sha === o.pull.policySha &&
    String(pullReceipt?.run_id) === String(o.pull.runId) &&
    String(pullReceipt?.attempt) === String(o.pull.attempt),
    'PR Quality receipt identity differs from observation');
  requireFact(pullReceipt?.plan_digest === o.pull.reportDigest &&
    pullReceipt?.plan_artifact_id === o.pull.planArtifactId,
    'PR plan artifact/digest differs from observation');
  requireFact(pullReceipt?.selected === o.pull.selected &&
    pullReceipt?.executed === o.pull.selected,
    'PR plan execution is incomplete or differs from observation');
  requireFact(positive(pullReceipt?.verifier_job), 'missing PR verifier job');

  requireFact(mainRun?.id === Number(o.main.runId) &&
    mainRun?.run_attempt === Number(o.main.attempt) &&
    mainRun?.event === 'push' && mainRun?.head_branch === 'main' &&
    mainRun?.head_sha === o.main.head && mainRun?.status === 'completed' &&
    mainRun?.conclusion === 'success' &&
    mainRun?.repository?.full_name === REPO &&
    mainRun?.head_repository?.full_name === REPO,
    'main run identity is not the exact successful protected Main push');
  requireFact(prRun?.id === Number(o.pull.runId) &&
    prRun?.run_attempt === Number(o.pull.attempt) &&
    prRun?.event === 'pull_request' && prRun?.head_sha === o.pull.head &&
    prRun?.status === 'completed' && prRun?.conclusion === 'success' &&
    prRun?.path === '.github/workflows/ci-quality.yml' &&
    prRun?.repository?.full_name === REPO &&
    prRun?.head_repository?.full_name === REPO &&
    Array.isArray(prRun?.pull_requests),
    'PR run identity is not an ordinary successful Quality attempt');
  requireFact(Number.isFinite(Date.parse(mainRun.updated_at)) &&
    Number.isFinite(Date.parse(prRun.created_at)) &&
    Date.parse(prRun.created_at) >= Date.parse(mainRun.updated_at),
    'PR Quality attempt is not subsequent to main Quality completion');
}

function checkQualityScopeAndPin({
  jobsPayload, artifacts, run, expected, expectedPinId, expectedPinDigest, pinText,
}) {
  const checkScope = (scope) => {
    successfulJob(scope, run);
    completedStep(scope, 'Pin protected Main policy for the Quality run');
    completedStep(scope, 'Preserve the protected policy pin for reruns');
    completedStep(scope, 'Bind protected Quality policy [' + expected.policySha + ']');
    completedStep(scope, 'Assert single live Quality pipeline');
  };
  const scope = only(jobsPayload.jobs.filter(job => job.name === 'scope'), 'Quality scope job');
  checkScope(scope);
  requireFact(!jobsPayload.jobs.some(job => job.name === 'native-macos-check'),
    'standalone native-macos-check job present');
  const pin = verifyJobArtifact(artifacts, 'quality-policy-' + expected.runId, scope, run,
    {head: expected.head});
  requireFact(pin.id === expectedPinId, 'archived policy pin artifact ID differs');
  requireFact(pin.digest === expectedPinDigest, 'archived policy pin artifact digest differs');
  configuredPinText(pinText, expected.policySha, expected.label);
  return {scope, pin};
}

function checkConfigurationReadback({
  repository, issueNumber, observation, branch, receiptBlob, receiptLineage,
}) {
  const o = observation;
  requireFact(receiptBlob?.type === 'file' && receiptBlob?.encoding === 'base64' &&
    typeof receiptBlob?.content === 'string' &&
    positive(receiptBlob?.size) && receiptBlob.size <= 128 * 1024,
    'unsafe or missing protected Main configuration receipt blob');
  const bytes = Buffer.from(receiptBlob.content, 'base64');
  requireFact(bytes.length === receiptBlob.size, 'configuration receipt size mismatch');
  const blobSha = createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex');
  requireFact(blobSha === receiptBlob.sha, 'configuration receipt Git blob hash mismatch');
  requireFact(blobSha === o.receipt.blobSha &&
    receiptBlob.sha === o.receipt.blobSha,
    'configuration receipt is not the pinned protected-Main object');
  const sha256 = createHash('sha256').update(bytes).digest('hex');
  requireFact(DIGEST.test(o.receipt.sha256) && sha256 === o.receipt.sha256,
    'configuration receipt SHA-256 differs from pinned readback');
  let receipt;
  try {
    receipt = JSON.parse(bytes.toString('utf8'));
  } catch {
    fail('configuration receipt is not valid JSON');
  }
  requireFact(receipt?.schema_version === 1 &&
    receipt?.kind === 'quality_policy_configuration_readback', 'unexpected configuration receipt kind');
  requireFact(receipt?.issue === issueNumber && o.receipt.issue === issueNumber,
    'configuration receipt belongs to another Issue');
  requireFact(receipt?.repository === repository && receipt?.branch === 'main',
    'configuration receipt repository/branch differs');
  requireFact(typeof receipt?.observed_at === 'string' &&
    /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$/.test(receipt.observed_at) &&
    Number.isFinite(Date.parse(receipt.observed_at)), 'invalid readback timestamp');
  requireFact(SHA.test(receipt?.observed_main_sha) &&
    receipt.observed_main_sha === o.receipt.observedMainSha,
    'configuration receipt observed Main differs from observation');
  requireFact(receiptLineage?.merge_base_commit?.sha === receipt.observed_main_sha,
    'configuration receipt observed Main is outside protected Main lineage');
  requireFact(branch?.name === 'main' && branch?.protected === true &&
    SHA.test(branch?.commit?.sha), 'Main branch is not protected at configuration readback');
  requireFact(JSON.stringify(receipt.configuration) === JSON.stringify(o.receipt.configuration),
    'configuration readback differs from expected effective protection');
  requireFact(JSON.stringify(receipt.rules) === JSON.stringify(o.receipt.rules) &&
    Array.isArray(o.receipt.rules) && o.receipt.rules.length === 0,
    'repository ruleset readback differs from expected empty rules');
  const required = receipt.configuration?.required_status_checks;
  requireFact(required?.strict === true &&
    Array.isArray(required.contexts) &&
    Array.isArray(required.checks) &&
    required.contexts.length === required.checks.length &&
    required.contexts.every(context => required.checks.some(check => check.context === context)),
    'effective required status checks are incomplete');
  return {receipt, blobSha, sha256};
}

export function verifyQualityPolicyEvidence(input) {
  try {
    return verifyQualityPolicyEvidenceSchema(input);
  } catch (error) {
    if (error instanceof Error && error.message.startsWith('Quality policy readback:')) throw error;
    throw new Error('Quality policy readback: ' + (error instanceof Error ? error.message : String(error)),
      {cause: error});
  }
}

function verifyQualityPolicyEvidenceSchema({
  repository, issueNumber, targetSha, observation,
  mainHealth, mainRun, mainJobs, mainArtifacts, mainPinText,
  pullReceipt, prRun, prJobs, prArtifacts, prPinText,
  branch, receiptBlob, receiptLineage,
}) {
  const o = observation;
  checkMainAndPullIdentity({repository, targetSha, observation, mainHealth, pullReceipt, mainRun, prRun});
  const mainExpected = {
    head: o.main.head, policySha: o.main.head, runId: o.main.runId, label: 'main Quality',
  };
  const pullExpected = {
    head: o.pull.head, policySha: o.pull.policySha, runId: o.pull.runId, label: 'PR Quality',
  };
  const mainScope = checkQualityScopeAndPin({
    jobsPayload: mainJobs, artifacts: mainArtifacts, run: mainRun, expected: mainExpected,
    expectedPinId: o.main.pinArtifactId,
    expectedPinDigest: o.main.pinArtifactDigest, pinText: mainPinText,
  }).scope;
  completedStep(mainScope,
    'Preserve exact-source Quality plan [' + o.main.reportDigest + ']');
  const mainIds = executedGateIdsFromJobs(mainJobs, mainHealth.health.executed, 'main Quality');
  const pullScope = checkQualityScopeAndPin({
    jobsPayload: prJobs, artifacts: prArtifacts, run: prRun, expected: pullExpected,
    expectedPinId: o.pull.pinArtifactId,
    expectedPinDigest: o.pull.pinArtifactDigest, pinText: prPinText,
  }).scope;
  completedStep(pullScope,
    'Preserve exact-source Quality plan [' + o.pull.reportDigest + ']');
  requireFact(Array.isArray(pullReceipt.executed_ids) &&
    pullReceipt.executed_ids.length === pullReceipt.executed &&
    pullReceipt.executed_ids.every(id => typeof id === 'string'),
    'PR executed Gate ID receipts are missing');
  const pullIds = sorted(pullReceipt.executed_ids);
  requireFact(new Set(pullIds).size === pullIds.length, 'duplicate PR executed Gate ID');
  requireFact(JSON.stringify(executedGateIdsFromJobs(prJobs, pullReceipt.executed, 'PR Quality')) ===
    JSON.stringify(pullIds), 'PR Gate job receipts differ from the verified plan receipt');
  const config = checkConfigurationReadback({
    repository, issueNumber, observation: o, branch, receiptBlob, receiptLineage,
  });
  const required = config.receipt.configuration.required_status_checks;
  return {
    kind: 'protected_quality_policy_readback',
    target_sha: o.main.head,
    repository,
    issue: issueNumber,
    main: {
      head_sha: o.main.head,
      base_sha: o.main.base,
      policy_sha: mainHealth.policy,
      run_id: mainHealth.health.run,
      attempt: mainHealth.health.attempt,
      verifier_job_id: mainHealth.health.job,
      plan_digest: mainHealth.health.planDigest,
      plan_artifact_id: mainHealth.health.artifact,
      plan_artifact_digest: mainHealth.health.artifactDigest,
      pin_artifact_id: o.main.pinArtifactId,
      pin_artifact_digest: o.main.pinArtifactDigest,
      pinned_policy_sha: mainPinText.trim(),
      selected_gate_count: mainHealth.health.selected,
      executed_gate_count: mainHealth.health.executed,
      executed_gate_ids: mainIds,
      all_planned_gate_receipts_verified: true,
      single_live_pipeline: true,
      standalone_native_check_job: false,
    },
    pull: {
      pr: pullReceipt.pr,
      head_sha: pullReceipt.head_sha,
      base_sha: o.pull.base,
      policy_sha: pullReceipt.policy_sha,
      run_id: pullReceipt.run_id,
      attempt: pullReceipt.attempt,
      verifier_job_id: pullReceipt.verifier_job,
      plan_digest: pullReceipt.plan_digest,
      plan_artifact_id: pullReceipt.plan_artifact_id,
      pin_artifact_id: o.pull.pinArtifactId,
      pin_artifact_digest: o.pull.pinArtifactDigest,
      pinned_policy_sha: prPinText.trim(),
      selected_gate_count: pullReceipt.selected,
      executed_gate_count: pullReceipt.executed,
      executed_gate_ids: pullIds,
      all_planned_gate_receipts_verified: true,
      base_equals_main_push_sha: o.pull.base === o.main.head,
      pin_matches_main_push_sha: prPinText.trim() === o.main.head,
      subsequent_to_main_quality: true,
      single_live_pipeline: true,
      standalone_native_check_job: false,
    },
    configuration_readback: {
      source: 'repository-owner authenticated read-only API readback committed on protected Main',
      path: o.receipt.path,
      blob_sha: config.blobSha,
      sha256: config.sha256,
      object_verified_on_protected_main: true,
      observed_at: config.receipt.observed_at,
      observed_main_sha: config.receipt.observed_main_sha,
      observed_main_sha_in_protected_main_lineage: true,
      branch_protected: true,
      configuration: config.receipt.configuration,
      rules: config.receipt.rules,
      effective_required_contexts: required.contexts,
      effective_required_checks: required.checks,
      strict: required.strict,
      required_contexts_preserved: true,
      no_privilege_change_claimed: true,
    },
    provenance: 'Trusted-main authenticated readback: exact main push Quality run and ' +
      'subsequent ordinary PR Quality run verified through the canonical attempt/matrix ' +
      'verifier; archived quality-policy pin contents equal the exact protected Main SHA; ' +
      'owner-sanitized branch-protection readback is pinned by Git blob and SHA-256 on ' +
      'protected Main. Evidence only; establishes no SC verdict.',
  };
}

export async function collectQualityPolicyReadback({
  repository, sha, get, binding, issueNumber, readArtifact = readQualityArtifact,
}) {
  requireFact(repository === REPO && binding?.observation?.repository === REPO,
    'wrong repository');
  const o = binding.observation;
  requireFact(sha.toLowerCase() === o.main.head, 'target differs from binding anchor');
  const api = resource => get('/repos/' + repository + '/' + resource);

  const mainHealth = await readMainPolicyHealth({
    head: o.main.head, runId: o.main.runId, attempt: o.main.attempt,
  }, get, readArtifact);
  const mainRoute = 'actions/runs/' + o.main.runId + '/attempts/' + o.main.attempt;
  const [mainRun, mainJobs, mainArtifacts] = await Promise.all([
    api(mainRoute),
    readAttemptJobs(api, mainRoute + '/jobs?per_page=100'),
    api('actions/runs/' + o.main.runId + '/artifacts?per_page=100'),
  ]);
  const mainScope = only(mainJobs.jobs.filter(job => job.name === 'scope'), 'main Quality scope job');
  const mainPin = verifyJobArtifact(mainArtifacts, 'quality-policy-' + o.main.runId,
    mainScope, mainRun, {head: o.main.head});
  requireFact(mainPin.id === o.main.pinArtifactId && mainPin.digest === o.main.pinArtifactDigest,
    'main archived policy pin metadata differs from observation');
  const mainPinText = await readArtifact(mainPin, 'sha');

  const pullReceipt = await collectQualityHistory({
    repository, sha, get, binding: {observation: o.pull},
  }, artifact => readArtifact(artifact, 'quality-impact.json'));
  if (!pullReceipt) return null;
  const prRoute = 'actions/runs/' + o.pull.runId + '/attempts/' + o.pull.attempt;
  const [prRun, prJobs, prArtifacts] = await Promise.all([
    api(prRoute),
    readAttemptJobs(api, prRoute + '/jobs?per_page=100'),
    api('actions/runs/' + o.pull.runId + '/artifacts?per_page=100'),
  ]);
  const prScope = only(prJobs.jobs.filter(job => job.name === 'scope'), 'PR Quality scope job');
  const prPin = verifyJobArtifact(prArtifacts, 'quality-policy-' + o.pull.runId,
    prScope, prRun, {head: o.pull.head});
  requireFact(prPin.id === o.pull.pinArtifactId && prPin.digest === o.pull.pinArtifactDigest,
    'PR archived policy pin metadata differs from observation');
  const prPinText = await readArtifact(prPin, 'sha');

  const [branch, receiptBlob, receiptLineage] = await Promise.all([
    api('branches/main'),
    api('contents/' + o.receipt.path + '?ref=main'),
    api('compare/' + o.receipt.observedMainSha + '...main?per_page=1'),
  ]);
  return verifyQualityPolicyEvidence({
    repository, issueNumber, targetSha: sha, observation: o,
    mainHealth, mainRun, mainJobs, mainArtifacts, mainPinText,
    pullReceipt, prRun, prJobs, prArtifacts, prPinText,
    branch, receiptBlob, receiptLineage,
  });
}

function gitBlobSha(bytes) {
  return createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex');
}

export function selfTestQualityPolicyReadback() {
  const repo = REPO;
  const mainSha = '1'.repeat(40);
  const mainBase = '2'.repeat(40);
  const mainRunId = '5001';
  const prHead = '3'.repeat(40);
  const prRunId = '5002';
  const prNumber = 6001;
  const mainDigest = 'a'.repeat(64);
  const prDigest = 'b'.repeat(64);
  const observedMain = '4'.repeat(40);
  const config = {
    required_status_checks: {
      strict: true,
      contexts: ['rust-check', 'web-check', 'nession/convergence-qualification'],
      checks: [
        {context: 'rust-check', app_id: 15368},
        {context: 'web-check', app_id: 15368},
        {context: 'nession/convergence-qualification', app_id: 15368},
      ],
    },
    required_pull_request_reviews: {
      dismiss_stale_reviews: false, require_code_owner_reviews: false,
      require_last_push_approval: false, required_approving_review_count: 0,
    },
    required_signatures: false, enforce_admins: true, required_linear_history: false,
    allow_force_pushes: false, allow_deletions: false, block_creations: false,
    required_conversation_resolution: false, lock_branch: false, allow_fork_syncing: false,
    restrictions: null,
  };
  const receiptPath = 'docs/engineering/receipts/5231-quality-policy-configuration-readback.json';
  const receipt = {
    schema_version: 1, kind: 'quality_policy_configuration_readback', issue: 5231,
    repository: repo, branch: 'main', observed_at: '2026-12-15T04:56:11Z',
    observed_main_sha: observedMain, configuration: config, rules: [],
  };
  const bytes = Buffer.from(JSON.stringify(receipt, null, 2) + '\n');
  const blobSha = gitBlobSha(bytes);
  const sha256 = createHash('sha256').update(bytes).digest('hex');
  const receiptBlob = {
    type: 'file', encoding: 'base64', size: bytes.length, sha: blobSha,
    content: bytes.toString('base64'),
  };
  const observation = {
    repository: repo,
    main: {
      head: mainSha, base: mainBase, runId: mainRunId, attempt: '1', reportDigest: mainDigest,
      selected: 2, planArtifactId: 701, planArtifactDigest: 'sha256:' + 'c'.repeat(64),
      pinArtifactId: 702, pinArtifactDigest: 'sha256:' + 'd'.repeat(64),
    },
    pull: {
      prNumber, runId: prRunId, attempt: '1', head: prHead, base: mainSha,
      policySha: mainSha, reportDigest: prDigest, selected: 1,
      planArtifactId: 703, pinArtifactId: 704,
      pinArtifactDigest: 'sha256:' + 'e'.repeat(64),
    },
    receipt: {
      path: receiptPath, issue: 5231, blobSha, sha256, observedMainSha: observedMain,
      configuration: config, rules: [],
    },
  };
  const identity = {repository: {full_name: repo}, head_repository: {full_name: repo}};
  const mainRun = {
    id: Number(mainRunId), run_attempt: 1, event: 'push', head_branch: 'main',
    head_sha: mainSha, status: 'completed', conclusion: 'success',
    path: '.github/workflows/ci-quality.yml',
    created_at: '2026-12-15T04:17:36Z', updated_at: '2026-12-15T04:27:39Z', ...identity,
  };
  const prRun = {
    id: Number(prRunId), run_attempt: 1, event: 'pull_request', head_branch: 'fixture',
    head_sha: prHead, status: 'completed', conclusion: 'success',
    path: '.github/workflows/ci-quality.yml', pull_requests: [],
    created_at: '2026-12-15T04:28:53Z', updated_at: '2026-12-15T04:31:44Z', ...identity,
  };
  const step = name => ({name, status: 'completed', conclusion: 'success'});
  const gateJob = (jobName, gateIds) => ({
    id: 800, name: jobName, run_id: mainRun.id, run_attempt: 1, head_sha: mainRun.head_sha,
    status: 'completed', conclusion: 'success',
    steps: gateIds.map(id => step('Execute Gate ' + id)),
  });
  const mainJobs = {total_count: 3, jobs: [
    {id: 801, name: 'scope', run_id: mainRun.id, run_attempt: 1, head_sha: mainSha,
      status: 'completed', conclusion: 'success', started_at: '2026-12-15T04:17:40Z',
      completed_at: '2026-12-15T04:19:00Z', steps: [
        step('Pin protected Main policy for the Quality run'),
        step('Preserve the protected policy pin for reruns'),
        step('Bind protected Quality policy [' + mainSha + ']'),
        step('Preserve exact-source Quality plan [' + mainDigest + ']'),
        step('Assert single live Quality pipeline'),
      ]},
    {...gateJob('Gate alpha [' + mainDigest + ']', ['alpha']), id: 802,
      run_id: mainRun.id, run_attempt: 1, head_sha: mainSha, started_at: '2026-12-15T04:19:00Z',
      completed_at: '2026-12-15T04:20:00Z'},
    {...gateJob('Gate beta [' + mainDigest + ']', ['beta']), id: 803,
      run_id: mainRun.id, run_attempt: 1, head_sha: mainSha, started_at: '2026-12-15T04:20:00Z',
      completed_at: '2026-12-15T04:21:00Z'},
  ]};
  const artifact = (id, name, digest, run, sha, created_at = '2026-12-15T04:18:00Z') => ({
    id, name, expired: false, size_in_bytes: 161, digest,
    created_at,
    workflow_run: {id: run.id, head_sha: sha},
  });
  const mainArtifacts = {total_count: 1, artifacts: [
    artifact(702, 'quality-policy-' + mainRunId, observation.main.pinArtifactDigest, mainRun, mainSha),
  ]};
  const prJobs = {total_count: 2, jobs: [
    {id: 810, name: 'scope', run_id: prRun.id, run_attempt: 1, head_sha: prHead,
      status: 'completed', conclusion: 'success', started_at: '2026-12-15T04:28:55Z',
      completed_at: '2026-12-15T04:29:20Z', steps: [
        step('Pin protected Main policy for the Quality run'),
        step('Preserve the protected policy pin for reruns'),
        step('Bind protected Quality policy [' + mainSha + ']'),
        step('Preserve exact-source Quality plan [' + prDigest + ']'),
        step('Assert single live Quality pipeline'),
      ]},
    {...gateJob('Gate alpha [' + prDigest + ']', ['alpha']), id: 811,
      run_id: prRun.id, run_attempt: 1, head_sha: prHead,
      started_at: '2026-12-15T04:29:20Z', completed_at: '2026-12-15T04:30:00Z'},
  ]};
  const prArtifacts = {total_count: 1, artifacts: [
    artifact(704, 'quality-policy-' + prRunId, observation.pull.pinArtifactDigest, prRun, prHead,
      '2026-12-15T04:29:00Z'),
  ]};
  const mainHealth = {
    head: mainSha, base: mainBase, policy: mainSha,
    health: {run: Number(mainRunId), attempt: 1, job: 812, artifact: 701,
      artifactDigest: observation.main.planArtifactDigest, planDigest: mainDigest,
      selected: 2, executed: 2},
  };
  const pullReceipt = {
    head_sha: prHead, pr: prNumber, policy_sha: mainSha, run_id: Number(prRunId), attempt: 1,
    verifier_job: 813, selected: 1, executed: 1, plan_digest: prDigest,
    plan_artifact_id: 703, executed_ids: ['alpha'],
  };
  const params = {
    repository: repo, issueNumber: 5231, targetSha: mainSha, observation,
    mainHealth, mainRun, mainJobs, mainArtifacts, mainPinText: mainSha + '\n',
    pullReceipt, prRun, prJobs, prArtifacts, prPinText: mainSha + '\n',
    branch: {name: 'main', protected: true, commit: {sha: observedMain}},
    receiptBlob, receiptLineage: {merge_base_commit: {sha: observedMain}},
  };
  const proof = verifyQualityPolicyEvidence(params);
  assert.equal(proof.main.executed_gate_count, 2);
  assert.equal(proof.main.pin_artifact_id, 702);
  assert.equal(proof.pull.pin_artifact_id, 704);
  assert.deepEqual(proof.pull.executed_gate_ids, ['alpha']);
  assert.equal(proof.configuration_readback.configuration.enforce_admins, true);
  assert.deepEqual(proof.configuration_readback.effective_required_contexts,
    ['rust-check', 'web-check', 'nession/convergence-qualification']);
  const clone = value => JSON.parse(JSON.stringify(value));
  const receiptBytes = Buffer.from(JSON.stringify({
    ...clone(receipt), configuration: {...clone(config), enforce_admins: false},
  }) + '\n');
  const badReceiptBlob = {
    ...receiptBlob, size: receiptBytes.length,
    content: receiptBytes.toString('base64'),
    sha: gitBlobSha(receiptBytes),
  };
  const badReceiptObs = {
    ...observation,
    receipt: {...observation.receipt,
      blobSha: badReceiptBlob.sha,
      sha256: createHash('sha256').update(receiptBytes).digest('hex')},
  };
  const negatives = [
    {pull: {...pullReceipt, policy_sha: prHead}},
    {pull: {...pullReceipt, executed_ids: ['alpha', 'alpha']}},
    {mainAuth: {...mainHealth, policy: prHead}},
    {mainJobPatch: jobs => ({...jobs, jobs: jobs.jobs.map(job => job.name === 'scope' ? {
      ...job, steps: job.steps.filter(s => s.name !== 'Preserve the protected policy pin for reruns'),
    } : job)})},
    {mainNative: jobs => ({...jobs, jobs: [...jobs.jobs, {
      id: 899, name: 'native-macos-check', run_id: mainRun.id, run_attempt: 1,
      head_sha: mainSha, status: 'completed', conclusion: 'success', steps: [],
    }]})},
    {mainPinText: mainSha},
    {prPinText: prHead + '\n'},
    {mainPlanDigest: {...mainHealth, health: {...mainHealth.health, planDigest: prDigest}}},
    {branch: {...params.branch, protected: false}},
    {receiptBlob: {...receiptBlob, content: Buffer.from('{}\n').toString('base64'), size: 3}},
    {receiptLineage: {merge_base_commit: {sha: mainBase}}},
    {receipt: {...observation, receipt: {...observation.receipt, blobSha: '0'.repeat(40)}}},
    {receipt: badReceiptObs},
    {prTiming: {...prRun, created_at: '2026-12-15T04:00:00Z'}},
    {prRun: {...prRun, event: 'push'}},
    {mainRun: {...mainRun, conclusion: 'failure'}},
  ];
  for (const patch of negatives) {
    const args = {...params};
    if (patch.pull) args.pullReceipt = patch.pull;
    if (patch.mainAuth) args.mainHealth = patch.mainAuth;
    if (patch.mainJobPatch) args.mainJobs = patch.mainJobPatch(params.mainJobs);
    if (patch.mainNative) args.mainJobs = patch.mainNative(params.mainJobs);
    if (patch.mainPinText !== undefined) args.mainPinText = patch.mainPinText;
    if (patch.prPinText !== undefined) args.prPinText = patch.prPinText;
    if (patch.mainPlanDigest) args.mainHealth = patch.mainPlanDigest;
    if (patch.branch) args.branch = patch.branch;
    if (patch.receiptBlob) args.receiptBlob = patch.receiptBlob;
    if (patch.receiptLineage) args.receiptLineage = patch.receiptLineage;
    if (patch.receipt) args.observation = patch.receipt;
    if (patch.prTiming) args.prRun = patch.prTiming;
    if (patch.prRun) args.prRun = patch.prRun;
    if (patch.mainRun) args.mainRun = patch.mainRun;
    assert.throws(() => verifyQualityPolicyEvidence(args), /Quality policy readback/);
  }
}
