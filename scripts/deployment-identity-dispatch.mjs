#!/usr/bin/env node
// Owner: #5029 SC-04. Pure first-party dispatch provenance validation shared
// by Deploy / Identity routing and read-only snapshot provenance checks.
export const REPOSITORY = 'BestNathan/nession';
export const IDENTITY_NAME = 'Deploy / Identity (staging)';
export const IDENTITY_PATH = '.github/workflows/deploy-identity.yml';
export const DISPATCH_KIND = 'nession_first_party_dispatch_source';
export const DISPATCH_NAME = 'E2E / Staging Lanes';
export const DISPATCH_PATH = '.github/workflows/e2e-staging-lanes.yml';
export const DISPATCH_JOB = 'admit';
export const DISPATCH_STEPS = Object.freeze([
  'Refresh stale lane attestations',
  'Revalidate Staging after trusted identity verifier changes',
]);
export const DISPATCH_EVENTS = Object.freeze(['push', 'schedule', 'workflow_dispatch']);
export const BOT_ID = 41898282;
export const BOT_LOGIN = 'github-actions[bot]';
const SHA = /^[a-f0-9]{40}$/;

// Preserve the established diagnostic prefix: callers and Gates key on it.
function reject(reason) { throw Error('deployment-identity-trigger: ' + reason); }
function positive(n) { return Number.isSafeInteger(n) && n > 0; }

export function matchesWorkflowDefinition(value, path) {
  const text = String(value ?? '');
  return text === path || text === path + '@refs/heads/main' ||
    text === REPOSITORY + '/' + path || text === REPOSITORY + '/' + path + '@refs/heads/main';
}

export function validateFirstPartyDispatchSource(value, expected = {}) {
  const bad = (reason) => reject('first-party dispatch provenance ' + reason);
  if (!value || typeof value !== 'object' || Array.isArray(value)) bad('is missing');
  if (value.schema_version !== 1 || value.kind !== DISPATCH_KIND) bad('kind is invalid');
  if (value.repository !== REPOSITORY) bad('repository mismatch');
  if (!positive(value.caller_run_id) || !positive(value.caller_run_attempt) ||
      !positive(value.caller_workflow_id) || !SHA.test(String(value.caller_head_sha ?? ''))) {
    bad('caller run identity is invalid');
  }
  if (value.caller_run_attempt !== 1) bad('caller run is not the first attempt');
  if (!positive(value.source_run_id) || !positive(value.source_run_attempt) ||
      !positive(value.source_workflow_id) || !DISPATCH_EVENTS.includes(value.source_event) ||
      value.source_head_branch !== 'main' || !SHA.test(String(value.source_head_sha ?? ''))) {
    bad('source run identity is invalid');
  }
  if (value.source_workflow_name !== DISPATCH_NAME || value.source_workflow_path !== DISPATCH_PATH ||
      value.source_job !== DISPATCH_JOB) {
    bad('source workflow is not the canonical staging lane workflow');
  }
  if (!Array.isArray(value.source_dispatch_steps) || value.source_dispatch_steps.length === 0 ||
      value.source_dispatch_steps.some((step) => !DISPATCH_STEPS.includes(step)) ||
      new Set(value.source_dispatch_steps).size !== value.source_dispatch_steps.length) {
    bad('source dispatch steps are invalid');
  }
  for (const [key, field] of [
    ['callerRunId', 'caller_run_id'], ['callerRunAttempt', 'caller_run_attempt'],
    ['callerHeadSha', 'caller_head_sha'], ['sourceRunId', 'source_run_id'],
    ['sourceRunAttempt', 'source_run_attempt'],
  ]) {
    if (expected[key] !== undefined && value[field] !== expected[key]) {
      bad(field + ' disagrees');
    }
  }
  return Object.freeze({
    ...value,
    source_dispatch_steps: Object.freeze([...value.source_dispatch_steps]),
  });
}
