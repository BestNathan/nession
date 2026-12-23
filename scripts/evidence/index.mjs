// Single Canonical Unified Evidence Infrastructure Entrypoint (#4859/#4892).
// Trusted-main-owned source providers + bounded collector + read-only
// compatibility projection. There is no legacy envelope collection path:
// every fact is produced by a source/type-oriented provider, and historical
// Issue scope is a data binding in bindings.mjs.

import { createTrustedReadContext } from './reader.mjs';
import { createEvidenceRegistry, collectEvidence, DEFAULT_COLLECTION_LIMITS } from './registry.mjs';
import { createPrQualityProvider } from './providers/pr-quality.mjs';
import { createPrCiTriadProvider } from './providers/pr-ci-triad.mjs';
import { createCiActionsProvider } from './providers/ci-actions.mjs';
import { createChromeCanaryProvider } from './providers/chrome-canary.mjs';
import { createChromeNativeExtensionProvider } from './providers/chrome-native-extension.mjs';
import { createGitLineageProvider } from './providers/git-lineage.mjs';
import { createCaseE2eProvider } from './providers/case-e2e.mjs';
import { createDeploymentLaneProvider } from './providers/deployment-lane.mjs';
import { createStoreRecordsProvider } from './providers/store-records.mjs';
import { createKnowledgePublicationProvider } from './providers/knowledge-publication.mjs';
import { createArtifactProvenanceProvider } from './providers/artifact-provenance.mjs';
import { createSourceManifestProvider } from './providers/legacy-bridges.mjs';
import { projectLegacyPrQualityViews, buildEvidenceModelSummary } from './projections.mjs';
import { SOURCE_BINDINGS } from './bindings.mjs';
import { normalizeCiEvidence } from '../acceptance-ci-evidence.mjs';

export * from './contract.mjs';
export * from './reader.mjs';
export * from './registry.mjs';
export * from './projections.mjs';
export * from './bindings.mjs';
export { readPinnedCiActionBindings } from './providers/ci-actions.mjs';
export {
  COLLECTOR_MIGRATION_LEDGER,
  LEGACY_COLLECTOR_INVENTORY,
  BASELINE_INVENTORY_ROWS,
  EXPANDED_HISTORICAL_ISSUE_ROWS,
  BINDING_ROWS,
  ledgerDiagnostics,
} from './migration-ledger.mjs';
export {
  createPrQualityProvider,
  createPrCiTriadProvider,
  createCiActionsProvider,
  createGitLineageProvider,
  createCaseE2eProvider,
  createDeploymentLaneProvider,
  createStoreRecordsProvider,
  createKnowledgePublicationProvider,
  createArtifactProvenanceProvider,
  createSourceManifestProvider,
};

export function createDefaultEvidenceRegistry() {
  const registry = createEvidenceRegistry();
  registry
    .register(createPrQualityProvider())
    .register(createPrCiTriadProvider())
    .register(createCiActionsProvider())
    .register(createChromeCanaryProvider())
    .register(createChromeNativeExtensionProvider())
    .register(createGitLineageProvider())
    .register(createCaseE2eProvider())
    .register(createDeploymentLaneProvider())
    .register(createStoreRecordsProvider())
    .register(createKnowledgePublicationProvider())
    .register(createArtifactProvenanceProvider())
    .register(createSourceManifestProvider());
  return registry;
}

