// Owner: #4580 SC-01. Unified Full Regression V2 identity, versioned schemas,
// purpose authorization and release qualification contract.
// Pure module: no network, filesystem, credential or GitHub write access.
import { createHash } from 'node:crypto';

export const SCHEMA_VERSION = 1;
export const REPOSITORY = 'BestNathan/nession';
export const DEFAULT_SUITE_CONTRACT_ID = 'full-playwright-v1';
export const DEFAULT_RUNTIME_PROFILE = 'ubuntu-24.04-chromium-w1';

export const PURPOSES = Object.freeze([
  'main_periodic',
  'staging_periodic',
  'production_release',
  'manual',
  'repair_verify',
]);

export const REQUEST_STATES = Object.freeze([
  'requested',
  'admitted',
  'attached',
  'waiting',
  'satisfied',
  'failed',
  'superseded',
  'blocked',
]);

export const EXECUTION_STATES = Object.freeze([
  'queued',
  'dispatching',
  'dispatched',
  'running',
  'ingesting',
  'completed',
  'retry_wait',
  'blocked',
]);

export const TERMINAL_OUTCOMES = Object.freeze([
  'pass',
  'fail',
  'flaky',
  'infra_error',
  'cancelled',
  'not_executed',
  'incomplete',
]);

export const VERDICTS = Object.freeze([
  'NOT_DUE',
  'IN_FLIGHT',
  'NOT_EXECUTED',
  'PASS',
  'FAIL',
  'FLAKY',
  'INFRA_ERROR',
  'BLOCKED',
]);

export const SHA40 = /^[0-9a-f]{40}$/;
export const SHA256_HEX = /^[0-9a-f]{64}$/;
export const SHA256_DIGEST = /^sha256:[0-9a-f]{64}$/;
export const LANE_ID = /^[a-z][a-z0-9-]{0,62}$/;
export const CONTRACT_ID = /^[a-z][a-z0-9._-]{0,95}$/;
export const PRIORITY_BY_PURPOSE = Object.freeze({
  production_release: 400,
  repair_verify: 300,
  manual: 200,
  staging_periodic: 100,
  main_periodic: 100,
});

const RELEASE_ELIGIBLE_EVENTS = Object.freeze(['workflow_dispatch', 'push']);
const ALLOWED_MANUAL_AUTH_SOURCES = Object.freeze(['owner_dispatch', 'comment_router']);

function stableJson(value) {
  if (value === null || typeof value !== 'object') return JSON.stringify(value);
  if (Array.isArray(value)) return '[' + value.map(stableJson).join(',') + ']';
  const keys = Object.keys(value).sort();
  return '{' + keys.map(k => JSON.stringify(k) + ':' + stableJson(value[k])).join(',') + '}';
}

function sha256(value) {
  return createHash('sha256').update(typeof value === 'string' ? value : stableJson(value)).digest('hex');
}

function isNonNegInt(value) {
  return Number.isSafeInteger(value) && value >= 0;
}

function isPosInt(value) {
  return Number.isSafeInteger(value) && value > 0;
}

function isIsoTime(value) {
  return typeof value === 'string' && value.length > 0 && Number.isFinite(Date.parse(value));
}

function failResult(reason, detail = null) {
  return { authorized: false, reason, ...(detail ? { detail } : {}) };
}

export function computeRequestId({ purpose, sourceEventIdentity }) {
  if (!PURPOSES.includes(purpose)) {
    throw new Error('full-regression-v2: invalid purpose for request_id');
  }
  if (!sourceEventIdentity || typeof sourceEventIdentity !== 'object' || Array.isArray(sourceEventIdentity)) {
    throw new Error('full-regression-v2: sourceEventIdentity object required for request_id');
  }
  const keys = Object.keys(sourceEventIdentity);
  if (keys.length === 0) {
    throw new Error('full-regression-v2: sourceEventIdentity must not be empty');
  }
  return sha256({ schema_version: SCHEMA_VERSION, kind: 'full_request_id', purpose, sourceEventIdentity });
}

