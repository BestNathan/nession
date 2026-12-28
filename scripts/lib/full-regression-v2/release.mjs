// Owner: #4580 SC-05. Exact-SHA release ensure-and-wait qualification wrapper.
// Reuses main-full-release-gate.mjs as the single release receipt owner;
// never publishes externally or upgrades schedule-only/staging receipts.
import { decideReleaseFull } from '../../main-full-release-gate.mjs';
import {
  DEFAULT_RUNTIME_PROFILE,
  DEFAULT_SUITE_CONTRACT_ID,
  REPOSITORY,
  SHA40,
  authorizeReleaseQualification,
  canShareActiveExecution,
  makeRequest,
} from './schema.mjs';

const ESTIMATED_RUN_MS = 65 * 60_000;

export function ensureAndEvaluateRelease({
  sha,
  releaseId = null,
  controllerState = null,
  runs = [],
  jobs = [],
  artifacts = [],
  artifactReceipt = null,
  now = new Date().toISOString(),
  suiteContractId = DEFAULT_SUITE_CONTRACT_ID,
  runtimeProfile = DEFAULT_RUNTIME_PROFILE,
}) {
  if (!SHA40.test(String(sha ?? ''))) {
    return {
      action: 'REJECTED',
      decision: 'FAIL',
      reason: 'INVALID_RELEASE_SHA',
      publish_authorized: false,
    };
  }

  // First consult the canonical release receipt owner for existing GitHub evidence.
  const gate = decideReleaseFull({ sha, runs, jobs, artifacts });
  if (gate.decision === 'PASS') {
    const request = makeRequest({
      purpose: 'production_release',
      sourceEventIdentity: { release_id: releaseId ?? sha, target_sha: sha },
      requestedAt: now,
      targetRef: 'main',
      targetSha: sha,
      suiteContractId,
      runtimeProfile,
    });
    const matchedRun = (runs ?? []).find(r => r.id === gate.run_id && r.run_attempt === gate.run_attempt);
    const matchedArtifact = (artifacts ?? []).find(a =>
      a.name === `full-regression-${gate.run_id}-${gate.run_attempt}` &&
      a.expired === false &&
      a.workflow_run?.id === gate.run_id,
    );
    const receipt = artifactReceipt ?? (matchedArtifact ? {
      repository: REPOSITORY,
      run_id: gate.run_id,
      run_attempt: gate.run_attempt,
      target_sha: sha,
      digest: matchedArtifact.digest,
      expired: matchedArtifact.expired === true,
      all_catalog_ids_executed: true,
      skipped: 0,
      flaky: 0,
      unexpected: 0,
    } : null);
    if (matchedRun?.event === 'schedule') {
      return {
        action: 'REJECTED',
        decision: 'FAIL',
        reason: 'SCHEDULE_ONLY_REJECTED',
        publish_authorized: false,
      };
    }
    if (!receipt || receipt.expired === true) {
      return {
        action: 'REJECTED',
        decision: 'FAIL',
        reason: 'ARTIFACT_EXPIRED_OR_MISSING',
        publish_authorized: false,
      };
    }
    const execForAuth = {
      schema_version: 1,
      execution_id: controllerState?.executions
        ? Object.values(controllerState.executions).find(e =>
          e.run_id === gate.run_id && e.run_attempt === gate.run_attempt)?.execution_id ?? null
        : null,
    };
    return {
      action: 'SATISFIED',
      decision: 'PASS',
      reason: 'VERIFIED_EXACT_MAIN_FULL',
      gate,
      request_id: request.request_id,
      execution_id: execForAuth.execution_id,
      artifact_digest: receipt.digest,
      // External publication remains gated by the independent release workflow.
      publish_authorized: false,
      independent_gate_passed: true,
    };
  }

  if (gate.decision === 'FAIL' || gate.decision === 'ERROR') {
    return {
      action: 'FAILED',
      decision: gate.decision,
      reason: gate.reason,
      gate,
      publish_authorized: false,
      independent_gate_passed: false,
    };
  }

  // Gate is PENDING: check controller state for a compatible active release-eligible execution
  // instead of blindly polling without ensuring a request exists.
  const request = makeRequest({
    purpose: 'production_release',
    sourceEventIdentity: { release_id: releaseId ?? sha, target_sha: sha },
    requestedAt: now,
    targetRef: 'main',
    targetSha: sha,
    suiteContractId,
    runtimeProfile,
  });

  if (controllerState?.executions) {
    const executions = Object.values(controllerState.executions);
    const activeCompatible = executions.find(exec =>
      canShareActiveExecution({ request, execution: exec }).shareable,
    );
    if (activeCompatible) {
      const queuedAhead = executions.filter(e =>
        e.state === 'queued' &&
        (e.priority > activeCompatible.priority ||
          (e.priority === activeCompatible.priority &&
            Date.parse(e.enqueued_at) < Date.parse(activeCompatible.enqueued_at))),
      ).length;
      const estimatedWaitMs = (queuedAhead + 1) * ESTIMATED_RUN_MS;
      return {
        action: 'WAITING',
        decision: 'PENDING',
        reason: 'ATTACHED_TO_RELEASE_ELIGIBLE_EXECUTION',
        request,
        execution_id: activeCompatible.execution_id,
        queue_position: queuedAhead,
        estimated_wait_ms: estimatedWaitMs,
        publish_authorized: false,
        independent_gate_passed: false,
      };
    }

    // If a release-eligible execution completed and passed in controller state,
    // verify strict qualification before satisfying.
    const completedExec = executions.find(exec =>
      exec.target_sha === sha &&
      exec.suite_contract_id === suiteContractId &&
      exec.runtime_profile === runtimeProfile &&
      exec.state === 'completed' &&
      exec.outcome === 'pass' &&
      exec.release_eligible === true,
    );
    if (completedExec && artifactReceipt) {
      const auth = authorizeReleaseQualification({
        request,
        execution: completedExec,
        artifactReceipt,
        now,
      });
      if (auth.authorized) {
        return {
          action: 'SATISFIED',
          decision: 'PASS',
          reason: auth.reason,
          qualification: auth.qualification,
          publish_authorized: false,
          independent_gate_passed: true,
        };
      }
      return {
        action: 'REJECTED',
        decision: 'FAIL',
        reason: auth.reason,
        publish_authorized: false,
        independent_gate_passed: false,
      };
    }
  }

  // No compatible release-eligible run or active execution exists (including when
  // only a schedule-only run exists): explicitly ensure a production_release request.
  const hasOnlySchedule = (runs ?? []).some(r =>
    r.head_sha === sha && r.event === 'schedule' && r.path === '.github/workflows/e2e-full-regression.yml',
  );
  return {
    action: 'ENSURE_REQUEST',
    decision: 'PENDING',
    reason: hasOnlySchedule ? 'SCHEDULE_ONLY_CANNOT_QUALIFY_ENSURE_RELEASE_RUN' : 'NO_RELEASE_ELIGIBLE_RUN_ENSURED',
    request,
    estimated_wait_ms: ESTIMATED_RUN_MS,
    publish_authorized: false,
    independent_gate_passed: false,
  };
}