// The one compatibility envelope consumed by the existing normalizer/prompt.
// It is derived from the SAME provider run that produced EvidenceCollection;
// it is not an independent collection path and cannot invent authority.
//
// Historical bindings name their legacy envelope key (snake_case), while
// normalizeCiEvidence takes several differently named input arguments. Map
// every binding field explicitly so a receipt can never be silently dropped,
// and preserve the closed set of legacy-only fields the old collectors wrote
// as top-level keys (PR-stage / #4342 receipts).
const COMPAT_ARG_OVERRIDES = Object.freeze({
  verified_metrics_replay_denials: 'replayDenials',
  verified_development_checkpoint_readbacks: 'developmentReadback',
  authenticated_agent_store_disposable_fixture: 'authenticatedAgentStoreFixture',
  authenticated_run_store_external_checkpoint: 'verifiedRunStoreExternalCheckpoint',
  verified_qwen_4174_source_recovery: 'authenticatedQwen4174Recovery',
  verified_qwen_4192_reviewer_premodel_recovery: 'authenticatedQwen4192PremodelRecovery',
  verified_qwen_4012_composite_reviewer: 'authenticatedCompositeReviewer4012',
  authenticated_native_convergence_admission: 'authenticatedConvergenceWriter4059',
  verified_staging_acr_readback: 'stagingAcrReadback',
  verified_public_pages_agent_observations: 'publicPagesObservations',
  verified_public_pages_e2e_observations: 'publicPagesE2EObservations',
  verified_public_pages_workflow_publications: 'publicWorkflowPublications',
  verified_public_pages_lineage_observations: 'publicPagesLineageObservations',
  verified_public_pages_migration_publications: 'publicPagesMigrationPublications',
  authenticated_post_e2e_wake_receipts: 'postE2eWakeReceipts',
  authenticated_acceptance_route_observations: 'acceptanceRoutingProof',
  related_bug_completion_evidence: 'relatedBugCompletion',
  historical_browser_design_regressions: 'historicalBrowserDesignProof',
  verified_knowledge_writer_policy_2358: 'verifiedKnowledgeWriter2358',
  verified_external_runtime_receipts_5095: 'verifiedExternalRuntimeReceipts5095',
  verified_external_runtime_receipts_5096: 'verifiedExternalRuntimeReceipts5096',
  verified_knowledge_sandbox_pages_3145: 'verifiedSandbox3145',
  verified_toolchain_4160_readback: 'verifiedToolchain4160',
  verified_toolchain_4241_readback: 'verifiedToolchain4241',
  verified_independent_replacement_4253: 'verifiedReplacement4253',
  verified_quality_probe_4672: 'verifiedQualityProbe4672',
});

// Three bindings name the normalizeCiEvidence input argument directly; the
// legacy envelope still exposes the normalized snake_case key.
export const COMPAT_OUTPUT_ALIASES = Object.freeze({
  historicalReporterE2eRerun: 'historical_reporter_e2e_rerun',
  historicalRecovery: 'historical_metrics_recovery',
  historicalRegressions: 'historical_workflow_regressions',
});

// Typed receipts already in their final shape pass through to the legacy
// evidence envelope without being reinterpreted by the normalizer.
const COMPAT_PASSTHROUGH_FIELDS = Object.freeze(new Set([
  'verified_pr_quality_cost_study',
  'verified_secret_routing_quality',
  'verified_qwen_3001_original_review',
  'verified_4117_pr_regression',
  'verified_pr_pages_protocol_reference',
  'verified_pr_pages_migration_v1',
  'verified_original_staging_integration_pr',
  'verified_4342_audit_metrics',
  'verified_4342_poststore_delivery',
  'verified_4342_historical_metrics',
  'verified_cloudflare_staging_plan_job',
  'verified_cloudflare_production_plan_job',
  'verified_cloudflare_bootstrap_inventory_job',
  'verified_protected_quality_preflight',
  'verified_closure_readback',
  'verified_scheduler_delivery_5378',
  'verified_non_deployed_closure_canary',
  'verified_lifecycle_controls_and_history',
  'verified_deployment_lifecycle_recovery',
  'verified_deployment_demand_controls',
  'verified_deployed_case_demand_reuse',
  'verified_deployed_case_rejections',
  'verified_deployment_receipt_replay',
  'verified_original_pr_head_recovery',
  'verified_historical_workflow_jobs',
  'verified_quality_policy_readback',
  'verified_protected_merge_admission',
  'verified_protected_merge_controls',
  'verified_quality_association_reproduction',
  'verified_agent_v2_lifecycle_readback',
  'verified_issue_session_case_readback',
  'verified_external_runtime_receipts_5554',
  'verified_external_runtime_receipts_5546',
]));

