// Owner: #4580 SC-06. Unified failure observation authentication, classification,
// cross-lane dedup, flaky escalation, expired-lease recovery and fix-verification loop.
// Reuses e2e-failure-admission.mjs as the single fingerprint/admission owner.
import { decideAdmission, fingerprint } from '../../e2e-failure-admission.mjs';
import { REPOSITORY, SHA256_DIGEST, SHA40, makeRequest } from './schema.mjs';

export const DEFAULT_FLAKY_POLICY = Object.freeze({
  comparableWindowRuns: 3,
  minOccurrencesInWindow: 2,
  rollingWindowDays: 7,
  minOccurrencesInDays: 3,
  releaseAllPassOverride: false,
});

const ALLOWED_INGEST_PURPOSES = Object.freeze([
  'main_periodic',
  'staging_periodic',
  'production_release',
  'manual',
  'repair_verify',
]);

export function classifyNonPassOutcome({
  outcome = null,
  failed = 0,
  flaky = 0,
  skipped = 0,
  infraError = false,
  buildError = false,
  attestationError = false,
  cancelled = false,
  notExecuted = false,
  incomplete = false,
}) {
  if (attestationError) return { classification: 'attestation_error', actionable: true, route: 'ci_owner' };
  if (cancelled || outcome === 'cancelled') return { classification: 'cancelled', actionable: false, route: 'none' };
  if (notExecuted || outcome === 'not_executed') return { classification: 'not_executed', actionable: false, route: 'ci_owner' };
  if (buildError) return { classification: 'environment_build_error', actionable: true, route: 'ci_owner' };
  if (infraError || outcome === 'infra_error') return { classification: 'infra_error', actionable: true, route: 'ci_owner' };
  if (incomplete || outcome === 'incomplete') return { classification: 'incomplete', actionable: true, route: 'ci_owner' };
  if (failed > 0) return { classification: 'assertion_failed', actionable: true, route: 'product_or_test_bug' };
  if (failed === 0 && flaky > 0) return { classification: 'flaky_only', actionable: false, route: 'flaky_tracker' };
  if (skipped > 0) return { classification: 'incomplete', actionable: true, route: 'ci_owner' };
  return { classification: 'incomplete', actionable: false, route: 'ci_owner' };
}

export function authenticateFailureObservation({
  source,
  execution,
  reportSummary,
  manualAuthorization = null,
}) {
  if (!source || source.repository !== REPOSITORY) {
    return { accepted: false, reason: 'UNTRUSTED_REPOSITORY' };
  }
  if (!ALLOWED_INGEST_PURPOSES.includes(source.purpose)) {
    return { accepted: false, reason: 'PURPOSE_NOT_ELIGIBLE' };
  }
  if (source.purpose === 'manual') {
    if (!manualAuthorization ||
        manualAuthorization.opt_in !== true ||
        manualAuthorization.trusted_context_validated !== true) {
      return { accepted: false, reason: 'MANUAL_SCOPE_NOT_AUTHORIZED' };
    }
  }
  if (!execution || !SHA40.test(String(execution.target_sha ?? ''))) {
    return { accepted: false, reason: 'MISSING_TARGET_SHA' };
  }
  if (!Number.isSafeInteger(source.run_id) || source.run_id < 1 ||
      !Number.isSafeInteger(source.run_attempt) || source.run_attempt < 1) {
    return { accepted: false, reason: 'INVALID_RUN_ATTEMPT' };
  }
  if (source.artifact_digest != null && !SHA256_DIGEST.test(String(source.artifact_digest))) {
    return { accepted: false, reason: 'INVALID_ARTIFACT_DIGEST' };
  }
  const summary = reportSummary ?? {};
  const classified = classifyNonPassOutcome({
    outcome: execution.outcome,
    failed: summary.failed ?? 0,
    flaky: summary.flaky ?? 0,
    skipped: summary.skipped ?? 0,
    infraError: summary.infra_error === true,
    buildError: summary.build_error === true,
    attestationError: summary.attestation_error === true,
    cancelled: summary.cancelled === true,
    notExecuted: summary.not_executed === true,
    incomplete: summary.incomplete === true,
  });

  const observation = {
    schema_version: 1,
    kind: 'full_regression_v2_failure_observation',
    authenticated: true,
    purpose: source.purpose,
    lane: source.lane ?? (source.purpose === 'staging_periodic' ? 'staging' : 'main'),
    target_sha: execution.target_sha,
    run_id: source.run_id,
    run_attempt: source.run_attempt,
    artifact_digest: source.artifact_digest ?? null,
    classification: classified.classification,
    actionable: classified.actionable,
    route: classified.route,
    release_all_pass_override: false,
    observed_at: source.completed_at ?? new Date().toISOString(),
    failures: summary.failures ?? [],
    cohort: summary.cohort_id ? { cohort_id: summary.cohort_id, root_cause_proven: false } : null,
  };
  return { accepted: true, reason: 'AUTHENTICATED_OBSERVATION', observation };
}

