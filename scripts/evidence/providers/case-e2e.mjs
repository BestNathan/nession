// Case / E2E source provider (#4892).
// Owns authenticated Case readbacks, historical Case replay, linked-Issue E2E
// lineage, Full regression receipts and their data bindings. No Issue routing
// exists here; `bindingsFor` supplies the historical scope.

import { bindingsFor } from '../bindings.mjs';
import { executeBindings } from '../codecs.mjs';
import { sourceContext } from '../source-context.mjs';
import { FULL_SHA_PATTERN, buildEvidence } from '../contract.mjs';
import {
  shouldCollectFullRegression,
  collectFullNotRequiredReceipts,
} from '../../acceptance-ci-evidence.mjs';
import { collectAuthenticatedCaseReadbacks }
  from '../../acceptance-case-readback-evidence.mjs';
import { historicalCaseEvidence }
  from '../../acceptance-historical-case-replay.mjs';
import { collectFullRegression }
  from '../../verification-full-regression-evidence.mjs';
import { shouldCollectMainPeriodicFull, collectMainPeriodicFull }
  from '../../acceptance-main-periodic-full-evidence.mjs';
import { shouldCollectLiveFullFailure, collectLiveFullFailure }
  from '../../acceptance-main-full-failure-bug-evidence.mjs';
import { appendBindingEvidence, providerResult, summarizeReceipt } from './provider-helpers.mjs';

const MAX_RECEIPT_FACTS = 12;

// Receipts are authenticated by the collector, but their source SHA still has
// to come from the receipt itself. Never attribute a receipt to the query
// target when its own subject SHA is absent.
function receiptSha(receipt) {
  const candidate = String(receipt?.head_sha ?? receipt?.target_sha ??
    receipt?.source_sha ?? receipt?.sha ?? '').toLowerCase();
  return FULL_SHA_PATTERN.test(candidate) ? candidate : null;
}

function receiptOutcome(receipt, mode) {
  // A Not Required receipt's authenticated outcome is its recorded plan
  // decision; it never observed a test run, so it has no status/conclusion.
  const planned = mode === 'not_required' || mode === 'full_not_required'
    ? receipt?.plan_mode
    : null;
  const value = receipt?.status ?? receipt?.conclusion ?? receipt?.result ??
    receipt?.full_regression ?? planned;
  return value == null || String(value).trim() === '' ? null : String(value);
}

function receiptIdentity(receipt) {
  const parts = [];
  if (Number.isSafeInteger(receipt.run_id)) parts.push('run=' + receipt.run_id);
  if (Number.isSafeInteger(receipt.run_attempt)) {
    parts.push('attempt=' + receipt.run_attempt);
  }
  if (receipt.case_id) parts.push('case=' + String(receipt.case_id));
  return parts.length ? '; ' + parts.join('; ') : '';
}

export function caseReceiptEvidence(query, reader, receipts, errors) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const evidence = [];
  for (const receipt of receipts.slice(0, MAX_RECEIPT_FACTS)) {
    const sha = receiptSha(receipt);
    const status = receiptOutcome(receipt);
    if (!sha || !status) {
      errors.push('case receipt without authenticated head_sha/outcome skipped');
      continue;
    }
    evidence.push(buildEvidence({
      kind: 'case.result',
      subject: {
        repository: repo,
        sha,
        kind: 'case',
        id: String(receipt.case_id ?? receipt.run_id ?? 'case-receipt'),
      },
      producer: 'acceptance-case-readback',
      source: {
        kind: 'github.case_receipt',
        locator: {
          repository: repo,
          receipt_kind: String(receipt.kind ?? 'case_readback_v1'),
          head_sha: sha,
          ...(Number.isSafeInteger(receipt.run_id) ? { run_id: receipt.run_id } : {}),
          ...(Number.isSafeInteger(receipt.run_attempt) ? { run_attempt: receipt.run_attempt } : {}),
        },
      },
      relation: sha === targetSha
        ? { kind: 'exact_target', target_sha: targetSha }
        : {
            kind: 'authenticated_lineage',
            target_sha: targetSha,
            authenticated: true,
            proof: 'trusted-main authenticated Case readback at ' + sha +
              receiptIdentity(receipt),
          },
      observed_at: observedAt,
      authoritative: true,
      query,
      payload: {
        receipt_kind: String(receipt.kind ?? 'case_readback_v1'),
        status,
        ...(receipt.case_id ? { case_id: String(receipt.case_id) } : {}),
        source_sha: sha,
      },
    }));
  }
  return evidence;
}

export function e2eReceiptEvidence(query, reader, mode, receipts, errors) {
  const repo = query.repository;
  const targetSha = query.target_sha.toLowerCase();
  const observedAt = (reader.now?.() ?? new Date()).toISOString();
  const evidence = [];
  for (const receipt of receipts.slice(0, MAX_RECEIPT_FACTS)) {
    const sha = receiptSha(receipt);
    const status = receiptOutcome(receipt, mode);
    if (!sha || !status) {
      errors.push('e2e/' + mode +
        ' receipt without authenticated head_sha/outcome skipped');
      continue;
    }
    evidence.push(buildEvidence({
      kind: 'e2e.result',
      subject: {
        repository: repo,
        sha,
        kind: 'e2e_run',
        id: String(receipt.run_id ?? mode),
      },
      producer: 'e2e/' + mode,
      source: {
        kind: 'github.e2e_receipt',
        locator: {
          repository: repo,
          receipt_kind: String(receipt.kind ?? ('e2e_' + mode)),
          head_sha: sha,
          ...(Number.isSafeInteger(receipt.run_id) ? { run_id: receipt.run_id } : {}),
          ...(Number.isSafeInteger(receipt.run_attempt) ? { run_attempt: receipt.run_attempt } : {}),
        },
      },
      relation: sha === targetSha
        ? { kind: 'exact_target', target_sha: targetSha }
        : {
            kind: 'authenticated_lineage',
            target_sha: targetSha,
            authenticated: true,
            proof: 'trusted-main authenticated E2E receipt at ' + sha +
              receiptIdentity(receipt),
          },
      observed_at: observedAt,
      authoritative: true,
      query,
      payload: {
        mode,
        status,
        head_sha: sha,
      },
    }));
  }
  return evidence;
}