function camelCaseField(field) {
  return field.replace(/_([a-z0-9])/g, (_, ch) => ch.toUpperCase());
}

export function buildLegacyCiEvidence(query, args) {
  const {
    pulls = [],
    pullRunsBySha = new Map(),
    ...rest
  } = args ?? {};
  const input = { ...rest };
  const passthrough = {};
  // The typed receipt's compatibility contract exists independently of any
  // currently registered historical locator.
  const fields = new Set([...COMPAT_PASSTHROUGH_FIELDS, ...SOURCE_BINDINGS.map(binding => binding.field)]);
  for (const field of fields) {
    if (!Object.prototype.hasOwnProperty.call(input, field)) continue;
    const value = input[field];
    delete input[field];
    const override = COMPAT_ARG_OVERRIDES[field];
    if (override) {
      input[override] = value;
    } else if (COMPAT_PASSTHROUGH_FIELDS.has(field)) {
      passthrough[field] = value;
    } else {
      // Fields that already are normalize input names are camelCase and pass
      // through unchanged; snake fields map to their camel argument.
      if (field.includes('_')) input[camelCaseField(field)] = value;
      else input[field] = value;
    }
  }
  const normalized = normalizeCiEvidence({
    ...input,
    targetSha: query.target_sha,
    pulls,
    pullRunsBySha,
  });
  return { ...normalized, ...passthrough };
}

export async function collectCanonicalEvidence(query, options = {}) {
  const registry = options.registry ?? createDefaultEvidenceRegistry();
  const reader = options.reader ?? createTrustedReadContext({
    requestJson: options.requestJson,
    requestText: options.requestText,
    sourceManifest: options.sourceManifest ?? null,
    acceptanceSources: options.acceptanceSources ?? null,
    issueBody: options.issueBody ?? null,
    issue: options.issue ?? null,
    workspace: options.workspace ?? null,
    metricsRoot: options.metricsRoot ?? null,
    timeoutMs: options.timeoutMs,
    now: options.now,
  });
  const collection = await collectEvidence(registry, query, reader, {
    limits: options.limits ?? DEFAULT_COLLECTION_LIMITS,
  });
  const legacyPrViews = projectLegacyPrQualityViews(collection, {
    visualTriad: Boolean(options.visualTriad),
  });
  const modelSummary = buildEvidenceModelSummary(collection);
  const legacyCiEvidence = buildLegacyCiEvidence(query,
    collection.compatibility?.ci_evidence_args ?? {});
  return {
    collection,
    legacyPrViews,
    legacyCiEvidence,
    modelSummary,
  };
}

// Secret-free structured single-line diagnostic summary for workflow job logs.
export function formatCollectionDiagnostics(collection) {
  if (!collection || typeof collection !== 'object') return 'evidence_collection=none';
  const statuses = (collection.providers ?? [])
    .map((p) => p.provider_id + ':' + p.status + '(' + p.evidence_count + ')')
    .join(',');
  const d = collection.diagnostics ?? {};
  const r = d.reader ?? {};
  const conflicts = collection.compatibility?.conflicts?.length ?? 0;
  return [
    'evidence_v' + String(collection.schema_version ?? 1),
    'stage=' + String(collection.query?.stage ?? 'unknown'),
    'sha=' + String(collection.query?.target_sha ?? '').slice(0, 12),
    'facts=' + String(collection.evidence?.length ?? 0),
    'deduped=' + String(d.deduplicated_count ?? 0),
    'contradictions=' + String(d.contradiction_count ?? 0),
    'compat_conflicts=' + String(conflicts),
    'api_calls=' + String(r.api_calls ?? 0),
    'cache_hits=' + String(r.cache_hits ?? 0),
    'elapsed_ms=' + String(d.total_elapsed_ms ?? 0),
    'digest=' + String(collection.collection_sha256 ?? '').slice(0, 16),
    'providers=[' + statuses + ']',
  ].join(' ');
}
