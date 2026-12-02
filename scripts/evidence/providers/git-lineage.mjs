// Git lineage source provider (#4892).
// Owns ancestry, merge-parent and historical writer lineage facts. Issue
// numbers only select data bindings; this provider has no Issue routing.

import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceContext } from '../source-context.mjs';
import { FULL_SHA_PATTERN, buildEvidence } from '../contract.mjs';
import { appendBindingEvidence, providerResult } from './provider-helpers.mjs';

const MAX_ANCESTRY_FACTS = 8;

export function ancestryEvidence(query, reader, context) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const evidence = [];
  for (const entry of context.sourceAncestry.slice(0, MAX_ANCESTRY_FACTS)) {
    const ancestor = String(entry?.ancestor_sha ?? '').toLowerCase();
    // Only a proven ancestor may carry the authenticated_lineage relation; an
    // unproven/non-ancestor entry is not a lineage fact.
    if (!FULL_SHA_PATTERN.test(ancestor) || entry.is_ancestor !== true) continue;
    evidence.push(buildEvidence({
      kind: 'source.observation',
      // The observed object is the ancestor commit; the lineage relation
      // states how it relates to the query target.
      subject: {
        repository: repo,
        sha: ancestor,
        kind: 'commit',
        id: ancestor,
      },
      producer: 'git-lineage/ancestry',
      source: {
        kind: 'git.object',
        locator: { repository: repo, sha: ancestor },
      },
      relation: {
        kind: 'authenticated_lineage',
        target_sha: targetSha,
        authenticated: true,
        proof: 'git merge-base --is-ancestor ' + ancestor + ' ' + targetSha,
      },
      observed_at: observedAt,
      authoritative: true,
      query,
      payload: {
        observation_type: 'git_ancestry',
        status: 'verified',
        ancestor_sha: ancestor,
        verified_by: String(entry.verified_by ?? ''),
      },
    }));
  }
  if (context.targetMergeProof?.status === 'verified') {
    evidence.push(buildEvidence({
      kind: 'source.observation',
      subject: {
        repository: repo,
        sha: targetSha,
        kind: 'commit',
        id: targetSha,
      },
      producer: 'git-lineage/merge',
      source: {
        kind: 'git.object',
        locator: { repository: repo, sha: targetSha },
      },
      relation: { kind: 'exact_target', target_sha: targetSha },
      observed_at: observedAt,
      authoritative: true,
      query,
      payload: {
        observation_type: 'git_merge_identity',
        status: 'verified',
        parents: Array.isArray(context.targetMergeProof.parents)
          ? context.targetMergeProof.parents.slice(0, 8)
          : [],
        is_ordinary_merge: context.targetMergeProof.is_ordinary_merge === true,
      },
    }));
  }
  return evidence;
}

export function createGitLineageProvider() {
  return {
    id: 'git.lineage',
    domain: 'git',
    supports(query) {
      return ['pr', 'staging', 'post-merge'].includes(query.stage);
    },
    async collect(query, reader) {
      const context = await sourceContext(query, reader);
      const bindings = bindingsFor('git.lineage', query);
      const bound = await executeBindings('git.lineage', query, context, bindings);
      const evidence = ancestryEvidence(query, reader, context);
      const errors = [...bound.errors];
      for (const result of bound.results) {
        if (result.status !== 'collected') continue;
        const binding = bindings.find((item) => item.id === result.binding_id);
        appendBindingEvidence(evidence, errors, query, reader, binding, result);
      }

      return {
        ...providerResult({
          evidence,
          errors,
          truncated: context.sourceAncestry.length > MAX_ANCESTRY_FACTS,
          collected: evidence.length,
          reason: evidence.length ? null : 'no Git lineage observations for this target',
        }),
        compatibility: {
          ci_evidence_args: {
            sourceAncestry: context.sourceAncestry,
            ancestryRuns: context.ancestryRuns,
            ancestryReceipts: context.ancestryReceipts,
            targetMergeProof: context.targetMergeProof,
            declaredMergeCommits: context.declaredMergeCommits,
            historicalAncestry: context.historicalAncestry,
            historicalOrchestratorRuns: context.historicalOrchestratorRuns,
            historicalProviderChains: context.historicalProviderChains,
            ...bound.fields,
          },
        },
      };
    },
  };
}