export function computeExecutionId({
  repository = REPOSITORY,
  targetSha,
  suiteContractId = DEFAULT_SUITE_CONTRACT_ID,
  runtimeProfile = DEFAULT_RUNTIME_PROFILE,
  forceGeneration = 0,
}) {
  if (repository !== REPOSITORY) {
    throw new Error('full-regression-v2: untrusted repository for execution_id');
  }
  if (!SHA40.test(String(targetSha ?? ''))) {
    throw new Error('full-regression-v2: exact 40-hex targetSha required for execution_id');
  }
  if (!CONTRACT_ID.test(String(suiteContractId ?? ''))) {
    throw new Error('full-regression-v2: invalid suiteContractId for execution_id');
  }
  if (!CONTRACT_ID.test(String(runtimeProfile ?? ''))) {
    throw new Error('full-regression-v2: invalid runtimeProfile for execution_id');
  }
  if (!isNonNegInt(forceGeneration)) {
    throw new Error('full-regression-v2: forceGeneration must be a non-negative integer');
  }
  return sha256({
    schema_version: SCHEMA_VERSION,
    kind: 'full_execution_id',
    repository,
    target_sha: targetSha,
    suite_contract_id: suiteContractId,
    runtime_profile: runtimeProfile,
    force_generation: forceGeneration,
  });
}

export function validateRequest(request) {
  if (!request || typeof request !== 'object' || Array.isArray(request)) {
    throw new Error('full-regression-v2: request must be an object');
  }
  if (request.schema_version !== SCHEMA_VERSION) {
    throw new Error('full-regression-v2: unsupported request schema_version');
  }
  if (!SHA256_HEX.test(String(request.request_id ?? ''))) {
    throw new Error('full-regression-v2: invalid request_id');
  }
  if (!PURPOSES.includes(request.purpose)) {
    throw new Error('full-regression-v2: invalid request purpose');
  }
  if (!isIsoTime(request.requested_at)) {
    throw new Error('full-regression-v2: invalid requested_at timestamp');
  }
  if (typeof request.target_ref !== 'string' || request.target_ref.trim().length === 0) {
    throw new Error('full-regression-v2: target_ref is required');
  }
  // Branch names are never execution identities; target_sha must be immutable 40-hex.
  if (!SHA40.test(String(request.target_sha ?? ''))) {
    throw new Error('full-regression-v2: target_sha must be an exact 40-character hex SHA');
  }
  if (request.repository !== REPOSITORY) {
    throw new Error('full-regression-v2: untrusted request repository');
  }
  if (!CONTRACT_ID.test(String(request.suite_contract_id ?? ''))) {
    throw new Error('full-regression-v2: invalid suite_contract_id');
  }
  if (!CONTRACT_ID.test(String(request.runtime_profile ?? ''))) {
    throw new Error('full-regression-v2: invalid runtime_profile');
  }
  if (!isNonNegInt(request.force_generation ?? 0)) {
    throw new Error('full-regression-v2: invalid force_generation');
  }
  if (!REQUEST_STATES.includes(request.state)) {
    throw new Error('full-regression-v2: invalid request state');
  }
  if (request.purpose === 'staging_periodic' && !LANE_ID.test(String(request.lane ?? ''))) {
    throw new Error('full-regression-v2: staging_periodic request requires a valid lane');
  }
  if (request.lane != null && !LANE_ID.test(String(request.lane))) {
    throw new Error('full-regression-v2: invalid lane identifier');
  }
  if (request.priority != null && !Number.isSafeInteger(request.priority)) {
    throw new Error('full-regression-v2: invalid request priority');
  }
  if (request.deadline != null && !isIsoTime(request.deadline)) {
    throw new Error('full-regression-v2: invalid request deadline');
  }
  if (request.execution_id != null && !SHA256_HEX.test(String(request.execution_id))) {
    throw new Error('full-regression-v2: invalid linked execution_id');
  }
  if (!request.source_event_identity || typeof request.source_event_identity !== 'object') {
    throw new Error('full-regression-v2: source_event_identity is required');
  }
  const expectedId = computeRequestId({
    purpose: request.purpose,
    sourceEventIdentity: request.source_event_identity,
  });
  if (request.request_id !== expectedId) {
    throw new Error('full-regression-v2: request_id does not match purpose and source_event_identity');
  }
  return request;
}

