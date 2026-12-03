// GitHub Actions source provider (#4892).
// Owns ordinary exact-SHA workflow-run facts, associated-PR run snapshots,
// E2E/acceptance receipts derived from those runs, and CI command-line/quality
// historical bindings. It never branches on an Issue number.

import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceContext } from '../source-context.mjs';
import { computeReuseComparison } from '../../acceptance-ci-evidence.mjs';
import { collectFullFailureIntakeFacts } from '../../acceptance-full-failure-intake-proof.mjs';
import {
  appendBindingEvidence,
  providerResult,
  workflowEvidence,
} from './provider-helpers.mjs';

const MAX_DIRECT_RUN_FACTS = 20;

export function createCiActionsProvider() {
  return {
    id: 'ci.actions',
    domain: 'ci',
    supports(query) {
      return ['pr', 'staging', 'post-merge'].includes(query.stage);
    },
    async collect(query, reader, { limits } = {}) {
      const context = await sourceContext(query, reader);
      const bindings = bindingsFor('ci.actions', query);
      const bound = await executeBindings('ci.actions', query, context, bindings);
      const intake = await collectFullFailureIntakeFacts(query, reader, context.directRuns);
      const evidence = [...intake.evidence];
      const errors = [...bound.errors, ...intake.errors];

      for (const run of context.directRuns.slice(0, MAX_DIRECT_RUN_FACTS)) {
        const fact = workflowEvidence(query, reader, run, 'ci-actions');
        if (fact) evidence.push(fact);
      }
      for (const result of bound.results) {
        if (result.status !== 'collected') continue;
        const binding = bindings.find((item) => item.id === result.binding_id);
        appendBindingEvidence(evidence, errors, query, reader, binding, result);
      }

      const reuseComparison = computeReuseComparison({
        targetSha: context.sha,
        acceptanceBatchReceipts: context.acceptanceBatchReceipts,
        extraBatchReceipts: [...context.batchReceiptsBySha.values()].flat()
          .concat(context.ancestryReceipts.flatMap((entry) => entry.acceptance_batch_receipts)),
        extraSelectedRunReceipts: [...context.selectedRunReceiptsBySha.values()].flat()
          .concat(context.ancestryReceipts.flatMap((entry) => entry.e2e_selected_run_receipts)),
        fullGateProvisionReceipts: context.fullGateProvisionReceipts,
        selectedRunReceipts: context.selectedRunReceipts,
        targetPushE2eRuns: context.targetPushE2eRuns,
      });

      return {
        ...providerResult({
          evidence,
          errors,
          collected: evidence.length,
          truncated: context.directRuns.length > MAX_DIRECT_RUN_FACTS,
          reason: evidence.length ? null : 'no exact-SHA workflow run facts observed',
        }),
        compatibility: {
          ci_evidence_args: {
            directRuns: context.directRuns,
            pulls: context.pulls,
            pullRunsBySha: context.pullRunsBySha,
            exactHeadE2eSteps: context.exactHeadE2eSteps,
            selectedRunReceiptsBySha: context.selectedRunReceiptsBySha,
            notRequiredRunReceiptsBySha: context.notRequiredRunReceiptsBySha,
            exactHeadStepsBySha: context.exactHeadStepsBySha,
            batchReceiptsBySha: context.batchReceiptsBySha,
            selectedRunReceipts: context.selectedRunReceipts,
            notRequiredRunReceipts: context.notRequiredRunReceipts,
            fullGateProvisionReceipts: context.fullGateProvisionReceipts,
            acceptanceBatchReceipts: context.acceptanceBatchReceipts,
            targetPushE2eRuns: context.targetPushE2eRuns,
            implementationPulls: context.implementationPulls,
            providerWakeEvidence: context.providerWakeEvidence,
            reuseComparison,
            ...bound.fields,
          },
        },
      };
    },
  };
}
