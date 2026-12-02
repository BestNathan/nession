// Single trusted-main Evidence Provider Registry and Bounded Collector (#4859).
// Enforces stable provider IDs, duplicate registration rejection, bounded
// concurrency, per-provider timeouts, overall query budget, fail-closed item
// validation, provider failure isolation, deduplication, and deterministic order.

import {
  EVIDENCE_SCHEMA_VERSION,
  MAX_EVIDENCE_ITEMS,
  MAX_EVIDENCE_PAYLOAD_BYTES,
  MAX_REASON_LENGTH,
  PROVIDER_ID_PATTERN,
  PROVIDER_STATUSES,
  computeCollectionDigest,
  detectContradictions,
  validateEvidence,
  validateEvidenceCollection,
  validateEvidenceQuery,
} from './contract.mjs';

export const DEFAULT_COLLECTION_LIMITS = Object.freeze({
  max_concurrency: 4,
  provider_timeout_ms: 25000,
  overall_budget_ms: 90000,
  max_runs_per_sha: 20,
  max_jobs_per_attempt: 100,
  max_evidence_items: MAX_EVIDENCE_ITEMS,
  max_evidence_payload_bytes: MAX_EVIDENCE_PAYLOAD_BYTES,
});

function truncateReason(value) {
  if (value === null || value === undefined) return null;
  const text = String(value).replace(/\s+/g, ' ').trim();
  return text ? text.slice(0, MAX_REASON_LENGTH) : null;
}

function withTimeout(promise, ms, label) {
  let timer = null;
  const timeoutPromise = new Promise((_, reject) => {
    timer = setTimeout(() => {
      const err = new Error(label + ' timed out after ' + ms + 'ms');
      err.code = 'PROVIDER_TIMEOUT';
      err.retryable = true;
      reject(err);
    }, ms);
    if (typeof timer.unref === 'function') timer.unref();
  });
  return Promise.race([promise, timeoutPromise]).finally(() => {
    if (timer) clearTimeout(timer);
  });
}

function sameValue(a, b) {
  if (a === b) return true;
  try {
    return JSON.stringify(a) === JSON.stringify(b);
  } catch {
    return false;
  }
}

// Merge provider compatibility slices deterministically. A conflicting scalar
// is never silently overwritten: it is recorded and the first observation wins.
function mergeCompatibility(entries) {
  const args = {};
  const conflicts = [];
  function mergeArgs(target, source) {
    for (const key of Object.keys(source)) {
      const value = source[key];
      if (!(key in target)) {
        target[key] = value;
        continue;
      }
      const existing = target[key];
      if (existing instanceof Map && value instanceof Map) {
        for (const [mapKey, mapValue] of value) {
          if (!existing.has(mapKey)) existing.set(mapKey, mapValue);
        }
        continue;
      }
      if (Array.isArray(existing) && Array.isArray(value)) {
        target[key] = existing.concat(value);
        continue;
      }
      if (existing && value && typeof existing === 'object' &&
          typeof value === 'object' && !Array.isArray(existing) && !Array.isArray(value)) {
        mergeArgs(existing, value);
        continue;
      }
      if (!sameValue(existing, value)) {
        conflicts.push(key);
      }
    }
  }
  for (const provider of entries) {
    const compat = provider.compatibility ?? {};
    if (compat.ci_evidence_args && typeof compat.ci_evidence_args === 'object') {
      mergeArgs(args, compat.ci_evidence_args);
    }
  }
  return { args, conflicts: [...new Set(conflicts)].slice(0, 20) };
}

export function createEvidenceRegistry() {
  const providers = new Map();

  function register(provider) {
    if (!provider || typeof provider !== 'object') {
      throw new Error('evidence provider must be an object');
    }
    if (!PROVIDER_ID_PATTERN.test(String(provider.id ?? ''))) {
      throw new Error('invalid evidence provider id: ' + String(provider.id));
    }
    if (providers.has(provider.id)) {
      throw new Error('duplicate evidence provider registration: ' + provider.id);
    }
    if (typeof provider.supports !== 'function') {
      throw new Error('evidence provider ' + provider.id + ' must implement supports(query)');
    }
    if (typeof provider.collect !== 'function') {
      throw new Error('evidence provider ' + provider.id + ' must implement collect(query, reader)');
    }
    providers.set(provider.id, Object.freeze({
      id: provider.id,
      domain: String(provider.domain ?? 'general'),
      supports: provider.supports,
      collect: provider.collect,
    }));
    return registry;
  }

  function list() {
    return [...providers.values()].sort((a, b) => a.id.localeCompare(b.id));
  }

  const registry = Object.freeze({
    register,
    list,
    has: (id) => providers.has(id),
    get: (id) => providers.get(id) ?? null,
    size: () => providers.size,
  });

  return registry;
}