export function validateExecution(execution) {
  if (!execution || typeof execution !== 'object' || Array.isArray(execution)) {
    throw new Error('full-regression-v2: execution must be an object');
  }
  if (execution.schema_version !== SCHEMA_VERSION) {
    throw new Error('full-regression-v2: unsupported execution schema_version');
  }
  if (!SHA256_HEX.test(String(execution.execution_id ?? ''))) {
    throw new Error('full-regression-v2: invalid execution_id');
  }
  if (execution.repository !== REPOSITORY) {
    throw new Error('full-regression-v2: untrusted execution repository');
  }
  if (!SHA40.test(String(execution.target_sha ?? ''))) {
    throw new Error('full-regression-v2: execution target_sha must be 40-hex');
  }
  if (!CONTRACT_ID.test(String(execution.suite_contract_id ?? ''))) {
    throw new Error('full-regression-v2: invalid execution suite_contract_id');
  }
  if (!CONTRACT_ID.test(String(execution.runtime_profile ?? ''))) {
    throw new Error('full-regression-v2: invalid execution runtime_profile');
  }
  if (!isNonNegInt(execution.force_generation ?? 0)) {
    throw new Error('full-regression-v2: invalid execution force_generation');
  }
  const expectedId = computeExecutionId({
    repository: execution.repository,
    targetSha: execution.target_sha,
    suiteContractId: execution.suite_contract_id,
    runtimeProfile: execution.runtime_profile,
    forceGeneration: execution.force_generation ?? 0,
  });
  if (execution.execution_id !== expectedId) {
    throw new Error('full-regression-v2: execution_id digest mismatch');
  }
  if (!EXECUTION_STATES.includes(execution.state)) {
    throw new Error('full-regression-v2: invalid execution state');
  }
  if (!isPosInt(execution.version) || !isPosInt(execution.epoch) || !isPosInt(execution.attempt)) {
    throw new Error('full-regression-v2: version, epoch and attempt must be positive integers');
  }
  if (execution.state === 'completed' && !TERMINAL_OUTCOMES.includes(execution.outcome)) {
    throw new Error('full-regression-v2: completed execution requires a valid terminal outcome');
  }
  if (execution.checked_out_sha != null && !SHA40.test(String(execution.checked_out_sha))) {
    throw new Error('full-regression-v2: invalid checked_out_sha');
  }
  if (execution.artifact_digest != null && !SHA256_DIGEST.test(String(execution.artifact_digest))) {
    throw new Error('full-regression-v2: invalid artifact_digest');
  }
  if (!Array.isArray(execution.request_ids)) {
    throw new Error('full-regression-v2: execution request_ids must be an array');
  }
  if (execution.release_eligible != null && typeof execution.release_eligible !== 'boolean') {
    throw new Error('full-regression-v2: release_eligible must be a boolean');
  }
  if (execution.source_event != null && !['schedule', 'workflow_dispatch', 'push'].includes(execution.source_event)) {
    throw new Error('full-regression-v2: invalid execution source_event');
  }
  return execution;
}

export function validateQualification(qualification) {
  if (!qualification || typeof qualification !== 'object' || Array.isArray(qualification)) {
    throw new Error('full-regression-v2: qualification must be an object');
  }
  if (qualification.schema_version !== SCHEMA_VERSION || qualification.kind !== 'full_regression_qualification') {
    throw new Error('full-regression-v2: invalid qualification schema');
  }
  if (!PURPOSES.includes(qualification.purpose)) {
    throw new Error('full-regression-v2: invalid qualification purpose');
  }
  if (!SHA256_HEX.test(String(qualification.request_id ?? '')) ||
      !SHA256_HEX.test(String(qualification.execution_id ?? ''))) {
    throw new Error('full-regression-v2: qualification requires valid request_id and execution_id');
  }
  if (!SHA40.test(String(qualification.target_sha ?? ''))) {
    throw new Error('full-regression-v2: qualification target_sha must be 40-hex');
  }
  if (!isPosInt(qualification.epoch) || !isPosInt(qualification.run_id) || !isPosInt(qualification.run_attempt)) {
    throw new Error('full-regression-v2: qualification requires positive epoch, run_id and run_attempt');
  }
  if (!SHA256_DIGEST.test(String(qualification.artifact_digest ?? ''))) {
    throw new Error('full-regression-v2: qualification requires valid sha256 artifact_digest');
  }
  if (!isIsoTime(qualification.qualified_at)) {
    throw new Error('full-regression-v2: qualification requires valid qualified_at');
  }
  if (!['PASS', 'FAIL', 'REJECTED'].includes(qualification.decision)) {
    throw new Error('full-regression-v2: invalid qualification decision');
  }
  return qualification;
}

