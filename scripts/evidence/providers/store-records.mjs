// Store / provider-history source provider (#4892).
// Owns Agent telemetry, Run Store, replay and historical provider-chain
// receipts. Issue numbers never route collection here; bindings are data.

import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceContext } from '../source-context.mjs';
import { workflowRunsForSha, collectVerifiedAgentTelemetryRecords,
  collectStorePolicyObservability, collectDeferredAcceptanceReplays }
  from '../../acceptance-ci-evidence.mjs';
import { FULL_SHA_PATTERN, buildEvidence } from '../contract.mjs';
import {
  collectRepositoryAnalyticsPublication,
  repositoryAnalyticsPublicationEvidence,
} from '../../repository-analytics-acceptance-evidence.mjs';
import { appendBindingEvidence, providerResult } from './provider-helpers.mjs';

const MAX_TELEMETRY_FACTS = 10;

function telemetryEvidence(query, reader, records) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const evidence = [];
  for (const rec of records.slice(0, MAX_TELEMETRY_FACTS)) {
    const sha = String(rec?.head_sha ?? '').toLowerCase();
    const status = String(rec?.status ?? '').trim();
    if (!FULL_SHA_PATTERN.test(sha) || !status) continue;
    evidence.push(buildEvidence({
      kind: 'agent_store.observation',
      subject: {
        repository: repo,
        sha,
        kind: 'store_record',
        id: String(rec.run_id ?? rec.storage_path ?? 'telemetry'),
      },
      producer: 'metrics-agent-telemetry',
      source: {
        kind: 'git.agent_store',
        locator: { repository: repo, branch: 'metrics' },
      },
      relation: sha === targetSha
        ? { kind: 'exact_target', target_sha: targetSha }
        : {
            kind: 'authenticated_lineage',
            target_sha: targetSha,
            authenticated: true,
            proof: 'verified Agent telemetry Store record at ' + sha,
          },
      observed_at: observedAt,
      authoritative: true,
      query,
      payload: {
        store: 'metrics',
        observation_type: 'agent_workflow_telemetry',
        status,
      },
    }));
  }
  return evidence;
}

export function createStoreRecordsProvider() {
  return {
    id: 'store.records',
    domain: 'store',
    supports(query) {
      return ['pr', 'staging', 'post-merge'].includes(query.stage);
    },
    async collect(query, reader) {
      const context = await sourceContext(query, reader);
      const bindings = bindingsFor('store.records', query);
      const bound = await executeBindings('store.records', query, context, bindings);
      const evidence = [];
      const errors = [...bound.errors];

      const verifiedAgentTelemetryRecords = context.metricsRoot
        ? collectVerifiedAgentTelemetryRecords({
            metricsRoot: context.metricsRoot,
            repo: query.repository,
            sha: context.sha,
            runs: context.directRuns,
          })
        : [];
      evidence.push(...telemetryEvidence(query, reader, verifiedAgentTelemetryRecords));

      let storePolicyObservability = [];
      let deferredAcceptanceReplays = [];
      if (query.stage === 'post-merge') {
        storePolicyObservability = await collectStorePolicyObservability(
          query.repository, context.sha, context.directRuns,
          context.get, context.getText);
        deferredAcceptanceReplays = await collectDeferredAcceptanceReplays(
          query.repository, context.sha,
          (repo, sha) => workflowRunsForSha(repo, sha, context.get),
          context.get, context.getText);
      }

      for (const result of bound.results) {
        if (result.status !== 'collected') continue;
        const binding = bindings.find((item) => item.id === result.binding_id);
        appendBindingEvidence(evidence, errors, query, reader, binding, result);
      }

      // Generic Repository Analytics publication evidence: an exact-target
      // trusted-main Metrics Run/Attempt, its Run Store receipt, and the
      // exact Git record bytes. No Issue number selects this collection.
      let authenticatedRepositoryAnalyticsPublication = null;
      if (typeof context.getText === 'function') {
        try {
          const analytics = await collectRepositoryAnalyticsPublication({
            repository: query.repository,
            targetSha: context.sha,
            runs: context.directRuns,
            get: context.get,
            getText: context.getText,
            now: reader.now,
          });
          errors.push(...analytics.errors);
          if (analytics.receipt) {
            authenticatedRepositoryAnalyticsPublication = analytics.receipt;
            evidence.push(repositoryAnalyticsPublicationEvidence(
              query, reader, analytics.receipt));
          }
        } catch (error) {
          errors.push('repository analytics publication: ' +
            String(error?.message ?? error));
        }
      }

      return {
        ...providerResult({
          evidence,
          errors,
          truncated: verifiedAgentTelemetryRecords.length > MAX_TELEMETRY_FACTS,
          collected: evidence.length,
          reason: evidence.length ? null : 'no authenticated Store observations for this target',
        }),
        compatibility: {
          ci_evidence_args: {
            verifiedAgentTelemetryRecords,
            storePolicyObservability,
            deferredAcceptanceReplays,
            authenticatedRepositoryAnalyticsPublication,
            ...bound.fields,
          },
        },
      };
    },
  };
}