export async function collectEvidence(registry, query, reader, options = {}) {
  const queryCheck = validateEvidenceQuery(query);
  if (!queryCheck.ok) {
    throw new Error('invalid EvidenceQuery: ' + queryCheck.errors.join('; '));
  }
  const limits = {
    ...DEFAULT_COLLECTION_LIMITS,
    ...(options.limits ?? {}),
  };
  const startedAt = Date.now();
  const allProviders = registry.list();
  const providerResults = new Map();
  const applicable = [];

  for (const provider of allProviders) {
    let supported = false;
    try {
      supported = Boolean(provider.supports(query));
    } catch (error) {
      providerResults.set(provider.id, {
        observation: {
          provider_id: provider.id,
          status: 'error',
          reason: truncateReason('supports() failed: ' + (error instanceof Error ? error.message : String(error))),
          coverage: { complete: false, truncated: false, items_collected: 0 },
          elapsed_ms: 0,
          retryable: false,
          evidence_count: 0,
        },
        items: [],
      });
      continue;
    }
    if (!supported) {
      providerResults.set(provider.id, {
        observation: {
          provider_id: provider.id,
          status: 'not_applicable',
          reason: 'provider not applicable for query stage/context',
          coverage: { complete: true, truncated: false, items_collected: 0 },
          elapsed_ms: 0,
          retryable: false,
          evidence_count: 0,
        },
        items: [],
      });
    } else {
      applicable.push(provider);
    }
  }

  async function runOne(provider) {
    const pStart = Date.now();
    const remainingBudget = limits.overall_budget_ms - (pStart - startedAt);
    if (remainingBudget <= 0) {
      providerResults.set(provider.id, {
        observation: {
          provider_id: provider.id,
          status: 'unavailable',
          reason: 'overall evidence collection budget exhausted before execution',
          coverage: { complete: false, truncated: true, items_collected: 0 },
          elapsed_ms: 0,
          retryable: true,
          evidence_count: 0,
        },
        items: [],
      });
      return;
    }
    const timeoutMs = Math.max(1, Math.min(limits.provider_timeout_ms, remainingBudget));
    try {
      const raw = await withTimeout(
        Promise.resolve().then(() => provider.collect(query, reader, { limits })),
        timeoutMs,
        'provider ' + provider.id
      );
      const elapsed = Math.max(0, Date.now() - pStart);
      if (!raw || typeof raw !== 'object') {
        providerResults.set(provider.id, {
          observation: {
            provider_id: provider.id,
            status: 'error',
            reason: 'provider returned non-object result (fail-closed)',
            coverage: { complete: false, truncated: false, items_collected: 0 },
            elapsed_ms: elapsed,
            retryable: false,
            evidence_count: 0,
          },
          items: [],
        });
        return;
      }
      const rawStatus = PROVIDER_STATUSES.includes(raw.status) ? raw.status : 'error';
      const rawItems = Array.isArray(raw.evidence) ? raw.evidence : [];
      const validItems = [];
      const rejectionReasons = [];
      for (const candidate of rawItems) {
        const check = validateEvidence(candidate, query);
        if (check.ok) {
          validItems.push(candidate);
        } else {
          rejectionReasons.push(check.errors.join('; '));
        }
      }
      const rejectedCount = rejectionReasons.length;
      let status = rawStatus;
      let reason = truncateReason(raw.reason ?? null);
      if (rejectedCount > 0) {
        status = validItems.length > 0 ? 'partial' : 'error';
        const suffix = rejectedCount + ' invalid evidence item(s) rejected fail-closed: ' + rejectionReasons[0];
        reason = truncateReason(reason ? reason + '; ' + suffix : suffix);
      }
      const coverage = {
        complete: Boolean(raw.coverage?.complete ?? (status === 'collected' || status === 'not_applicable')) && rejectedCount === 0,
        truncated: Boolean(raw.coverage?.truncated ?? false) || rejectedCount > 0,
        items_collected: validItems.length,
        ...(raw.coverage?.items_omitted !== undefined ? { items_omitted: raw.coverage.items_omitted } : {}),
        ...(raw.coverage?.pagination_limit_hit ? { pagination_limit_hit: true } : {}),
        ...(raw.coverage?.retention_truncated ? { retention_truncated: true } : {}),
        ...(rejectedCount > 0 ? { items_rejected: rejectedCount } : {}),
      };
      providerResults.set(provider.id, {
        observation: {
          provider_id: provider.id,
          status,
          reason,
          coverage,
          elapsed_ms: elapsed,
          retryable: Boolean(raw.retryable ?? (status === 'unavailable' || status === 'error')),
          evidence_count: validItems.length,
        },
        items: validItems,
        compatibility: raw.compatibility && typeof raw.compatibility === 'object'
          ? raw.compatibility
          : {},
      });
    } catch (error) {
      const elapsed = Math.max(0, Date.now() - pStart);
      const isTimeout = error?.code === 'PROVIDER_TIMEOUT';
      providerResults.set(provider.id, {
        observation: {
          provider_id: provider.id,
          status: isTimeout ? 'unavailable' : 'error',
          reason: truncateReason(error instanceof Error ? error.message : String(error)),
          coverage: { complete: false, truncated: true, items_collected: 0 },
          elapsed_ms: elapsed,
          retryable: Boolean(error?.retryable ?? isTimeout),
          evidence_count: 0,
        },
        items: [],
      });
    }
  }

  // Bounded parallelism pool over applicable providers.
  const concurrency = Math.max(1, Math.min(limits.max_concurrency, applicable.length || 1));
  let cursor = 0;
  async function worker() {
    while (cursor < applicable.length) {
      const idx = cursor;
      cursor += 1;
      await runOne(applicable[idx]);
    }
  }
  await Promise.all(Array.from({ length: concurrency }, () => worker()));

  // Deduplicate identical evidence by deterministic evidence_id while preserving
  // distinct observations and deterministic ordering.
  const deduped = new Map();
  let deduplicatedCount = 0;
  let truncatedByCollectionLimit = false;
  const orderedObservations = [];

  for (const provider of allProviders) {
    const entry = providerResults.get(provider.id);
    if (!entry) continue;
    orderedObservations.push(entry.observation);
    for (const item of entry.items) {
      if (deduped.has(item.evidence_id)) {
        deduplicatedCount += 1;
        continue;
      }
      if (deduped.size >= limits.max_evidence_items) {
        truncatedByCollectionLimit = true;
        continue;
      }
      deduped.set(item.evidence_id, item);
    }
  }

  const evidence = [...deduped.values()].sort((a, b) =>
    a.kind.localeCompare(b.kind) ||
    a.producer.localeCompare(b.producer) ||
    a.evidence_id.localeCompare(b.evidence_id)
  );
  const contradictions = detectContradictions(evidence);
  const readerStats = typeof reader?.getStats === 'function' ? reader.getStats() : null;
  const mergedCompatibility = mergeCompatibility(orderedObservations.map((observation) =>
    providerResults.get(observation.provider_id)).filter(Boolean));

  const collection = {
    schema_version: EVIDENCE_SCHEMA_VERSION,
    query: {
      repository: query.repository,
      target_sha: query.target_sha.toLowerCase(),
      stage: query.stage,
      ...(query.issue_number !== undefined ? { issue_number: query.issue_number } : {}),
      ...(query.pr_number !== undefined ? { pr_number: query.pr_number } : {}),
      ...(query.environment !== undefined ? { environment: query.environment } : {}),
    },
    evidence,
    providers: orderedObservations,
    compatibility: {
      ci_evidence_args: mergedCompatibility.args,
      conflicts: mergedCompatibility.conflicts,
    },
    diagnostics: {
      provider_calls: applicable.length,
      deduplicated_count: deduplicatedCount,
      contradiction_count: contradictions.length,
      contradictions,
      truncated_by_collection_limit: truncatedByCollectionLimit,
      total_elapsed_ms: Math.max(0, Date.now() - startedAt),
      ...(readerStats ? { reader: readerStats } : {}),
      limits: {
        max_concurrency: limits.max_concurrency,
        provider_timeout_ms: limits.provider_timeout_ms,
        overall_budget_ms: limits.overall_budget_ms,
        max_runs_per_sha: limits.max_runs_per_sha,
        max_jobs_per_attempt: limits.max_jobs_per_attempt,
        max_evidence_items: limits.max_evidence_items,
      },
    },
  };
  collection.collection_sha256 = computeCollectionDigest(collection);

  const check = validateEvidenceCollection(collection);
  if (!check.ok) {
    throw new Error('assembled EvidenceCollection failed contract validation: ' + check.errors.join('; '));
  }
  return collection;
}