export function authorizePurpose({ request, sourceContext }) {
  try {
    validateRequest(request);
  } catch (error) {
    return failResult('INVALID_REQUEST', error.message);
  }
  if (!sourceContext || typeof sourceContext !== 'object') {
    return failResult('MISSING_SOURCE_CONTEXT');
  }
  if (sourceContext.repository !== REPOSITORY) {
    return failResult('UNTRUSTED_REPOSITORY');
  }
  if (sourceContext.target_sha !== request.target_sha) {
    return failResult('TARGET_SHA_MISMATCH');
  }
  if (sourceContext.reachable_from_ref !== true) {
    return failResult('TARGET_SHA_NOT_REACHABLE');
  }
  if ((request.force_generation ?? 0) > 0) {
    if (sourceContext.force_authorized !== true ||
        typeof request.force_reason !== 'string' ||
        request.force_reason.trim().length < 5) {
      return failResult('UNAUTHORIZED_FORCE_GENERATION');
    }
  }
  if (request.purpose === 'production_release') {
    if (request.target_ref !== 'main' || sourceContext.workflow_head_branch !== 'main') {
      return failResult('RELEASE_REQUIRES_MAIN_REF');
    }
    if (sourceContext.target_declared_ref !== 'main') {
      return failResult('RELEASE_DISPATCH_TARGET_NOT_MAIN');
    }
    if (sourceContext.event === 'schedule' || sourceContext.schedule_only === true) {
      return failResult('SCHEDULE_ONLY_NOT_RELEASE_ELIGIBLE');
    }
    if (!RELEASE_ELIGIBLE_EVENTS.includes(sourceContext.event)) {
      return failResult('RELEASE_EVENT_NOT_ELIGIBLE');
    }
    if (sourceContext.event === 'workflow_dispatch' && sourceContext.release_eligible_dispatch !== true) {
      return failResult('RELEASE_DISPATCH_NOT_QUALIFIED');
    }
  }
  if (request.purpose === 'staging_periodic') {
    if (!LANE_ID.test(String(request.lane ?? ''))) {
      return failResult('MISSING_STAGING_LANE');
    }
    if (sourceContext.registered_lane_ref !== request.target_ref) {
      return failResult('LANE_REF_MISMATCH');
    }
    if (sourceContext.deployment_attested !== true) {
      return failResult('MISSING_DEPLOYMENT_ATTESTATION');
    }
  }
  if (request.purpose === 'manual') {
    if (!ALLOWED_MANUAL_AUTH_SOURCES.includes(sourceContext.manual_auth_source)) {
      return failResult('UNAUTHORIZED_MANUAL_REQUEST');
    }
  }
  if (request.purpose === 'repair_verify') {
    if (!isPosInt(sourceContext.linked_bug_issue) || sourceContext.fix_merged !== true) {
      return failResult('INVALID_REPAIR_VERIFY_SOURCE');
    }
  }
  return { authorized: true, reason: 'AUTHORIZED' };
}