export function evaluateFlakyEscalation({ occurrences, now, policy = DEFAULT_FLAKY_POLICY }) {
  const list = Array.isArray(occurrences) ? occurrences : [];
  const nowMs = Date.parse(now);
  const comparableRecent = list
    .slice()
    .sort((a, b) => Date.parse(b.observed_at) - Date.parse(a.observed_at))
    .slice(0, policy.comparableWindowRuns)
    .filter(item => item.flaky === true).length;

  const rollingStartMs = nowMs - policy.rollingWindowDays * 86400_000;
  const inDays = list.filter(item =>
    item.flaky === true &&
    Date.parse(item.observed_at) >= rollingStartMs &&
    Date.parse(item.observed_at) <= nowMs,
  ).length;

  const escalate = comparableRecent >= policy.minOccurrencesInWindow || inDays >= policy.minOccurrencesInDays;
  return {
    visible: list.some(item => item.flaky === true),
    escalate,
    reason: comparableRecent >= policy.minOccurrencesInWindow
      ? 'THRESHOLD_COMPARABLE_RUNS'
      : inDays >= policy.minOccurrencesInDays
        ? 'THRESHOLD_ROLLING_DAYS'
        : 'BELOW_ESCALATION_THRESHOLD',
    comparable_occurrences: comparableRecent,
    rolling_day_occurrences: inDays,
    // Flaky escalation threshold never weakens strict release all-Pass.
    release_all_pass_override: false,
  };
}

export function reconcileFailureLedgerEntry({ existingState, incomingObservation, linkedIssue = null, now }) {
  const fp = fingerprint(incomingObservation);
  const decision = decideAdmission(existingState, fp, now, linkedIssue);
  if (decision.action === 'RECONCILE_EXPIRED_CLAIM') {
    return {
      ...decision,
      recovery_state: existingState?.dispatch_intent?.status === 'reconcile'
        ? 'ADMISSION_RECONCILE_REQUIRED'
        : 'ANALYSIS_CLAIMED_EXPIRED',
      duplicate_agent_allowed: false,
      ai_enabled_implicit: false,
      issue_closure_authorized: false,
    };
  }
  return {
    ...decision,
    fingerprint: fp.fingerprint ?? null,
    duplicate_agent_allowed: false,
    ai_enabled_implicit: false,
    issue_closure_authorized: false,
  };
}

export function planFixVerification({ fingerprintState, fixMerge, requestedAt }) {
  if (!fingerprintState || !/^e2e1:[0-9a-f]{64}$/.test(String(fingerprintState.fingerprint ?? ''))) {
    throw new Error('full-regression-v2: valid fingerprintState required for fix verification');
  }
  if (!fixMerge || !SHA40.test(String(fixMerge.merge_sha ?? '')) ||
      !Number.isSafeInteger(fixMerge.bug_issue) || fixMerge.bug_issue < 1) {
    throw new Error('full-regression-v2: exact fix merge SHA and linked bug_issue required');
  }
  const request = makeRequest({
    purpose: 'repair_verify',
    sourceEventIdentity: {
      fingerprint: fingerprintState.fingerprint,
      bug_issue: fixMerge.bug_issue,
      fix_merge_sha: fixMerge.merge_sha,
    },
    requestedAt,
    targetRef: 'main',
    targetSha: fixMerge.merge_sha,
  });
  return {
    request,
    fingerprint: fingerprintState.fingerprint,
    bug_issue: fixMerge.bug_issue,
    fix_merge_sha: fixMerge.merge_sha,
    covered_ids: [...new Set(fingerprintState.covered_ids ?? [])],
    issue_closure_authorized: false,
  };
}

export function evaluateFixVerification({ verificationPlan, fullReceipt, ancestryVerified, currentEpoch = 1 }) {
  if (!verificationPlan || !fullReceipt) {
    return { action: 'PENDING', resolved: false, issue_closure_authorized: false, reason: 'MISSING_EVIDENCE' };
  }
  if (ancestryVerified !== true) {
    return { action: 'PENDING', resolved: false, issue_closure_authorized: false, reason: 'FIX_ANCESTRY_NOT_VERIFIED' };
  }
  if (fullReceipt.target_sha !== verificationPlan.fix_merge_sha) {
    return { action: 'PENDING', resolved: false, issue_closure_authorized: false, reason: 'TARGET_SHA_MISMATCH' };
  }
  const covered = verificationPlan.covered_ids ?? [];
  const resultsById = new Map((fullReceipt.results ?? []).map(r => [r.id, r]));
  const allCoveredPass = covered.length > 0 && covered.every(id => {
    const r = resultsById.get(id);
    return r && r.result === 'Pass' && r.failed === 0 && r.skipped === 0 && r.flaky === 0;
  });
  const originalFingerprintReturned = (fullReceipt.observed_fingerprints ?? [])
    .includes(verificationPlan.fingerprint);
  const independentFailures = (fullReceipt.observed_fingerprints ?? [])
    .filter(fp => fp !== verificationPlan.fingerprint);

  if (originalFingerprintReturned) {
    return {
      action: 'CLAIM_RECURRENCE',
      resolved: false,
      new_epoch: currentEpoch + 1,
      linked_bug_issue: verificationPlan.bug_issue,
      issue_closure_authorized: false,
      reason: 'ORIGINAL_FINGERPRINT_STILL_PRESENT',
    };
  }
  if (!allCoveredPass) {
    return {
      action: 'PENDING',
      resolved: false,
      issue_closure_authorized: false,
      reason: 'COVERED_IDS_NOT_FRESH_PASS',
    };
  }
  return {
    action: 'RESOLVE_FINGERPRINT',
    resolved: true,
    fixed_sha: verificationPlan.fix_merge_sha,
    linked_bug_issue: verificationPlan.bug_issue,
    independent_failures_kept_open: independentFailures,
    // Resolution of a fingerprint never authorizes ordinary Issue closure.
    issue_closure_authorized: false,
    reason: 'VERIFIED_FIX_PASS',
  };
}
