// Single Canonical Unified Evidence Infrastructure Entrypoint (#4859).
// Trusted-main-owned registry + bounded collector + read-only projections.

import { createTrustedReadContext } from './reader.mjs';
import { createEvidenceRegistry, collectEvidence, DEFAULT_COLLECTION_LIMITS } from './registry.mjs';
import { createPrQualityProvider } from './providers/pr-quality.mjs';
import { createPrCiTriadProvider } from './providers/pr-ci-triad.mjs';
import {
  LEGACY_COLLECTOR_INVENTORY,
  createLegacyCiEvidenceBridgeProvider,
  createSourceManifestProvider,
} from './providers/legacy-bridges.mjs';
import { projectLegacyPrQualityViews, buildEvidenceModelSummary } from './projections.mjs';

export * from './contract.mjs';
export * from './reader.mjs';
export * from './registry.mjs';
export * from './projections.mjs';
export {
  LEGACY_COLLECTOR_INVENTORY,
  createPrQualityProvider,
  createPrCiTriadProvider,
  createLegacyCiEvidenceBridgeProvider,
  createSourceManifestProvider,
};

export function createDefaultEvidenceRegistry() {
  const registry = createEvidenceRegistry();
  registry
    .register(createPrQualityProvider())
    .register(createPrCiTriadProvider())
    .register(createLegacyCiEvidenceBridgeProvider())
    .register(createSourceManifestProvider());
  return registry;
}

export async function collectCanonicalEvidence(query, options = {}) {
  const registry = options.registry ?? createDefaultEvidenceRegistry();
  const reader = options.reader ?? createTrustedReadContext({
    requestJson: options.requestJson,
    requestText: options.requestText,
    ciEvidence: options.ciEvidence ?? null,
    sourceManifest: options.sourceManifest ?? null,
    acceptanceSources: options.acceptanceSources ?? null,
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
  return {
    collection,
    legacyPrViews,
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
  return [
    'evidence_v' + String(collection.schema_version ?? 1),
    'stage=' + String(collection.query?.stage ?? 'unknown'),
    'sha=' + String(collection.query?.target_sha ?? '').slice(0, 12),
    'facts=' + String(collection.evidence?.length ?? 0),
    'deduped=' + String(d.deduplicated_count ?? 0),
    'contradictions=' + String(d.contradiction_count ?? 0),
    'api_calls=' + String(r.api_calls ?? 0),
    'cache_hits=' + String(r.cache_hits ?? 0),
    'elapsed_ms=' + String(d.total_elapsed_ms ?? 0),
    'digest=' + String(collection.collection_sha256 ?? '').slice(0, 16),
    'providers=[' + statuses + ']',
  ].join(' ');
}