export function canShareActiveExecution({ request, execution }) {
  if (!request || !execution) return { shareable: false, reason: 'MISSING_REQUEST_OR_EXECUTION' };
  if (execution.repository !== request.repository) return { shareable: false, reason: 'REPOSITORY_MISMATCH' };
  if (execution.target_sha !== request.target_sha) return { shareable: false, reason: 'TARGET_SHA_MISMATCH' };
  if (execution.suite_contract_id !== request.suite_contract_id) return { shareable: false, reason: 'CONTRACT_MISMATCH' };
  if (execution.runtime_profile !== request.runtime_profile) return { shareable: false, reason: 'RUNTIME_PROFILE_MISMATCH' };
  if ((execution.force_generation ?? 0) !== (request.force_generation ?? 0)) {
    return { shareable: false, reason: 'FORCE_GENERATION_MISMATCH' };
  }
  if (!['queued', 'dispatching', 'dispatched', 'running'].includes(execution.state)) {
    return { shareable: false, reason: 'EXECUTION_NOT_ACTIVE' };
  }
  // A release request may only share an explicit release-eligible execution
  // targeting main; schedule-only runs can never be upgraded retroactively.
  if (request.purpose === 'production_release') {
    if (execution.source_event === 'schedule' || execution.release_eligible !== true) {
      return { shareable: false, reason: 'SCHEDULE_ONLY_NOT_RELEASE_SHAREABLE' };
    }
    if (execution.declared_target_ref !== 'main') {
      return { shareable: false, reason: 'EXECUTION_TARGET_NOT_MAIN' };
    }
  }
  return { shareable: true, reason: 'COMPATIBLE_ACTIVE_EXECUTION' };
}

export function authorizeReleaseQualification({ request, execution, artifactReceipt, expectedEpoch, now }) {
  try {
    validateRequest(request);
    validateExecution(execution);
  } catch (error) {
    return failResult('INVALID_IDENTITY', error.message);
  }
  if (request.purpose !== 'production_release') {
    return failResult('NOT_RELEASE_REQUEST');
  }
  if (request.target_ref !== 'main') {
    return failResult('RELEASE_REQUIRES_MAIN_REF');
  }
  if (execution.target_sha !== request.target_sha) {
    return failResult('TARGET_SHA_MISMATCH');
  }
  if (execution.suite_contract_id !== request.suite_contract_id) {
    return failResult('CONTRACT_MISMATCH');
  }
  if (execution.runtime_profile !== request.runtime_profile) {
    return failResult('RUNTIME_PROFILE_MISMATCH');
  }
  if ((execution.force_generation ?? 0) !== (request.force_generation ?? 0)) {
    return failResult('FORCE_GENERATION_MISMATCH');
  }
  if (execution.source_event === 'schedule' || execution.release_eligible !== true) {
    return failResult('SCHEDULE_ONLY_REJECTED');
  }
  if (!RELEASE_ELIGIBLE_EVENTS.includes(execution.source_event)) {
    return failResult('UNTRUSTED_EXECUTION_EVENT');
  }
  if (execution.declared_target_ref !== 'main') {
    return failResult('FOREIGN_TARGET_REJECTED');
  }
  if (expectedEpoch != null && execution.epoch !== expectedEpoch) {
    return failResult('STALE_EPOCH');
  }
  if (execution.state !== 'completed' || execution.outcome !== 'pass') {
    return failResult('EXECUTION_NOT_PASS', execution.outcome ?? execution.state);
  }
  if (execution.checked_out_sha !== request.target_sha) {
    return failResult('CHECKOUT_SHA_MISMATCH');
  }
  if (!artifactReceipt || typeof artifactReceipt !== 'object') {
    return failResult('MISSING_ARTIFACT_RECEIPT');
  }
  if (artifactReceipt.repository !== REPOSITORY) {
    return failResult('ARTIFACT_REPOSITORY_MISMATCH');
  }
  if (artifactReceipt.run_id !== execution.run_id || artifactReceipt.run_attempt !== execution.run_attempt) {
    return failResult('ARTIFACT_RUN_ATTEMPT_MISMATCH');
  }
  if (artifactReceipt.expired === true) {
    return failResult('ARTIFACT_EXPIRED');
  }
  if (!SHA256_DIGEST.test(String(artifactReceipt.digest ?? '')) ||
      artifactReceipt.digest !== execution.artifact_digest) {
    return failResult('FORGED_OR_MISMATCHED_ARTIFACT_DIGEST');
  }
  if (artifactReceipt.all_catalog_ids_executed !== true ||
      artifactReceipt.skipped !== 0 ||
      artifactReceipt.flaky !== 0 ||
      artifactReceipt.unexpected !== 0) {
    return failResult('INCOMPLETE_OR_NON_PASS_CATALOG_REPORT');
  }
  if (artifactReceipt.target_sha !== request.target_sha) {
    return failResult('ARTIFACT_TARGET_SHA_MISMATCH');
  }
  if (artifactReceipt.expires_at != null && now != null &&
      Date.parse(artifactReceipt.expires_at) <= Date.parse(now)) {
    return failResult('ARTIFACT_EXPIRED');
  }
  return {
    authorized: true,
    reason: 'VERIFIED_RELEASE_QUALIFICATION',
    qualification: validateQualification({
      schema_version: SCHEMA_VERSION,
      kind: 'full_regression_qualification',
      purpose: 'production_release',
      request_id: request.request_id,
      execution_id: execution.execution_id,
      target_sha: request.target_sha,
      epoch: execution.epoch,
      run_id: execution.run_id,
      run_attempt: execution.run_attempt,
      artifact_digest: artifactReceipt.digest,
      qualified_at: now ?? new Date().toISOString(),
      decision: 'PASS',
    }),
  };
}

