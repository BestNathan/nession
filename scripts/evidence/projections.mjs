// Normalized Consumer Context & Read-Only Compatibility Projections (#4859).
// Derives legacy pr_* compatibility views strictly from an authenticated
// EvidenceCollection (never independently querying GitHub), and builds the
// bounded model-facing evidence_summary for acceptanceModelView.

import { validChromeCanaryReceipt } from './providers/chrome-canary.mjs';
import { validExtensionReceipt } from './chrome-native-receipt.mjs';

const MAX_SUMMARY_FACTS = 64;
const MAX_JOB_STEPS = 30;

function isGateStep(step) {
  return typeof step?.name === 'string' && step.name.startsWith('Execute Gate ');
}

function isExecutedGateStep(step) {
  return isGateStep(step) && step.conclusion !== 'skipped';
}

function projectJobStep(step) {
  return {
    name: step.name,
    status: step.status,
    conclusion: step.conclusion ?? null,
  };
}

function summarizeJobSteps(steps) {
  if (!Array.isArray(steps) || steps.length === 0) return [];
  if (steps.length <= MAX_JOB_STEPS) {
    return steps.map(projectJobStep);
  }
  // Batched Gate group jobs list every static `Execute Gate *` step (>30),
  // marking non-member gates skipped. Omit skipped `Execute Gate *` noise
  // when truncating and prioritize executed `Execute Gate *` steps within
  // MAX_JOB_STEPS while preserving original step order.
  const keptIndices = new Set();
  for (let i = 0; i < steps.length && keptIndices.size < MAX_JOB_STEPS; i += 1) {
    if (isExecutedGateStep(steps[i])) keptIndices.add(i);
  }
  for (let i = 0; i < steps.length && keptIndices.size < MAX_JOB_STEPS; i += 1) {
    if (!keptIndices.has(i) && !(isGateStep(steps[i]) && steps[i].conclusion === 'skipped')) {
      keptIndices.add(i);
    }
  }
  return [...keptIndices]
    .sort((a, b) => a - b)
    .map((index) => projectJobStep(steps[index]));
}

function withDerivedProvenance(attestation, evidenceIds) {
  if (!attestation || typeof attestation !== 'object') return null;
  return {
    ...attestation,
    derived_from_evidence_ids: [...evidenceIds],
  };
}

// Read-only compatibility projection from a normalized EvidenceCollection to
// the existing PR-stage legacy fields consumed by normalizer/projector/prompt.
export function projectLegacyPrQualityViews(collection, { visualTriad = false } = {}) {
  const empty = {
    pr_required_quality: null,
    pr_web_quality: null,
    pr_tooling_quality: null,
    pr_rust_quality: null,
    pr_ci_triad: null,
    pr_pages_migration: null,
  };
  if (!collection || collection.query?.stage !== 'pr') return empty;

  const evidence = Array.isArray(collection.evidence) ? collection.evidence : [];
  const providers = Array.isArray(collection.providers) ? collection.providers : [];

  const qualityWorkflow = evidence.find((item) =>
    item.kind === 'workflow.execution' &&
    item.producer === 'ci-quality' &&
    item.relation?.kind === 'exact_target'
  );
  const qualityJobIds = evidence
    .filter((item) =>
      item.kind === 'job.execution' &&
      item.producer.startsWith('ci-quality/') &&
      item.relation?.kind === 'exact_target'
    )
    .map((item) => item.evidence_id);

  let pr_required_quality = null;
  let pr_web_quality = null;
  let pr_tooling_quality = null;
  let pr_rust_quality = null;

  if (qualityWorkflow?.payload?.attestations) {
    const ids = [qualityWorkflow.evidence_id, ...qualityJobIds];
    const att = qualityWorkflow.payload.attestations;
    pr_required_quality = withDerivedProvenance(att.pr_required_quality, ids);
    pr_web_quality = withDerivedProvenance(att.pr_web_quality, ids);
    pr_tooling_quality = withDerivedProvenance(att.pr_tooling_quality, ids);
    pr_rust_quality = withDerivedProvenance(att.pr_rust_quality, ids);
  } else {
    const qualityProvider = providers.find((p) => p.provider_id === 'ci.pr-quality');
    if (qualityProvider && qualityProvider.status !== 'not_applicable') {
      const fallback = {
        status: 'pending',
        reason: qualityProvider.reason || 'authenticated exact-HEAD PR Quality unavailable',
        derived_from_evidence_ids: [],
      };
      pr_required_quality = fallback;
      pr_web_quality = fallback;
      pr_tooling_quality = fallback;
      pr_rust_quality = fallback;
    }
  }

  const triadObs = evidence.find((item) =>
    item.kind === 'source.observation' &&
    item.producer === 'ci-pr-triad-summary' &&
    item.relation?.kind === 'exact_target'
  );
  let pr_ci_triad = null;
  if (triadObs?.payload) {
    const selected = visualTriad ? triadObs.payload.visual : triadObs.payload.standard;
    pr_ci_triad = withDerivedProvenance(selected, [triadObs.evidence_id]);
  }

  const pagesWorkflow = evidence.find((item) =>
    item.kind === 'workflow.execution' &&
    item.producer === 'ci-pages-migration' &&
    item.relation?.kind === 'exact_target' &&
    item.payload?.pages_migration_receipt
  );
  const pr_pages_migration = pagesWorkflow
    ? {
        status: 'pass',
        receipt: pagesWorkflow.payload.pages_migration_receipt,
        derived_from_evidence_ids: [pagesWorkflow.evidence_id],
      }
    : null;

  return {
    pr_required_quality,
    pr_web_quality,
    pr_tooling_quality,
    pr_rust_quality,
    pr_ci_triad,
    pr_pages_migration,
  };
}

