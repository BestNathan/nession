// GitHub Actions source provider (#4892).
// Owns ordinary exact-SHA workflow-run facts, associated-PR run snapshots,
// E2E/acceptance receipts derived from those runs, and CI command-line/quality
// historical bindings. It never branches on an Issue number.

import { readIssueReleaseMerge, readProductionRelease } from '../production-release.mjs';
import { buildEvidence } from '../contract.mjs';
import { automaticPreflightWorkflow, automaticWorkflowReceipt } from '../quality-preflight.mjs';
import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceContext } from '../source-context.mjs';
import { computeReuseComparison } from '../../acceptance-ci-evidence.mjs';
import { collectFullFailureIntakeFacts } from '../full-failure-intake.mjs';
import {
  appendBindingEvidence,
  providerResult,
  workflowEvidence,
} from './provider-helpers.mjs';

const MAX_DIRECT_RUN_FACTS = 20;

// Bind a preflight through the protected merge commit and both of its parents.
export async function mergedQualityPreflight(query, reader, pull, readArtifact) {
  const { repository, target_sha } = query;
  if (query.stage !== 'post-merge' || pull.merge_commit_sha !== target_sha ||
      pull.state !== 'closed' || !pull.merged_at || pull.base?.ref !== 'main' ||
      pull.base?.repo?.full_name !== repository || pull.head?.repo?.full_name !== repository) return null;
  const api = resource => reader.getJson('/repos/' + repository + '/' + resource);
  const [merge, lineage] = await Promise.all([
    api('git/commits/' + target_sha),
    api('compare/' + target_sha + '...main?per_page=1'),
  ]);
  if (merge.sha !== target_sha || lineage.merge_base_commit?.sha !== target_sha ||
      merge.parents.length !== 2 || merge.parents[1].sha !== pull.head.sha) return null;
  const base = merge.parents[0].sha;
  const preflight = await automaticWorkflowReceipt({repo:repository,head:pull.head.sha,base},
    {...pull,base:{...pull.base,sha:base}},api,readArtifact);
  if (!preflight) return null;
  return preflightEvidence(query, reader, preflight, {
    kind:'associated_pr_head',target_sha,authenticated:true,
    proof:'PR #'+pull.number+' is bound to the protected merge and both commit parents',
  });
}

function preflightEvidence(query, reader, preflight, relation) {
  const {repository}=query;
  return buildEvidence({
    kind: 'source.observation',
    subject: {repository,sha:preflight.source,kind:'commit',id:preflight.source},
    producer: 'ci-actions/protected-quality-preflight',
    source: {kind:'github.api',locator:{repository,endpoint:'/repos/'+repository+
      '/actions/runs/'+preflight.run+'/attempts/'+preflight.attempt}},
    relation,
    observed_at: (reader.now?.() ?? new Date()).toISOString(),
    authoritative: true,
    query,
    payload: {
      observation_type: 'protected_quality_preflight',
      status: 'success',
      workflow_path: preflight.workflow,
      run_id: preflight.run,
      run_attempt: preflight.attempt,
      policy_control_sha: preflight.control,
      qualification_digest: preflight.qualificationDigest,
      artifact_id: preflight.artifact,
      artifact_digest: preflight.artifactDigest,
      aggregate_job_id: preflight.aggregateJob,
      verdict_job_id: preflight.verdictJob,
      executed_gate_ids: preflight.executedIds,
    },
  });
}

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

      if (query.stage === 'post-merge' && context.pulls.some(pull =>
        pull.merge_commit_sha === query.target_sha && /^chore\(release\): bump version to /.test(pull.title))) {
        try {
          const repository = query.repository;
          const sha = query.target_sha;
          const get = context.get;
          const merge = await readIssueReleaseMerge({repository, sha, get});
          const receipt = merge
            ? await readProductionRelease({repository, sha, tag:merge.tag, get}) : null;
          if (receipt) evidence.push(buildEvidence({
            kind: 'source.observation',
            subject: {repository, sha, kind:'commit', id:sha},
            producer: 'ci-actions/production-release',
            source: {kind:'github.api', locator:{repository,
              endpoint:'/repos/' + repository + '/actions/runs/' + receipt.run_id +
                '/attempts/' + receipt.run_attempt}},
            relation: {kind:'exact_target', target_sha:sha},
            observed_at: (reader.now?.() ?? new Date()).toISOString(),
            authoritative: true,
            query,
            payload: {observation_type:'release_publication', status:'verified',
              version:receipt.tag, run_id:receipt.run_id, run_attempt:receipt.run_attempt,
              release_pr:merge.pr_number, release_pr_head:merge.source_sha,
              assets:receipt.assets, plugin_distribution:receipt.plugin_distribution},
          }));
        } catch (error) {
          errors.push('Production release publication: ' + error.message);
        }
      }

      for (const pull of context.pulls) {
        if (!context.pullRunsBySha.get(pull.head.sha)?.some(run=>
          run.event==='pull_request_target' && run.path===automaticPreflightWorkflow)) continue;
        try {
          const preflight = await mergedQualityPreflight(query, reader, pull);
          if (preflight) evidence.push(preflight);
        } catch (error) {
          errors.push('Protected Quality preflight: ' + error.message);
        }
      }
      for (const result of bound.results) {
        if (result.status !== 'collected') continue;
        const binding = bindings.find((item) => item.id === result.binding_id);
        if (binding.codec === 'protected-quality-preflight') {
          evidence.push(preflightEvidence(query, reader, result.value, {
            kind:'authenticated_replay',target_sha:query.target_sha,authenticated:true,
            proof:'Pinned rehearsal through '+binding.id+' on protected descendant '+result.value.control,
          }));
        } else {
          appendBindingEvidence(evidence, errors, query, reader, binding, result);
        }
      }
      for (const run of context.directRuns.slice(0, MAX_DIRECT_RUN_FACTS)) {
        const fact = workflowEvidence(query, reader, run, 'ci-actions');
        if (fact) evidence.push(fact);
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