export function makeRequest({
  purpose,
  sourceEventIdentity,
  requestedAt,
  targetRef,
  targetSha,
  repository = REPOSITORY,
  suiteContractId = DEFAULT_SUITE_CONTRACT_ID,
  runtimeProfile = DEFAULT_RUNTIME_PROFILE,
  lane = null,
  deploymentAttestationRef = null,
  priority = PRIORITY_BY_PURPOSE[purpose],
  deadline = null,
  forceGeneration = 0,
  forceReason = null,
}) {
  const request = {
    schema_version: SCHEMA_VERSION,
    request_id: computeRequestId({ purpose, sourceEventIdentity }),
    purpose,
    requested_at: requestedAt,
    repository,
    target_ref: targetRef,
    target_sha: targetSha,
    source_event_identity: sourceEventIdentity,
    ...(lane != null ? { lane } : {}),
    ...(deploymentAttestationRef != null ? { deployment_attestation_ref: deploymentAttestationRef } : {}),
    suite_contract_id: suiteContractId,
    runtime_profile: runtimeProfile,
    priority,
    ...(deadline != null ? { deadline } : {}),
    force_generation: forceGeneration,
    ...(forceReason != null ? { force_reason: forceReason } : {}),
    execution_id: null,
    state: 'requested',
    disposition: 'pending',
    reason: 'REQUESTED',
  };
  return validateRequest(request);
}

export function makeExecution({
  repository = REPOSITORY,
  targetSha,
  declaredTargetRef = 'main',
  suiteContractId = DEFAULT_SUITE_CONTRACT_ID,
  runtimeProfile = DEFAULT_RUNTIME_PROFILE,
  forceGeneration = 0,
  requestIds = [],
  sourceEvent = 'workflow_dispatch',
  releaseEligible = false,
  enqueuedAt,
  priority = 100,
}) {
  const execution = {
    schema_version: SCHEMA_VERSION,
    execution_id: computeExecutionId({
      repository,
      targetSha,
      suiteContractId,
      runtimeProfile,
      forceGeneration,
    }),
    repository,
    target_sha: targetSha,
    declared_target_ref: declaredTargetRef,
    suite_contract_id: suiteContractId,
    runtime_profile: runtimeProfile,
    force_generation: forceGeneration,
    state: 'queued',
    version: 1,
    epoch: 1,
    attempt: 1,
    request_ids: [...new Set(requestIds)],
    source_event: sourceEvent,
    release_eligible: releaseEligible,
    priority,
    enqueued_at: enqueuedAt,
    started_at: null,
    ended_at: null,
    lease_expires_at: null,
    fencing_token: null,
    outbox_action_id: null,
    run_id: null,
    run_attempt: null,
    checked_out_sha: null,
    outcome: null,
    artifact_digest: null,
    retry_count: 0,
    next_retry_at: null,
    blocked_reason: null,
  };
  return validateExecution(execution);
}