function summarizePayload(item, targetSha) {
  const p = item.payload ?? {};
  if (item.kind === 'workflow.execution') {
    return {
      workflow_name: p.workflow_name,
      workflow_path: p.workflow_path,
      event: p.event,
      head_sha: p.head_sha,
      run_id: p.run_id,
      run_attempt: p.run_attempt,
      status: p.status,
      conclusion: p.conclusion ?? null,
    };
  }
  if (item.kind === 'job.execution') {
    return {
      workflow_path: p.workflow_path,
      job_name: p.job_name,
      head_sha: p.head_sha,
      run_id: p.run_id,
      run_attempt: p.run_attempt,
      job_id: p.job_id,
      status: p.status,
      conclusion: p.conclusion ?? null,
      steps: summarizeJobSteps(p.steps),
    };
  }
  if (item.kind === 'gate.execution') {
    return {
      gate_id: p.gate_id,
      step_name: p.step_name,
      head_sha: p.head_sha,
      run_id: p.run_id,
      run_attempt: p.run_attempt,
      job_id: p.job_id,
      status: p.status,
      conclusion: p.conclusion ?? null,
      attested: p.attested === true,
    };
  }
  if (item.kind === 'source.observation' && item.producer === 'ci.chrome-canary' &&
      p.observation_type === 'chrome_linux_canary' && item.authoritative === true &&
      item.relation?.kind === 'exact_target' && item.relation.target_sha === targetSha &&
      item.subject?.sha === targetSha && validChromeCanaryReceipt(p.receipt, targetSha)) {
    const { candidate, policy, run, attempt, job_id, step, os, arch, kernel,
      browser_sha256, log_sha256, executed, lifecycle, teardown, sandboxed_renderers } = p.receipt;
    return {
      observation_type: p.observation_type,
      status: p.status,
      receipt: {
        candidate, policy, run, attempt, job_id, step, os, arch, kernel,
        browser_sha256, log_sha256, executed, lifecycle, teardown,
        sandboxed_renderers: sandboxed_renderers.map(({
          browser_pid_depth, renderer_pid_depth, browser_filters, renderer_filters, seccomp, no_new_privs,
        }) => ({
          browser_pid_depth, renderer_pid_depth, browser_filters, renderer_filters, seccomp, no_new_privs,
        })),
      },
    };
  }
  if (item.kind === 'source.observation' && item.producer === 'ci.chrome-native-extension' &&
      p.observation_type === 'chrome_linux_extension' && item.authoritative === true &&
      item.relation?.kind === 'exact_target' && item.relation.target_sha === targetSha &&
      item.subject?.sha === targetSha && validExtensionReceipt(p.receipt,targetSha)) {
    // The extension receipt validator requires a closed, bounded field set,
    // including both observed process trees, all outcomes and run identities.
    return {observation_type:p.observation_type,status:p.status,receipt:p.receipt};
  }
  if (item.kind === 'source.observation' && p.observation_type === 'pr_ci_triad_attestation') {
    return {
      observation_type: p.observation_type,
      standard_status: p.standard?.status ?? 'pending',
      visual_status: p.visual?.status ?? 'pending',
    };
  }
  if (item.kind === 'source.observation' && p.observation_type === 'protected_quality_preflight') {
    return {
      ...p,
      executed_gate_ids: p.executed_gate_ids?.slice(0, 64) ?? [],
      executed_gate_count: p.executed_gate_ids?.length ?? 0,
    };
  }
  if (item.producer === 'artifact-provenance/production-release' &&
      p.observation_type === 'release_publication') {
    return { ...p, assets: p.assets?.slice(0, 3) ?? [] };
  }
  if (item.kind === 'source.observation' && item.producer === 'ci-actions' &&
      item.authoritative === true && item.relation?.kind === 'exact_target' &&
      item.relation.target_sha === targetSha && item.subject?.sha === targetSha &&
      p.receipt && typeof p.receipt === 'object' && p.receipt.target_sha === targetSha) {
    const pick = (src, keys) => {
      const out = {};
      for (const k of keys) {
        if (src[k] !== undefined) out[k] = src[k];
      }
      return out;
    };
    if (p.observation_type === 'full_v2_shadow_parity' && p.receipt.kind === 'full_v2_shadow_parity_receipt') {
      return {
        observation_type: p.observation_type,
        status: p.status,
        receipt: pick(p.receipt, [
          'kind', 'target_sha', 'parity', 'deltas', 'legacy_main', 'v2_main',
          'staging_lanes', 'agent_store_ledger', 'observed_at',
        ]),
      };
    }
    if (p.observation_type === 'full_v2_controller_canary' && p.receipt.kind === 'full_v2_canary_receipt') {
      return {
        observation_type: p.observation_type,
        status: p.status,
        receipt: pick(p.receipt, [
          'kind', 'target_sha', 'consumer_run_id', 'consumer_run_attempt',
          'request_run_id', 'request_run_attempt', 'request_id', 'execution_id',
          'action', 'dispatched_count', 'verdict', 'all_catalog_ids_passed',
          'fencing_id', 'outbox_action_id', 'correlated_run_id', 'correlated_run_attempt',
          'id_count', 'tests', 'assertions', 'artifact_digest',
          'agent_store_before_sha', 'agent_store_after_sha',
          'acceptance_results_before_sha', 'acceptance_results_after_sha',
          'acceptance_receipt_path',
        ]),
      };
    }
    if (p.observation_type === 'full_v2_historical_replay' && p.receipt.kind === 'full_v2_replay_receipt') {
      return {
        observation_type: p.observation_type,
        status: p.status,
        receipt: pick(p.receipt, [
          'kind', 'target_sha', 'consumer_run_id', 'consumer_run_attempt',
          'request_run_id', 'request_run_attempt', 'source_run_id', 'source_run_attempt',
          'source_sha', 'fix_sha', 'fingerprint', 'covered_test_id', 'observation_count',
          'ledger_before', 'ledger_after', 'ledger_summary', 'reconcile_decision',
          'ancestry_verified', 'target_full_run_id', 'target_full_run_attempt',
          'target_full_artifact_digest', 'fix_verification',
          'duplicate_issue_dispatches', 'duplicate_provider_dispatches',
          'synthetic_provider_pass', 'issue_closure_authorized',
          'agent_store_before_sha', 'agent_store_after_sha',
          'acceptance_results_before_sha', 'acceptance_results_after_sha',
          'acceptance_receipt_path', 'verified_at',
        ]),
      };
    }
  }
  // Generic bounded summary for case/e2e/deployment/source/store facts.
  const out = {};
  for (const key of ['receipt_kind', 'case_id', 'mode', 'environment', 'revision',
    'rollout_status', 'image_digest', 'store', 'observation_type', 'status',
    'conclusion', 'head_sha', 'source_sha', 'path', 'sha256']) {
    if (p[key] !== undefined) out[key] = p[key];
  }
  return out;
}