export function createCaseE2eProvider() {
  return {
    id: 'case.e2e',
    domain: 'case',
    supports(query) {
      return ['pr', 'staging', 'post-merge'].includes(query.stage);
    },
    async collect(query, reader) {
      const context = await sourceContext(query, reader);
      const bindings = bindingsFor('case.e2e', query);
      const bound = await executeBindings('case.e2e', query, context, bindings);
      const evidence = [];
      const errors = [...bound.errors];

      let verifiedCaseReceipts = [];
      let verifiedHistoricalCaseReplays = [];
      if (query.stage === 'post-merge') {
        verifiedCaseReceipts = await collectAuthenticatedCaseReadbacks({
          repo: query.repository,
          targetSha: context.sha,
          runs: context.directRuns,
          request: context.get,
        });
        verifiedHistoricalCaseReplays = context.issueBody
          ? await historicalCaseEvidence({
              repo: query.repository,
              target: context.sha,
              body: context.issueBody,
              get: context.get,
              getText: context.getText,
            })
          : [];
      }

      let fullRegressionReceipts = [];
      let verifiedMainPeriodicFullReceipts = [];
      let verifiedLiveFullFailurePublication = null;
      let fullNotRequiredReceipts = [];
      if (context.issue) {
        if (shouldCollectFullRegression(query.stage, context.issue)) {
          fullRegressionReceipts = await collectFullRegression({
            repo: query.repository,
            sha: context.sha,
            get: context.get,
            getText: context.getText,
          });
        }
        if (shouldCollectMainPeriodicFull(query.stage, context.issue)) {
          verifiedMainPeriodicFullReceipts = await collectMainPeriodicFull({
            repo: query.repository,
            anchorSha: context.sha,
            get: context.get,
            getText: context.getText,
            isAncestor: (anchor, observed) =>
              context.checkAncestor(anchor, observed).is_ancestor === true,
          });
        }
        if (shouldCollectLiveFullFailure(query.stage, context.issue)) {
          verifiedLiveFullFailurePublication = await collectLiveFullFailure({
            repo: query.repository,
            anchorSha: context.sha,
            get: context.get,
            isAncestor: (anchor, observed) =>
              context.checkAncestor(anchor, observed).is_ancestor === true,
          });
        }
      }
      if (query.stage === 'post-merge') {
        fullNotRequiredReceipts = await collectFullNotRequiredReceipts(
          query.repository, context.sha, context.get, context.getText);
      }

      evidence.push(...caseReceiptEvidence(query, reader, verifiedCaseReceipts, errors));
      evidence.push(...e2eReceiptEvidence(query, reader, 'selected',
        context.selectedRunReceipts, errors));
      evidence.push(...e2eReceiptEvidence(query, reader, 'not_required',
        context.notRequiredRunReceipts, errors));
      evidence.push(...e2eReceiptEvidence(query, reader, 'full',
        fullRegressionReceipts, errors));
      evidence.push(...e2eReceiptEvidence(query, reader, 'full_not_required',
        fullNotRequiredReceipts, errors));
      for (const result of bound.results) {
        if (result.status !== 'collected') continue;
        const binding = bindings.find((item) => item.id === result.binding_id);
        appendBindingEvidence(evidence, errors, query, reader, binding, result);
      }

      return {
        ...providerResult({
          evidence,
          errors,
          collected: evidence.length,
          truncated: [verifiedCaseReceipts, verifiedHistoricalCaseReplays,
            context.selectedRunReceipts, context.notRequiredRunReceipts,
            fullRegressionReceipts, fullNotRequiredReceipts]
            .some((receipts) => receipts.length > MAX_RECEIPT_FACTS),
          reason: evidence.length ? null : 'no authenticated Case/E2E receipts for this target',
        }),
        compatibility: {
          ci_evidence_args: {
            historicalE2EByPr: context.historicalE2EByPr,
            linkedIssueE2E: context.linkedIssueE2E,
            relatedAcceptance: context.relatedAcceptance,
            relatedBugCompletion: bound.fields.related_bug_completion_evidence ?? null,
            historicalReporterE2eRerun:
              bound.fields.historicalReporterE2eRerun ?? null,
            verifiedCaseReceipts,
            verifiedHistoricalCaseReplays,
            fullRegressionReceipts,
            verifiedMainPeriodicFullReceipts,
            verifiedLiveFullFailurePublication,
            fullNotRequiredReceipts,
            postE2eWakeReceipts:
              bound.fields.authenticated_post_e2e_wake_receipts ?? [],
            acceptanceRoutingProof:
              bound.fields.authenticated_acceptance_route_observations ?? null,
            ...bound.fields,
          },
        },
      };
    },
  };
}