// Bounded, secret-free model-facing view of normalized EvidenceCollection.
// Always exposes ordinary exact-head Quality and available Web/Rust/Tooling/Triad
// observations on PRs independent of Issue prose or SC wording.
export function buildEvidenceModelSummary(collection) {
  if (!collection || typeof collection !== 'object') return null;
  const allEvidence = Array.isArray(collection.evidence) ? collection.evidence : [];
  const truncated = allEvidence.length > MAX_SUMMARY_FACTS;
  const facts = allEvidence.slice(0, MAX_SUMMARY_FACTS).map((item) => ({
    evidence_id: item.evidence_id,
    kind: item.kind,
    producer: item.producer,
    subject: item.subject,
    source: item.source,
    relation: item.relation,
    authoritative: item.authoritative,
    establishes_sc_verdict: false,
    facts: summarizePayload(item, collection.query?.target_sha),
  }));

  return {
    schema_version: collection.schema_version,
    collection_sha256: collection.collection_sha256 ?? null,
    query: collection.query,
    providers: (collection.providers ?? []).map((p) => ({
      provider_id: p.provider_id,
      status: p.status,
      reason: p.reason ?? null,
      coverage: p.coverage,
      evidence_count: p.evidence_count,
    })),
    facts,
    facts_truncated: truncated,
    diagnostics: {
      provider_calls: collection.diagnostics?.provider_calls ?? 0,
      deduplicated_count: collection.diagnostics?.deduplicated_count ?? 0,
      contradiction_count: collection.diagnostics?.contradiction_count ?? 0,
      contradictions: collection.diagnostics?.contradictions ?? [],
    },
    notice: 'Normalized read-only facts collected by trusted main. Evidence is a fact, never an SC verdict; skipped is not executed; missing is not failure; unknown is not not_applicable.',
  };
}
