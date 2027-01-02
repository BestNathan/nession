#!/usr/bin/env node

import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { validateAcceptancePlan, isProofEligible, deploymentProofEligible, canonicalAcceptanceStage } from './acceptance-plan.mjs';
import { parseAcceptanceSources } from './acceptance-sources.mjs';
import { deploymentRecord } from '../e2e/acceptance/evaluator/run-case.mjs';
import { selectFreshDeploymentBinding } from './deployment-binding-lookup.mjs';
import { enrichReceipt } from './deployment-attestation-ingest.mjs';
import { normalizeAcceptanceResult, normalizeCriterion } from './acceptance-result-contract.mjs';
import {enforceLiveFullFailure,requiresLiveFullFailureProof} from './acceptance-main-full-failure-bug-evidence.mjs';
import { explicitlyImplementsIssue, isMainMergeAncestorOfStaging,
  independentReplacementContract, independentReplacementSourceEvidence,
  forcePushEventChainBinds,
} from './issue-lifecycle-reconcile.mjs';
import { forcePushChainTerminalAfter } from './evidence/quality-attempt.mjs';
import { verifiedIssueAuditCriterion, verifiedIssueAudit3843Criterion, SIDEBAR_AUDIT_REPAIR_PROOF, ISSUE_AUDIT_3843_PROOF } from './acceptance-issue-audit-readback.mjs';
import { verified4342AuditCriterion } from './acceptance-4342-metrics-evidence.mjs';
import { verified4342DownstreamCriterion } from './acceptance-4342-downstream-evidence.mjs';
import { verified4342HistoryCriterion } from './acceptance-4342-historical-evidence.mjs';
import {
  enforcePrWebQuality, enforcePrRustQuality, requiresWebIntegrationExecution,
  requiresExactHeadRustQuality, validWebQualityReceipt, validRustQualityReceipt,
  collectPrRequiredQuality, collectPrRequiredQualityAsync, validPrRequiredQualityReceipt, enforcePrRequiredQuality,
} from './acceptance-pr-web-quality-receipt.mjs';
import { acceptanceModelView } from './lib/agent/tasks/acceptance.mjs';
import {
  FULL_SHA_PATTERN,
  buildEvidenceModelSummary,
  collectCanonicalEvidence,
  createTrustedReadContext,
  formatCollectionDiagnostics,
  readPinnedCiActionBindings,
} from './evidence/index.mjs';
import { agentProofDigest, agentProofPolicy, enforceAgentProofPolicy, selfTestIndependentAgentProof } from './evidence/agent-proof-policy.mjs';
import { githubGet, githubJobLog } from './acceptance-ci-evidence.mjs';
import {qualifyQualityLifecycleResult,readQualityLifecycle} from './acceptance-quality-lifecycle.mjs';
import { chromeRuntimeReceipt, enforceChromeRuntimeProof, needsChromeRuntimeReceipt,
  retractsChromeRuntimeRow, validChromeRuntimeReceiptForIssue } from './acceptance-chrome-runtime.mjs';
import { selfTestChromeCanary } from './evidence/providers/chrome-canary.mjs';
import { selfTestChromeNativeExtension } from './evidence/providers/chrome-native-extension.mjs';
import { enforceAdmissionIntakeProof, protectIntakeProjection, eligibleIntakeReceipt, intakePredicate, selfTestFullFailureIntakeProof } from './acceptance-intake-predicates.mjs';
import { readFullFailureIntake, readClassifierReplay } from './evidence/full-failure-intake.mjs';
import {enforceConvergenceWriter4059,mayProjectConvergenceWriter4059,
  enforceNativeConvergenceAdmission4477,mayProjectNativeConvergenceAdmission4477,
  invalidatedConvergenceWriter4059Row}
  from './acceptance-convergence-writer-4137.mjs';


import {requiresPrVisualEvidenceCriterion,
  validPrCiTriadReceipt, enforcePrCiTriad, selfTestPrCiTriad}
  from './acceptance-pr-ci-triad.mjs';

export { normalizeAcceptanceResult };
import {
  extractSection,
  isAcceptanceIssue,
  parseAcceptanceReport,
  parseSuccessCriteria,
  validateRequirementBody,
} from './requirement-acceptance.mjs';

const STAGES = new Set(['pr', 'staging', 'post-merge']);

function stageOf(value) {
  const stage = canonicalAcceptanceStage(String(value ?? '').trim().toLowerCase());
  if (!STAGES.has(stage)) throw new Error('unsupported acceptance stage: ' + (value || '(empty)'));
  return stage;
}

function runIdOf(value) {
  const runId = Number(value);
  if (!Number.isSafeInteger(runId) || runId <= 0) throw new Error('acceptance run id must be a positive integer');
  return runId;
}

function parseContract(body) {
  const success = parseSuccessCriteria(extractSection(body, 'Success Criteria'));
  const report = parseAcceptanceReport(extractSection(body, 'Acceptance Report'));
  const errors = [...success.errors, ...report.errors];
  for (const criterion of success.criteria.values()) {
    const row = report.rows.get(criterion.id);
    if (!row) errors.push(criterion.id + ' has no Acceptance Report row');
    else if (!STAGES.has(canonicalAcceptanceStage(row.stage))) errors.push(criterion.id + ' has unsupported acceptance stage ' + row.stage);
  }
  for (const row of report.rows.values()) {
    if (!success.criteria.has(row.id)) errors.push('Acceptance Report contains unknown criterion ' + row.id);
  }
  const acceptedPlan = validateAcceptancePlan(body, success.criteria.keys(), report.rows);
  errors.push(...acceptedPlan.errors);
  if (errors.length) throw new Error('invalid acceptance contract:\n- ' + errors.join('\n- '));
  const sources = parseAcceptanceSources(body, success.criteria.keys(), acceptedPlan.plan);
  return { criteria: success.criteria, rows: report.rows, plan: acceptedPlan.plan, sources };
}

function contractDigest(contract) {
  const canonical = [...contract.criteria.values()]
    .sort((a, b) => a.id.localeCompare(b.id))
    .map((criterion) => ({
      id: criterion.id,
      text: criterion.text,
      // Maintain the pre-v3 digest identity for previously authored PR Plans
      // without emitting the old stage in new acceptance contexts or records.
      stage: contract.plan?.get(criterion.id)?.when === 'pr' &&
        contract.rows.get(criterion.id).stage === 'pr'
        ? 'pre-merge' : contract.rows.get(criterion.id).stage,
      ...(contract.plan ? {
        acceptance_plan: contract.plan.get(criterion.id),
      } : {}),
    }));
  // No declaration must retain the historical digest byte-for-byte.
  const payload = contract.sources ? { criteria: canonical, acceptance_sources: contract.sources } : canonical;
  return crypto.createHash('sha256').update(JSON.stringify(payload)).digest('hex');
}

export function buildAcceptanceContext(issue, stage, options = {}) {
  const normalizedStage = stageOf(stage);
  const runId = runIdOf(options.runId);
  const contract = parseContract(issue.body);
  const deploymentBinding = deploymentBindingOf(options.deploymentBinding);
  const eligible = (entry) => {
    if (entry?.when === 'deployed') {
      if (!deploymentBinding) return false;
      if (!options.method) return true;
      return deploymentProofEligible(entry, {
        environment: deploymentBinding.environment_id,
        attested: deploymentBinding.attested === true,
        method: options.method,
      });
    }
    // A deployed run selects only the criteria bound to its environment.
    if (deploymentBinding) return false;
    if (!options.method) return true;
    return isProofEligible(entry, normalizedStage, options.method);
  };
  const criteria = [...contract.criteria.values()]
    .filter((criterion) => canonicalAcceptanceStage(contract.rows.get(criterion.id).stage) === normalizedStage)
    .filter((criterion) => eligible(contract.plan?.get(criterion.id)))
    .filter((criterion) => options.skipAcceptedMergedCriteria !== true ||
      normalizedStage !== 'post-merge' ||
      !acceptedPrSourceRef(criterion, contract.rows.get(criterion.id)) ||
      invalidatedConvergenceWriter4059Row(issue.number, criterion.id,
        contract.rows.get(criterion.id).evidence))
    // An independently accepted PR-stage SC is pinned to its original
    // implementing PR head. A later linked PR must not re-evaluate or
    // overwrite that receipt unless an explicit trusted supersession exists.
    // Keep Pending/Fail and inconsistent checkbox/report states selectable.
    .filter((criterion) => options.skipAcceptedPrCriteria!==true ||
      normalizedStage!=='pr' ||
      !acceptedPrSourceRef(criterion,contract.rows.get(criterion.id)) ||
      retractsChromeRuntimeRow(issue.number, criterion.id, contract.rows.get(criterion.id)?.evidence,
        options.targetRef, contractDigest(contract)))
    .map((criterion) => {
      const row = contract.rows.get(criterion.id);
      return {
        criterion: criterion.id,
        text: criterion.text,
        stage: canonicalAcceptanceStage(row.stage),
        ...(contract.plan?.get(criterion.id)?.evidence_predicate ? {evidence_predicate: contract.plan.get(criterion.id).evidence_predicate, evidence_source_run:contract.plan.get(criterion.id).evidence_source_run, evidence_source_attempt:contract.plan.get(criterion.id).evidence_source_attempt} : {}),
        current_result: row.result,
        current_evidence: row.evidence,
      };
    });
  return {
    schema_version: 1,
    issue: { number: Number(issue.number), title: issue.title ?? '', url: issue.url ?? '',
      created_at: issue.createdAt ?? issue.created_at ?? null },
    stage: normalizedStage,
    contract_sha256: contractDigest(contract),
    run_id: runId,
    target_ref: (() => {
      const ref = String(options.targetRef ?? '').trim();
      if (!ref) throw new Error('target_ref is required');
      return ref;
    })(),
    deployment: options.deployment ? String(options.deployment).trim() : null,
    deployment_binding: deploymentBinding,
    ci_evidence: options.ciEvidence ?? null,
    criteria,
    ...(contract.sources ? { acceptance_sources: contract.sources } : {}),
    requirement_body: String(issue.body ?? ''),
  };
}

// A deployed execution must present the trusted identity of the environment it
// observed: the environment id plus an `attested` flag supplied by the trusted
// workflow after verifying the deployment attestation record.
export function resolveDeployedAgentBinding(stage, deployment, targetRef, {
  recordsFile = process.env.DEPLOYMENT_RECORDS_JSON,
  records = null,
} = {}) {
  const envId = String(deployment ?? '').trim();
  if (!envId || stageOf(stage) !== 'post-merge' || !FULL_SHA_PATTERN.test(String(targetRef ?? ''))) {
    return null;
  }
  let loaded = records;
  if (!loaded) {
    if (!recordsFile || !fs.existsSync(recordsFile)) return null;
    try {
      loaded = JSON.parse(fs.readFileSync(recordsFile, 'utf8'));
    } catch {
      return null;
    }
  }
  if (!Array.isArray(loaded) || loaded.length === 0) return null;
  try {
    const binding = selectFreshDeploymentBinding({
      environmentId: envId,
      sourceSha: targetRef,
      records: loaded,
    });
    if (binding?.attested !== true || binding.environment_id !== envId) return null;
    return deploymentBindingOf(binding);
  } catch {
    return null;
  }
}

function deploymentBindingOf(value) {
  if (value == null) return null;
  if (typeof value !== 'object' || Array.isArray(value)) {
    throw new Error('deployment binding must be an object');
  }
  const environment = String(value.environment_id ?? '');
  if (!/^[a-z][a-z0-9-]{0,62}$/.test(environment)) {
    throw new Error('deployment binding environment is invalid');
  }
  if (typeof value.attested !== 'boolean') {
    throw new Error('deployment binding attested must be a boolean');
  }
  return {
    ...value,
    environment_id: environment,
  };
}


export function normalizeAcceptanceCaseResult(context, record, source = 'case-runner') {
  if (!record || typeof record !== 'object') throw new Error('Case result must be an object');
  const criterion = String(record.criterion ?? '').trim().toUpperCase();
  if (!/^SC-\d{2,}$/.test(criterion)) throw new Error('invalid Case criterion');
  if (Number(record.issue) !== Number(context.issue.number)) throw new Error('Case result Issue does not match Acceptance context');
  if (canonicalAcceptanceStage(record.stage) !== context.stage) throw new Error('Case result stage does not match Acceptance context');
  if (String(record.contract_sha256) !== String(context.contract_sha256)) {
    throw new Error('Case result contract digest does not match Acceptance context');
  }
  if (String(record.target_sha) !== String(context.target_ref)) {
    throw new Error('Case result target SHA does not match Acceptance context');
  }
  if (!context.criteria.some((item) => item.criterion === criterion)) {
    throw new Error('Case result criterion is absent from requested Acceptance stage');
  }

  const caseResult = String(record.result ?? '');
  const projected = caseResult === 'Pass'
    ? 'Pass'
    : caseResult === 'Fail'
      ? 'Fail'
      : 'Pending';
  const evidence = [
    {
      type: 'case',
      value: 'execution=' + String(record.execution_id ?? '(missing)') +
        ' tree=' + String(record.case_tree_sha ?? '(missing)') +
        ' revision=' + String(record.case_revision ?? '(missing)'),
    },
  ];
  for (const verifier of record.verifiers ?? []) {
    for (const item of verifier.evidence ?? []) {
      evidence.push({
        type: String(item.type ?? verifier.type ?? 'case'),
        value: String(item.value ?? '').trim(),
      });
    }
  }
  if (record.provenance?.workflow_url) {
    evidence.push({ type: 'workflow', value: String(record.provenance.workflow_url) });
  }
  if (record.provenance?.record_path) {
    evidence.push({ type: 'record', value: String(record.provenance.record_path) });
  }

  const summary = caseResult === 'Error'
    ? 'Acceptance Case infrastructure error: ' + String(record.infrastructure_error ?? 'unknown error')
    : (record.verifiers ?? []).map((item) => item.summary).filter(Boolean).join(' | ') || caseResult;

  return {
    schema_version: 1,
    issue: context.issue.number,
    stage: context.stage,
    contract_sha256: context.contract_sha256,
    run_id: context.run_id,
    target_ref: context.target_ref,
    deployment: context.deployment,
    source: String(source || 'case-runner'),
    selected_criteria: [criterion],
    criteria: [normalizeCriterion({
      criterion,
      result: projected,
      evidence,
      // Preserve the run's diagnostic in its durable record and render it in one Issue row.
      summary: summary.split(/[\r\n]+/).map((line) => line.trim()).filter(Boolean).join(' '),
    })],
  };
}

function replaceSection(body, heading, transform) {
  const lines = String(body ?? '').replace(/\r\n?/g, '\n').split('\n');
  const wanted = heading.toLowerCase();
  let header = -1;
  let level = 0;
  for (let i = 0; i < lines.length; i += 1) {
    const match = lines[i].match(/^(#{2,6})\s+(.+?)\s*$/);
    if (match && match[2].trim().toLowerCase() === wanted) {
      header = i;
      level = match[1].length;
      break;
    }
  }
  if (header < 0) throw new Error('missing ' + heading + ' section');
  let end = lines.length;
  for (let i = header + 1; i < lines.length; i += 1) {
    const match = lines[i].match(/^(#{2,6})\s+/);
    if (match && match[1].length <= level) {
      end = i;
      break;
    }
  }
  const changed = transform(lines.slice(header + 1, end));
  return [...lines.slice(0, header + 1), ...changed, ...lines.slice(end)].join('\n');
}

function escapeCell(value) {
  return String(value ?? '').replace(/\r?\n/g, ' ').replace(/\|/g, '\\|').trim();
}

function evidenceText(result, meta) {
  const pieces = result.evidence.map((entry) => entry.type + ': ' + entry.value);
  if (result.summary) pieces.push('summary: ' + result.summary);
  const deployment = meta.deployment ? '; deployment ' + meta.deployment : '';
  return escapeCell(
    'run ' + meta.run_id +
    '; ref ' + (meta.target_ref || '(unspecified)') +
    '; source ' + meta.source +
    deployment +
    '; ' + (pieces.join('; ') || 'no additional evidence')
  );
}

function automatedRunId(evidence) {
  const match = String(evidence ?? '').match(/^run\s+(\d+)\s*;/i);
  return match ? Number(match[1]) : null;
}

const SHA = /^[a-f0-9]{40}$/i;

// Only trusted projected Pass/N/A receipts, paired with a checked SC, anchor
// the accepted source. Human prose or an unaccepted Pending is not a lock.
function acceptedPrSourceRef(criterion, row) {
  if (!criterion?.checked || !['pass', 'n/a'].includes(String(row?.result || '').toLowerCase()))
    return null;
  return /^run [1-9]\d*; ref ([a-f0-9]{40}); source (?:agent(?:-[a-z0-9-]+)?|case-runner);/i
    .exec(String(row?.evidence || ''))?.[1] ?? null;
}

function strictTrailingComparisonBinds(nodes, previous, next, trailing) {
  const terminal = forcePushChainTerminalAfter(nodes, previous);
  const cmp = trailing?.comparison;
  return Boolean(
    terminal && terminal !== next && trailing?.base === terminal &&
    cmp?.status === 'ahead' &&
    cmp?.base_commit?.sha === terminal &&
    cmp?.merge_base_commit?.sha === terminal &&
    cmp?.behind_by === 0 &&
    Number.isSafeInteger(cmp?.ahead_by) && cmp.ahead_by > 0
  );
}

// A same-PR rebase replaces the accepted source's Git ancestry and GitHub
// does not associate the replaced commit with the PR, so the only binding is
// the PR's authenticated HeadRefForcePushedEvent chain. This is lineage proof
// only: the caller still requires exact-head required Quality on both
// revisions, and any Pass is produced by a fresh trusted Agent evaluation at
// the successor head. Content is never inherited across a rebase.
export function verifiedForcePushPrSourceSupersession(issueNumber, previous, next, proof) {
  if (!SHA.test(String(previous || '')) || !SHA.test(String(next || '')) ||
      previous === next || !proof ||
      proof.issue !== Number(issueNumber) || proof.previous !== previous ||
      proof.next !== next || !/^[-\w.]+\/[-\w.]+$/.test(String(proof.repo || '')) ||
      !Array.isArray(proof.previous_pulls) || !Array.isArray(proof.next_pulls) ||
      proof.previous_pulls.length >= 100 || proof.next_pulls.length >= 100)
    return null;
  const comparison = proof.comparison;
  if (comparison?.status !== 'diverged' ||
      comparison?.base_commit?.sha !== previous ||
      !SHA.test(String(comparison?.merge_base_commit?.sha || '')) ||
      comparison.merge_base_commit.sha === previous ||
      comparison.merge_base_commit.sha === next ||
      !Number.isSafeInteger(comparison?.ahead_by) || comparison.ahead_by <= 0 ||
      !Number.isSafeInteger(comparison?.behind_by) || comparison.behind_by <= 0)
    return null;
  if (!Array.isArray(proof.force_push_chains) || proof.force_push_chains.length === 0 ||
      proof.force_push_chains.length > 8) return null;
  const [owner, name] = proof.repo.split('/');
  const successors = proof.next_pulls.filter(p =>
    Number.isSafeInteger(p?.number) && p.number > 0 &&
    p.head?.repo?.full_name === proof.repo &&
    p.base?.repo?.full_name === proof.repo &&
    ['main','staging'].includes(p.base?.ref) &&
    p.head?.sha === next &&
    explicitlyImplementsIssue(p, issueNumber, owner, name) &&
    // Both merged and still-open implementing PRs may advance; an abandoned
    // closed-unmerged PR cannot reopen its accepted evidence.
    (p.state === undefined || p.state === 'open' || Boolean(p.merged_at)));
  for (const chain of proof.force_push_chains) {
    if (!chain || !Number.isSafeInteger(chain.pr_number) || chain.pr_number <= 0 ||
        chain.head_ref_oid !== next ||
        (chain.merged !== true &&
          String(chain.state || '').toUpperCase() !== 'OPEN') ||
        !(forcePushEventChainBinds(chain.nodes, previous, next) ||
          strictTrailingComparisonBinds(chain.nodes, previous, next, chain.trailing_comparison))) continue;
    if (successors.some(p => p.number === chain.pr_number)) {
      return { pr_number: chain.pr_number };
    }
  }
  return null;
}

// A newer Run ID is never sufficient proof to replace an authenticated SC
// evaluated at a different PR head. The trusted updater supplies the actual
// REST source-commit associations and compare metadata, not model prose.
export function verifiedPrSourceSupersession(issueNumber, previous, next, proof) {
  if (!SHA.test(String(previous || '')) || !SHA.test(String(next || '')) ||
      previous === next || !proof ||
      proof.issue !== Number(issueNumber) || proof.previous !== previous ||
      proof.next !== next || !/^[-\w.]+\/[-\w.]+$/.test(String(proof.repo || '')) ||
      !Array.isArray(proof.previous_pulls) || !Array.isArray(proof.next_pulls) ||
      proof.previous_pulls.length >= 100 || proof.next_pulls.length >= 100)
    return false;
  const [owner, name] = proof.repo.split('/');
  const valid = p => Number.isSafeInteger(p?.number) && p.number > 0 &&
    p.head?.repo?.full_name === proof.repo &&
    p.base?.repo?.full_name === proof.repo &&
    ['main','staging'].includes(p.base?.ref) &&
    explicitlyImplementsIssue(p, issueNumber, owner, name);
  const successors = proof.next_pulls.filter(p => valid(p) && p.head.sha === next);
  if (isMainMergeAncestorOfStaging(previous, next, proof.comparison) &&
      proof.comparison.ahead_by >= 1) {
    const predecessors = proof.previous_pulls.filter(valid);
    return predecessors.some(old => successors.some(current =>
      current.number === old.number ||
      // Different PRs can explicitly supersede an original implementation,
      // but they must also carry independently authenticated commit ancestry.
      new RegExp('^\\s*Supersedes\\s+#' + old.number + '\\b', 'im')
        .test(String(current.body || ''))));
  }
  return verifiedForcePushPrSourceSupersession(issueNumber, previous, next, proof) != null;
}

// #4146: a checked PR-stage Pass at a *failed* Quality source is historical
// evidence, not a permanent lock against correcting the SAME implementing PR.
// Every input here is independently fetched from GitHub on trusted main.
// A different implementing PR, newer Run ID alone, PR prose or a green status
// on a different SHA cannot authorize replacement.
export function verifiedFailedPrQualityRecovery(issueNumber, previous, next, {
  previousQuality, nextQuality, sourceProof,
} = {}) {
  if (!SHA.test(String(previous || '')) || !SHA.test(String(next || '')) ||
      previous === next || previousQuality?.status !== 'fail' ||
      nextQuality?.status !== 'pass' ||
      !validPrRequiredQualityReceipt(nextQuality.receipt, next) ||
      !verifiedPrSourceSupersession(issueNumber, previous, next, sourceProof)) return null;
  const from = sourceProof.previous_pulls;
  const to = sourceProof.next_pulls;
  const matches = from.filter(old => to.some(current =>
    old.number === current.number &&
    current.head?.sha === next &&
    current.base?.ref === old.base?.ref &&
    current.base?.repo?.full_name === sourceProof.repo &&
    current.head?.repo?.full_name === sourceProof.repo &&
    // Both merged and still-open implementing PRs may be re-evaluated, but
    // abandoned closed-unmerged PRs cannot reopen their accepted evidence.
    (current.state === undefined || current.state === 'open' ||
      Boolean(current.merged_at))));
  if (matches.length !== 1) return null;
  return Object.freeze({
    issue: Number(issueNumber), previous, next, pr_number: matches[0].number,
    qualified_quality_run_id: nextQuality.receipt.run_id,
    qualified_quality_attempt: nextQuality.receipt.run_attempt,
    reason: 'prior accepted PR-stage source has failed exact-HEAD Quality',
  });
}

export function liveFailedPrQualityRecovery(issueNumber, previous, next, {
  qualityReader = collectPrRequiredQuality, sourceReader = livePrSourceSupersession,
} = {}) {
  if (!SHA.test(String(previous || '')) || !SHA.test(String(next || '')) ||
      previous === next) return null;
  const previousQuality = qualityReader(previous);
  // Fail-closed when the original Run is missing/unknown rather than
  // rewriting an authenticated positive source.
  if (previousQuality?.status !== 'fail') return null;
  const nextQuality = qualityReader(next);
  if (nextQuality?.status !== 'pass') return null;
  const proof = sourceReader(issueNumber, previous, next);
  return verifiedFailedPrQualityRecovery(issueNumber, previous, next,
    {previousQuality, nextQuality, sourceProof: proof});
}

// This is only a *selection* adapter. It never edits an Issue or claims
// a reviewer result. The updater re-attests the exact same recovery later.
export function recoverFailedQualityPrCriteria(issue, context, {
  recoveryReader = liveFailedPrQualityRecovery,
} = {}) {
  if (context.stage !== 'pr' || !SHA.test(context.target_ref)) return context;
  const complete = buildAcceptanceContext(issue, 'pr', {
    targetRef: context.target_ref, runId: context.run_id, method: 'agent',
    skipAcceptedPrCriteria: false,
  });
  const contract = parseContract(issue.body);
  const already = new Set(context.criteria.map(x => x.criterion));
  const locked = complete.criteria.filter(x =>
    !already.has(x.criterion) &&
    contract.rows.get(x.criterion)?.result === 'Pass' &&
    acceptedPrSourceRef(contract.criteria.get(x.criterion),
      contract.rows.get(x.criterion)));
  const previous = [...new Set(locked.map(x =>
    acceptedPrSourceRef(contract.criteria.get(x.criterion),
      contract.rows.get(x.criterion))))];
  if (previous.length !== 1 || previous[0] === context.target_ref ||
      locked.length > 16) return context;
  const recovery = recoveryReader(Number(issue.number), previous[0], context.target_ref);
  if (!recovery) return context;
  const restore = new Set(locked.map(x => x.criterion));
  return {
    ...context,
    criteria: complete.criteria.filter(x => already.has(x.criterion) ||
      restore.has(x.criterion)),
    pr_quality_recovery: {
      ...recovery, criteria: locked.map(x => x.criterion),
    },
  };
}

// A PR-stage Pass is normally pinned to its accepted source. When the SAME
// implementing PR advances to a descendant head after acceptance, the merged
// head is what the close guard must verify; re-evaluate the locked criteria
// there instead of leaving the Issue permanently blocked (#4204). A different
// PR, a non-descendant head or missing/failed Quality still selects nothing.
export function verifiedSamePrHeadAdvance(issueNumber, previous, next, {
  previousQuality, nextQuality, sourceProof,
} = {}) {
  if (!SHA.test(String(previous || '')) || !SHA.test(String(next || '')) ||
      previous === next ||
      previousQuality?.status !== 'pass' ||
      nextQuality?.status !== 'pass' ||
      !validPrRequiredQualityReceipt(nextQuality.receipt, next) ||
      !verifiedPrSourceSupersession(issueNumber, previous, next, sourceProof)) {
    return null;
  }
  const from = sourceProof.previous_pulls;
  const to = sourceProof.next_pulls;
  // The exact accepted commit must belong to the one implementing PR whose
  // current head is `next`; same PR number, same base, no unrelated successor.
  const matches = from.filter(old => to.some(current =>
    old.number === current.number &&
    current.head?.sha === next &&
    current.base?.ref === old.base?.ref &&
    current.base?.repo?.full_name === sourceProof.repo &&
    current.head?.repo?.full_name === sourceProof.repo &&
    // Both merged and still-open implementing PRs may advance; an abandoned
    // closed-unmerged PR cannot reopen its accepted evidence.
    (current.state === undefined || current.state === 'open' ||
      Boolean(current.merged_at))));
  // A rebase removes the accepted commit from `previous_pulls`; the same-PR
  // force-push chain authenticated by verifiedPrSourceSupersession() above is
  // then the only lineage. Multiple PR matches stay ambiguous and select none.
  const forcePush = matches.length === 0
    ? verifiedForcePushPrSourceSupersession(issueNumber, previous, next, sourceProof)
    : null;
  const prNumber = matches.length === 1 ? matches[0].number :
    forcePush?.pr_number ?? null;
  if (!Number.isSafeInteger(prNumber)) return null;
  return Object.freeze({
    issue: Number(issueNumber), previous, next, pr_number: prNumber,
    qualified_quality_run_id: nextQuality.receipt.run_id,
    qualified_quality_attempt: nextQuality.receipt.run_attempt,
    reason: 'same implementing PR advanced its accepted source head',
  });
}

export async function fetchForcePushTimelineAsync(owner, name, number) {
  const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN || '';
  if (!token) {
    return collectForcePushTimeline(owner, name, number, githubEvidenceExecute);
  }
  const response = await fetch('https://api.github.com/graphql', {
    method: 'POST',
    headers: {
      Accept: 'application/vnd.github+json',
      Authorization: 'Bearer ' + token,
      'X-GitHub-Api-Version': '2022-11-28',
      'User-Agent': 'nession-acceptance-executor',
      'Content-Type': 'application/json',
    },
    body: JSON.stringify({
      query: FORCE_PUSH_TIMELINE_QUERY,
      variables: { owner, name, number },
    }),
  });
  if (!response.ok) return null;
  const payload = await response.json();
  const pr = payload?.data?.repository?.pullRequest;
  if (!pr) return { errors: payload?.errors ?? [{ message: 'missing pullRequest' }] };
  return {
    errors: payload?.errors,
    number: pr.number,
    merged: pr.merged,
    state: pr.state,
    head_ref_oid: pr.headRefOid,
    has_next_page: pr.timelineItems?.pageInfo?.hasNextPage,
    nodes: pr.timelineItems?.nodes,
  };
}

export async function liveFailedPrQualityRecoveryAsync(issueNumber, previous, next, {
  qualityReader = (sha, opts) => collectPrRequiredQualityAsync(sha, githubGet, opts),
  sourceReader = livePrSourceSupersession,
  timelineReader = fetchForcePushTimelineAsync,
} = {}) {
  if (!SHA.test(String(previous || '')) || !SHA.test(String(next || '')) ||
      previous === next) return null;
  const nextQuality = await qualityReader(next);
  if (nextQuality?.status !== 'pass') return null;
  const proof = await sourceReader(issueNumber, previous, next);
  const forcePush = verifiedForcePushPrSourceSupersession(issueNumber, previous, next, proof);
  const forcePushContext = forcePush
    ? { prNumber: forcePush.pr_number, headSha: next, readTimeline: timelineReader }
    : null;
  const previousQuality = await qualityReader(previous, forcePushContext ? { forcePushContext } : {});
  if (previousQuality?.status !== 'fail') return null;
  return verifiedFailedPrQualityRecovery(issueNumber, previous, next,
    {previousQuality, nextQuality, sourceProof: proof});
}

export async function recoverFailedQualityPrCriteriaAsync(issue, context, {
  recoveryReader = liveFailedPrQualityRecoveryAsync,
} = {}) {
  if (context.stage !== 'pr' || !SHA.test(context.target_ref)) return context;
  const complete = buildAcceptanceContext(issue, 'pr', {
    targetRef: context.target_ref, runId: context.run_id, method: 'agent',
    skipAcceptedPrCriteria: false,
  });
  const contract = parseContract(issue.body);
  const already = new Set(context.criteria.map(x => x.criterion));
  const locked = complete.criteria.filter(x =>
    !already.has(x.criterion) &&
    contract.rows.get(x.criterion)?.result === 'Pass' &&
    acceptedPrSourceRef(contract.criteria.get(x.criterion),
      contract.rows.get(x.criterion)));
  const previous = [...new Set(locked.map(x =>
    acceptedPrSourceRef(contract.criteria.get(x.criterion),
      contract.rows.get(x.criterion))))];
  if (previous.length !== 1 || previous[0] === context.target_ref ||
      locked.length > 16) return context;
  const recovery = await recoveryReader(Number(issue.number), previous[0], context.target_ref);
  if (!recovery) return context;
  const restore = new Set(locked.map(x => x.criterion));
  return {
    ...context,
    criteria: complete.criteria.filter(x => already.has(x.criterion) ||
      restore.has(x.criterion)),
    pr_quality_recovery: {
      ...recovery, criteria: locked.map(x => x.criterion),
    },
  };
}

export async function liveSamePrHeadAdvanceAsync(issueNumber, previous, next, {
  qualityReader = (sha, opts) => collectPrRequiredQualityAsync(sha, githubGet, opts),
  sourceReader = livePrSourceSupersession,
  timelineReader = fetchForcePushTimelineAsync,
} = {}) {
  if (!SHA.test(String(previous || '')) || !SHA.test(String(next || '')) ||
      previous === next) return null;
  const nextQuality = await qualityReader(next);
  if (nextQuality?.status !== 'pass') return null;
  const proof = await sourceReader(issueNumber, previous, next);
  const forcePush = verifiedForcePushPrSourceSupersession(issueNumber, previous, next, proof);
  const forcePushContext = forcePush
    ? { prNumber: forcePush.pr_number, headSha: next, readTimeline: timelineReader }
    : null;
  const previousQuality = await qualityReader(previous, forcePushContext ? { forcePushContext } : {});
  if (previousQuality?.status !== 'pass') return null;
  return verifiedSamePrHeadAdvance(issueNumber, previous, next,
    {previousQuality: {status: 'pass'}, nextQuality, sourceProof: proof});
}

export async function recoverAdvancedGreenPrCriteriaAsync(issue, context, {
  recoveryReader = liveSamePrHeadAdvanceAsync,
} = {}) {
  if (context.stage !== 'pr' || !SHA.test(context.target_ref)) return context;
  const complete = buildAcceptanceContext(issue, 'pr', {
    targetRef: context.target_ref, runId: context.run_id, method: 'agent',
    skipAcceptedPrCriteria: false,
  });
  const contract = parseContract(issue.body);
  const already = new Set(context.criteria.map(x => x.criterion));
  const locked = complete.criteria.filter(x =>
    !already.has(x.criterion) &&
    contract.rows.get(x.criterion)?.result === 'Pass' &&
    acceptedPrSourceRef(contract.criteria.get(x.criterion),
      contract.rows.get(x.criterion)));
  const previous = [...new Set(locked.map(x =>
    acceptedPrSourceRef(contract.criteria.get(x.criterion),
      contract.rows.get(x.criterion))))];
  if (previous.length !== 1 || previous[0] === context.target_ref ||
      locked.length > 16) return context;
  const recovery = await recoveryReader(Number(issue.number), previous[0], context.target_ref);
  if (!recovery) return context;
  const restore = new Set(locked.map(x => x.criterion));
  return {
    ...context,
    criteria: complete.criteria.filter(x => already.has(x.criterion) ||
      restore.has(x.criterion)),
    pr_head_advance: {
      ...recovery, criteria: locked.map(x => x.criterion),
    },
  };
}

export function liveSamePrHeadAdvance(issueNumber, previous, next, {
  qualityReader = collectPrRequiredQuality, sourceReader = livePrSourceSupersession,
} = {}) {
  if (!SHA.test(String(previous || '')) || !SHA.test(String(next || '')) ||
      previous === next) return null;
  // The accepted source must have been green when accepted; a failed source
  // stays on the #4146 failed-Quality recovery path below.
  if (qualityReader(previous)?.status !== 'pass') return null;
  const nextQuality = qualityReader(next);
  if (nextQuality?.status !== 'pass') return null;
  const proof = sourceReader(issueNumber, previous, next);
  return verifiedSamePrHeadAdvance(issueNumber, previous, next,
    {previousQuality: {status: 'pass'}, nextQuality, sourceProof: proof});
}

// Selection adapter only; the deterministic updater re-attests the same
// same-PR lineage from independent GitHub data before projecting.
export function recoverAdvancedGreenPrCriteria(issue, context, {
  recoveryReader = liveSamePrHeadAdvance,
} = {}) {
  if (context.stage !== 'pr' || !SHA.test(context.target_ref)) return context;
  const complete = buildAcceptanceContext(issue, 'pr', {
    targetRef: context.target_ref, runId: context.run_id, method: 'agent',
    skipAcceptedPrCriteria: false,
  });
  const contract = parseContract(issue.body);
  const already = new Set(context.criteria.map(x => x.criterion));
  const locked = complete.criteria.filter(x =>
    !already.has(x.criterion) &&
    contract.rows.get(x.criterion)?.result === 'Pass' &&
    acceptedPrSourceRef(contract.criteria.get(x.criterion),
      contract.rows.get(x.criterion)));
  const previous = [...new Set(locked.map(x =>
    acceptedPrSourceRef(contract.criteria.get(x.criterion),
      contract.rows.get(x.criterion))))];
  if (previous.length !== 1 || previous[0] === context.target_ref ||
      locked.length > 16) return context;
  const recovery = recoveryReader(Number(issue.number), previous[0], context.target_ref);
  if (!recovery) return context;
  const restore = new Set(locked.map(x => x.criterion));
  return {
    ...context,
    criteria: complete.criteria.filter(x => already.has(x.criterion) ||
      restore.has(x.criterion)),
    pr_head_advance: {
      ...recovery, criteria: locked.map(x => x.criterion),
    },
  };
}

// #4253. Only a fresh, unedited Owner Issue comment can opt into a distinct,
// already merged replacement. GitHub REST independently proves both PRs,
// exact replacement HEAD association, two-parent merge and branch ancestry.
// This never reclassifies the old accepted PR receipt as replacement evidence.
export function liveIndependentReplacement(issue, targetRef, commentId,
  read = path => JSON.parse(execFileSync('gh',['api',path],
    {encoding:'utf8',env:process.env,maxBuffer:4*1024*1024}))) {
  const repo = String(process.env.GITHUB_REPOSITORY || '');
  const n = Number(commentId);
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo) ||
      !Number.isSafeInteger(n) || n <= 0 ||
      !SHA.test(String(targetRef || ''))) return null;
  const base = 'repos/' + repo;
  const comment = read(base+'/issues/comments/'+n);
  const match = /^\/accept replace ([1-9][0-9]{0,8}) ([1-9][0-9]{0,8})$/
    .exec(String(comment?.body || ''));
  if (!match) return null;
  const previous = read(base+'/pulls/'+match[1]);
  const replacement = read(base+'/pulls/'+match[2]);
  const proof = independentReplacementContract(issue,previous,replacement,repo,comment);
  if (!proof || proof.target_ref !== targetRef) return null;
  const associated = read(base+'/commits/'+targetRef+'/pulls?per_page=100');
  const branch = read(base+'/branches/'+replacement.base.ref);
  const merge = read(base+'/commits/'+replacement.merge_commit_sha);
  if (!SHA.test(String(branch?.commit?.sha || ''))) return null;
  const headCommit = Array.isArray(merge?.parents) && merge.parents.length === 1
    ? read(base+'/commits/'+targetRef)
    : null;
  const compare = read(base+'/compare/'+replacement.merge_commit_sha+
    '...'+branch.commit.sha);
  return independentReplacementSourceEvidence(proof,replacement,
    associated,branch,merge,compare,repo,headCommit) ? proof : null;
}

function priorAcceptedPrRefs(body, normalized) {
  if (stageOf(normalized.stage) !== 'pr') return [];
  const contract = parseContract(body);
  return (normalized.criteria || []).flatMap(({ criterion }) => {
    const id = String(criterion || '').toUpperCase();
    const previous = acceptedPrSourceRef(contract.criteria.get(id), contract.rows.get(id));
    return previous && previous !== normalized.target_ref ? [previous] : [];
  });
}

// #3581: a compare response carries commits/files and a PR object carries
// unrelated fields; buffering the whole payload into one spawnSync result
// overflowed the historical default buffer. Project only the provenance
// fields the verifier consumes and keep an explicit safe child-buffer cap.
const GITHUB_EVIDENCE_MAX_BUFFER = 8 * 1024 * 1024;
const COMPARE_EVIDENCE_JQ =
  '{status: .status, ahead_by: .ahead_by, behind_by: .behind_by, ' +
  'base_commit: {sha: .base_commit.sha}, ' +
  'merge_base_commit: {sha: .merge_base_commit.sha}}';
const PULLS_EVIDENCE_JQ =
  '[.[] | {number: .number, body: .body, title: .title, state: .state, merged_at: .merged_at, ' +
  'head: {sha: .head.sha, repo: {full_name: .head.repo.full_name}}, ' +
  'base: {ref: .base.ref, repo: {full_name: .base.repo.full_name}}}]';

function githubEvidenceExecute(args, options) {
  return execFileSync('gh', args, options);
}

function runGithubEvidence(args, label, execute) {
  let raw;
  try {
    raw = execute(args, {
      encoding: 'utf8', env: process.env, maxBuffer: GITHUB_EVIDENCE_MAX_BUFFER,
    });
  } catch (error) {
    if (error && error.code === 'ENOBUFS') {
      throw new Error('GitHub evidence for ' + label +
        ' exceeded the ' + GITHUB_EVIDENCE_MAX_BUFFER + '-byte bound');
    }
    throw error;
  }
  try {
    return JSON.parse(raw);
  } catch {
    throw new Error('GitHub evidence for ' + label + ' is truncated or not valid JSON');
  }
}

export function collectGithubEvidence(path, jq, execute = githubEvidenceExecute) {
  return runGithubEvidence(['api', path, '--jq', jq], path, execute);
}

// #4874: the REST timeline omits the before/after commit pair, so a same-PR
// rebase lineage can only be authenticated from GraphQL. This collector is
// read-only projection, not a verdict.
const FORCE_PUSH_TIMELINE_QUERY =
  'query($owner:String!,$name:String!,$number:Int!){repository(owner:$owner,' +
  'name:$name){pullRequest(number:$number){number merged state headRefOid ' +
  'timelineItems(itemTypes:[HEAD_REF_FORCE_PUSHED_EVENT],first:100){' +
  'pageInfo{hasNextPage} nodes{__typename ... on HeadRefForcePushedEvent{' +
  'beforeCommit{oid} afterCommit{oid}}}}}}}';
const FORCE_PUSH_TIMELINE_JQ =
  '{errors: .errors, number: .data.repository.pullRequest.number, ' +
  'merged: .data.repository.pullRequest.merged, ' +
  'state: .data.repository.pullRequest.state, ' +
  'head_ref_oid: .data.repository.pullRequest.headRefOid, ' +
  'has_next_page: .data.repository.pullRequest.timelineItems.pageInfo.hasNextPage, ' +
  'nodes: .data.repository.pullRequest.timelineItems.nodes}';
const FORCE_PUSH_CHAIN_LIMIT = 8;

function collectForcePushTimeline(owner, name, number, execute) {
  try {
    return runGithubEvidence(['api', 'graphql', '-f', 'query=' + FORCE_PUSH_TIMELINE_QUERY,
      '-F', 'owner=' + owner, '-F', 'name=' + name, '-F', 'number=' + number,
      '--jq', FORCE_PUSH_TIMELINE_JQ], 'force-push timeline for PR #' + number, execute);
  } catch {
    // An unavailable, oversized or malformed timeline is no lineage proof,
    // never a synthesized one; the caller's verifier fails closed.
    return null;
  }
}

function collectForcePushChains(repo, previous, next, nextPulls, execute) {
  const [owner, name] = String(repo).split('/');
  const candidates = nextPulls.filter(p =>
    Number.isSafeInteger(p?.number) && p.number > 0 && p.head?.sha === next &&
    p.base?.repo?.full_name === repo && p.head?.repo?.full_name === repo &&
    ['main', 'staging'].includes(p.base?.ref));
  // More candidate successors than the bounded chain budget is ambiguous.
  if (candidates.length > FORCE_PUSH_CHAIN_LIMIT) return [];
  const chains = [];
  for (const pr of candidates) {
    const payload = collectForcePushTimeline(owner, name, pr.number, execute);
    if (!payload || typeof payload !== 'object' || Array.isArray(payload) ||
        (Array.isArray(payload.errors) && payload.errors.length > 0)) continue;
    // A complete, unpaginated timeline of an existing successor PR is
    // required; any mismatch simply contributes no chain, so the caller's
    // lineage proof fails closed rather than inheriting evidence.
    if (payload.number !== pr.number || payload.head_ref_oid !== next ||
        payload.has_next_page !== false || !Array.isArray(payload.nodes) ||
        payload.nodes.length === 0 || payload.nodes.length > 100) continue;
    const entry = {
      pr_number: pr.number, merged: payload.merged, state: payload.state,
      head_ref_oid: payload.head_ref_oid, nodes: payload.nodes,
    };
    // When normal commits follow the PR's final force-push event, fetch one
    // bounded comparison proving the merged head strictly descends from it.
    if (!forcePushEventChainBinds(payload.nodes, previous, next)) {
      const terminal = forcePushChainTerminalAfter(payload.nodes, previous);
      if (terminal && terminal !== next) {
        try {
          const trailingPath = 'repos/' + repo + '/compare/' + terminal + '...' + next;
          const trailing = boundedCompareEvidence(
            collectGithubEvidence(trailingPath, COMPARE_EVIDENCE_JQ, execute), trailingPath);
          entry.trailing_comparison = { base: terminal, comparison: trailing };
        } catch {
          // Missing/malformed trailing comparison leaves no lineage proof.
        }
      }
    }
    chains.push(entry);
  }
  return chains;
}

function incompleteEvidence(detail) {
  throw new Error('GitHub provenance evidence is incomplete: ' + detail);
}

function boundedCompareEvidence(comparison, path) {
  if (!comparison || typeof comparison !== 'object' || Array.isArray(comparison) ||
      typeof comparison.status !== 'string' ||
      !Number.isSafeInteger(comparison.ahead_by) ||
      !Number.isSafeInteger(comparison.behind_by) ||
      !SHA.test(String(comparison.base_commit?.sha ?? '')) ||
      !SHA.test(String(comparison.merge_base_commit?.sha ?? ''))) {
    incompleteEvidence('comparison metadata for ' + path);
  }
  return comparison;
}

function boundedPullEvidence(pulls, label) {
  if (!Array.isArray(pulls)) incompleteEvidence(label + ' is not a PR list');
  if (pulls.length >= 100) {
    incompleteEvidence(label + ' pagination is incomplete (100 returned)');
  }
  return pulls;
}

export function livePrSourceSupersession(
  issueNumber, previous, next, execute = githubEvidenceExecute,
) {
  const repo = String(process.env.GITHUB_REPOSITORY || '');
  if (!SHA.test(String(previous || '')) || !SHA.test(String(next || '')) ||
      !/^[-\w.]+\/[-\w.]+$/.test(repo)) return null;
  const base = 'repos/' + repo;
  const comparePath = base + '/compare/' + previous + '...' + next;
  const previousPath = base + '/commits/' + previous + '/pulls?per_page=100';
  const nextPath = base + '/commits/' + next + '/pulls?per_page=100';
  const comparison = boundedCompareEvidence(
    collectGithubEvidence(comparePath, COMPARE_EVIDENCE_JQ, execute), comparePath);
  const previousPulls = boundedPullEvidence(
    collectGithubEvidence(previousPath, PULLS_EVIDENCE_JQ, execute), 'previous pulls');
  const nextPulls = boundedPullEvidence(
    collectGithubEvidence(nextPath, PULLS_EVIDENCE_JQ, execute), 'next pulls');
  const proof = {
    issue: Number(issueNumber), previous, next, repo,
    comparison, previous_pulls: previousPulls, next_pulls: nextPulls,
  };
  // Only a diverged compare can be a force-push lineage; ordinary ancestry
  // keeps its existing three-call evidence contract.
  if (comparison.status === 'diverged') {
    proof.force_push_chains =
      collectForcePushChains(repo, previous, next, nextPulls, execute);
  }
  return proof;
}

function updateCheckboxes(body, resultMap) {
  return replaceSection(body, 'Success Criteria', (lines) => lines.map((line) => {
    const match = line.match(/^(\s*-\s+\[)[ xX](\]\s+(SC-\d{2,})\b.*)$/i);
    if (!match) return line;
    const result = resultMap.get(match[3].toUpperCase());
    if (!result) return line;
    const checked = result.result === 'Pass' || result.result === 'N/A' ? 'x' : ' ';
    return match[1] + checked + match[2];
  }));
}

function updateReport(body, contract, resultMap, meta) {
  return replaceSection(body, 'Acceptance Report', (lines) => lines.map((line) => {
    const match = line.match(/^\s*\|\s*(SC-\d{2,})\s*\|/i);
    if (!match) return line;
    const id = match[1].toUpperCase();
    const result = resultMap.get(id);
    if (!result) return line;
    const row = contract.rows.get(id);
    const evidence = evidenceText(result, meta);
    return row.explicitStage
      ? '| ' + id + ' | ' + row.stage + ' | ' + result.result + ' | ' + evidence + ' |'
      : '| ' + id + ' | ' + result.result + ' | ' + evidence + ' |';
  }));
}

// One historical integration PR was incorrectly re-evaluated by a *later,
// unrelated* PR that referenced the Issue. Run-number precedence must not
// suppress the authenticated original-PR Pass. This narrow, immutable
// migration does not weaken the normal newest-Run rule for any other Issue,
// source ref, criterion, result, or attempted deterministic override.
function originalStagingPrRecovery(body, normalized, criterion, currentEvidence, result) {
  const head='91af0907d508224d55e469adfa6442f440b70432';
  const marker='<!-- nession-convergence-batch:v1 branch=staging main='+
    '8352d3abb6f3c73b07db2fed1357566aa17f74b2 lane='+
    'f7e2d008ed497d85554b2aa88801f4d86177f873 head='+head+' -->';
  const currentRef=/\bref ([0-9a-f]{40});/.exec(String(currentEvidence ?? ''))?.[1];
  return normalized.issue===2984 && criterion==='SC-01' &&
    ['pr', 'pre-merge'].includes(normalized.stage) && normalized.target_ref===head &&
    normalized.run_id===42461722784 &&
    normalized.source==='agent-qwen' && result?.result==='Pass' &&
    body.includes(marker) && currentRef!=null && currentRef!==head &&
    /^run [1-9][0-9]*; ref [0-9a-f]{40}; source agent-/.test(currentEvidence);
}

export function applyAcceptanceResultToBody(body, normalized, options = {}) {
  const contract = parseContract(body);
  if (contractDigest(contract) !== normalized.contract_sha256) {
    throw new Error('requirement contract changed after acceptance started; refusing stale result');
  }
  const stage = stageOf(normalized.stage);
  const runId = runIdOf(normalized.run_id);
  if (!Array.isArray(normalized.criteria)) throw new Error('acceptance result criteria must be an array');

  const stageExpected = [...contract.criteria.values()]
    .filter((criterion) => canonicalAcceptanceStage(contract.rows.get(criterion.id).stage) === stage)
    .map((criterion) => criterion.id);
  const expected = Array.isArray(normalized.selected_criteria)
    ? normalized.selected_criteria.map((id) => String(id).trim().toUpperCase())
    : stageExpected;
  if (expected.length === 0) throw new Error('acceptance result selects no criteria');
  if (new Set(expected).size !== expected.length) throw new Error('acceptance result has duplicate selected criteria');
  const deploymentBinding = options.deploymentBinding ?? null;
  const proofSource = String(normalized.source ?? '');
  const proofMethod = /^agent(?:-|$)/.test(proofSource) ? 'agent'
    : proofSource === 'case-runner' ? 'case' : null;
  for (const id of expected) {
    if (!stageExpected.includes(id)) throw new Error('selected criterion ' + id + ' is unknown or belongs to another stage');
    if (contract.plan) {
      const entry = contract.plan.get(id);
      const eligible = proofMethod && (entry?.when === 'deployed'
        ? deploymentProofEligible(entry, {
          environment: deploymentBinding?.environment_id,
          attested: deploymentBinding?.attested === true,
          method: proofMethod,
        })
        : isProofEligible(entry, stage, proofMethod));
      if (!eligible) {
        throw new Error(id + ' selected method does not match authenticated Acceptance Plan proof source ' + proofSource);
      }
    }
  }
  const protectedResult = enforceAgentProofPolicy({
    ...normalized, criteria: normalized.criteria.map(normalizeCriterion),
  }, options.agentProofEvidence, { projection: true });
  const resultMap = new Map();
  for (const raw of protectedResult.criteria) {
    const result = normalizeCriterion(raw);
    if (resultMap.has(result.criterion)) throw new Error('duplicate criterion ' + result.criterion);
    const row = contract.rows.get(result.criterion);
    if (!row) throw new Error('unknown criterion ' + result.criterion);
    if (canonicalAcceptanceStage(row.stage) !== stage) throw new Error(result.criterion + ' belongs to ' + row.stage + ', not requested stage ' + stage);
    if (!expected.includes(result.criterion)) throw new Error('criterion ' + result.criterion + ' was not selected for this partial acceptance result');
    resultMap.set(result.criterion, stage === 'post-merge'
      ? protectIntakeProjection({...contract.criteria.get(result.criterion), ...contract.plan?.get(result.criterion)}, result, normalized.target_ref,
          normalized.intake_receipts?.[result.criterion], options.intakeReadbacks?.[result.criterion])
      : result);
  }
  const missing = expected.filter((id) => !resultMap.has(id));
  if (missing.length) throw new Error('acceptance result is missing criteria: ' + missing.join(', '));

  // The frozen, trusted-main result must carry independent exact-head Web
  // execution proof when a PR criterion requires that integration test.
  // Never allow a model/caller-crafted Pass to skip the normalization barrier.
  for (const [id, result] of resultMap) {
    if (stage === 'pr' && needsChromeRuntimeReceipt(normalized.issue, id) &&
        (result.result === 'N/A' || (result.result === 'Pass' &&
          !validChromeRuntimeReceiptForIssue(normalized.issue, normalized.chrome_runtime_receipt, normalized.target_ref)))) {
      throw new Error(id + ' requires an authenticated exact-head Linux Chrome runtime receipt');
    }
    if (stage === 'pr' && result.result === 'Pass' &&
        requiresWebIntegrationExecution(contract.criteria.get(id), body) &&
        !validWebQualityReceipt(normalized.pr_web_quality_receipt, normalized.target_ref)) {
      throw new Error(id + ' Pass lacks authenticated exact-head Web Quality receipt');
    }
    if (stage === 'pr' && result.result === 'Pass' &&
        requiresExactHeadRustQuality(contract.criteria.get(id)) &&
        !validRustQualityReceipt(normalized.pr_rust_quality_receipt, normalized.target_ref,
          contract.criteria.get(id))) {
      throw new Error(id + ' Pass lacks authenticated exact-head Rust Quality receipt');
    }
  }

  for (const [id] of resultMap) {
    if (stage === 'pr') {
      const oldRef = acceptedPrSourceRef(contract.criteria.get(id), contract.rows.get(id));
      const replacement = options.prSourceReplacement;
      const independentlyReplaced = replacement &&
        JSON.stringify(replacement) === JSON.stringify(normalized.pr_source_replacement) &&
        replacement.issue === normalized.issue &&
        replacement.target_ref === normalized.target_ref &&
        replacement.criteria.includes(id) && replacement.old_sources.includes(oldRef);
      if (oldRef && oldRef !== normalized.target_ref &&
          !independentlyReplaced &&
          !verifiedPrSourceSupersession(normalized.issue, oldRef,
            normalized.target_ref, options.prSourceSupersession)) {
        throw new Error(id + ' accepted PR source ' + oldRef +
          ' cannot be overwritten by unrelated exact head ' + normalized.target_ref +
          '; requires authenticated implementing PR supersession lineage');
      }
    }
    const previous = automatedRunId(contract.rows.get(id).evidence);
    if (previous != null && previous > runId &&
        !originalStagingPrRecovery(body, normalized, id, contract.rows.get(id).evidence, resultMap.get(id))) {
      throw new Error(id + ' has newer acceptance run ' + previous + '; refusing stale run ' + runId);
    }
  }

  let updated = updateCheckboxes(body, resultMap);
  updated = updateReport(updated, contract, resultMap, { ...normalized, run_id: runId });
  const retracted = stage === 'pr' ? [...resultMap.keys()].filter(id =>
    retractsChromeRuntimeRow(normalized.issue, id, contract.rows.get(id)?.evidence,
      normalized.target_ref, normalized.contract_sha256)) : [];
  if (retracted.length) {
    const heading = '## Acceptance Source Recovery History';
    updated += '\n\n' + (updated.includes(heading) ? '' : heading + '\n') +
      retracted.map(id => '- ' + id + ' prior ' + contract.rows.get(id).result +
        ' retracted by source-bound audit #5408 at run ' + runId +
        ' (evidence: ' + escapeCell(contract.rows.get(id).evidence) + ')').join('\n');
  }
  // Preserve the prior accepted SC row verbatim in a separate non-authority
  // history section; current Acceptance Report remains the only active row.
  // Without a trusted same-PR failed-Quality recovery selector, retain the
  // existing ordinary supersession behavior and do not add recovery history.
  const recovery = normalized.pr_quality_recovery;
  if (stage === 'pr' && recovery && Array.isArray(recovery.criteria) &&
      recovery.issue === normalized.issue && recovery.next === normalized.target_ref) {
    const replaced = recovery.criteria.filter(id =>
      resultMap.has(id) &&
      acceptedPrSourceRef(contract.criteria.get(id),contract.rows.get(id)) === recovery.previous);
    if (replaced.length) {
      const heading = '## Acceptance Source Recovery History';
      const marker = 'quality-recovery:'+recovery.previous+':'+normalized.target_ref+
        ':'+runId;
      if (!updated.includes(marker)) {
        const rows = replaced.map(id => {
          const row = contract.rows.get(id);
          return '- '+id+' prior '+row.result+' at '+recovery.previous+
            ' (evidence: '+escapeCell(row.evidence)+'); superseded by '+
            normalized.target_ref+' at acceptance run '+runId;
        });
        updated += '\n\n'+(updated.includes(heading)?'':heading+'\n')+
          '<!-- '+marker+' -->\n'+rows.join('\n');
      }
    }
  }
  // Keep the original SC evidence verbatim in immutable historical context.
  // The NEW active Pass is evaluated at an independent, verified source.
  const separate = options.prSourceReplacement;
  if (stage === 'pr' && separate &&
      JSON.stringify(separate) === JSON.stringify(normalized.pr_source_replacement) &&
      separate.issue === normalized.issue &&
      separate.target_ref === normalized.target_ref) {
    const historical = separate.criteria.filter(id => resultMap.has(id) &&
      separate.old_sources.includes(acceptedPrSourceRef(
        contract.criteria.get(id),contract.rows.get(id))));
    if (historical.length !== separate.criteria.length)
      throw new Error('independent replacement must cover every original accepted PR criterion');
    const heading = '## Acceptance Source Recovery History';
    const marker = 'independent-replacement:'+separate.previous_pr+':'+
      separate.replacement_pr+':'+runId;
    if (!updated.includes(marker)) {
      const rows = historical.map(id => {
        const row=contract.rows.get(id);
        return '- '+id+' historical '+row.result+' at '+
          acceptedPrSourceRef(contract.criteria.get(id),row)+
          ' (evidence: '+escapeCell(row.evidence)+'); independently re-attested by merged PR #'+
          separate.replacement_pr+' at '+normalized.target_ref+' in run '+runId;
      });
      updated += '\n\n'+(updated.includes(heading)?'':heading+'\n')+
        '<!-- '+marker+' -->\n'+rows.join('\n');
    }
  }
  // A green accepted source that the same PR advanced past keeps its prior
  // authenticated row in the same non-authority history section (#4204).
  const advance = normalized.pr_head_advance;
  if (stage === 'pr' && advance && Array.isArray(advance.criteria) &&
      advance.issue === normalized.issue && advance.next === normalized.target_ref) {
    const replaced = advance.criteria.filter(id =>
      resultMap.has(id) &&
      acceptedPrSourceRef(contract.criteria.get(id),contract.rows.get(id)) === advance.previous);
    if (replaced.length) {
      const heading = '## Acceptance Source Recovery History';
      const marker = 'head-advance:'+advance.previous+':'+normalized.target_ref+
        ':'+runId;
      if (!updated.includes(marker)) {
        const rows = replaced.map(id => {
          const row = contract.rows.get(id);
          return '- '+id+' prior '+row.result+' at '+advance.previous+
            ' (evidence: '+escapeCell(row.evidence)+'); superseded by '+
            normalized.target_ref+' at acceptance run '+runId+
            ' after the same implementing PR advanced its head';
        });
        updated += '\n\n'+(updated.includes(heading)?'':heading+'\n')+
          '<!-- '+marker+' -->\n'+rows.join('\n');
      }
    }
  }
  // #4137: restoring the historically disproven #4059 SC-02 to Pending keeps the
  // original invalid Pass row verbatim in the same non-authority history section.
  // The active report becomes Pending; the immutable original evidence is never
  // erased. Scoped to the deterministic source-bound invalidation only.
  if (normalized.issue === 4059 && stage === 'post-merge') {
    const restored = resultMap.get('SC-02');
    const prior = contract.rows.get('SC-02');
    if (restored?.result === 'Pending' && prior &&
        String(prior.result).toLowerCase() === 'pass' &&
        invalidatedConvergenceWriter4059Row(4059, 'SC-02', prior.evidence)) {
      const heading = '## Acceptance Source Recovery History';
      const marker = 'convergence-writer-4059:' + runId;
      if (!updated.includes(marker)) {
        const priorRef = /\bref ([a-f0-9]{40});/i.exec(String(prior.evidence ?? ''))?.[1];
        updated += '\n\n' + (updated.includes(heading) ? '' : heading + '\n') +
          '<!-- ' + marker + ' -->\n' +
          '- SC-02 historical ' + prior.result + ' at ' + (priorRef ?? '(unspecified)') +
          ' (evidence: ' + escapeCell(prior.evidence) + '); invalidated by #4137 ' +
          'operation-level convergence-writer attestation and restored Pending at ' +
          'acceptance run ' + runId;
      }
    }
  }
  return updated;
}

// Only the canonical, currently OPEN Issue can accept a projected result.
// Unknown states are an API/contract error, not a silent success.
function isOpenAcceptanceIssue(issue) {
  const state = String(issue?.state ?? '').toUpperCase();
  if (state === 'OPEN') return true;
  if (state === 'CLOSED') return false;
  throw new Error('unexpected Issue state at Acceptance write boundary: ' + (state || '(missing)'));
}

// Keep the final read adjacent to the sole Issue mutation. This is purposely
// separate from prepare's Open check: verification can outlive Issue closure.
// Reject body drift too; gh issue edit replaces the WHOLE body, not just SC rows.
function commitOpenAcceptanceIssue(initial, readCurrent, write) {
  if (!isOpenAcceptanceIssue(initial)) return false;
  const current = readCurrent();
  if (!isOpenAcceptanceIssue(current)) return false;
  if (current.number !== initial.number || current.body !== initial.body) {
    throw new Error('Issue changed during Acceptance verification; refusing stale body overwrite');
  }
  write();
  return true;
}

function fetchIssue(issueNumber) {
  if (!Number.isSafeInteger(Number(issueNumber)) || Number(issueNumber) <= 0) throw new Error('issue number must be a positive integer');
  const repo = process.env.GITHUB_REPOSITORY;
  if (!repo) throw new Error('GITHUB_REPOSITORY is required');
  const raw = execFileSync(
    'gh',
    ['issue', 'view', String(issueNumber), '--repo', repo, '--json', 'number,title,body,state,url,labels,createdAt'],
    { encoding: 'utf8', env: process.env }
  );
  return JSON.parse(raw);
}

// Preparation gathers a full evidence inventory for the evaluator.
// Projection and closure re-read only their registered proof bindings.
const ACCEPTANCE_EVIDENCE_LIMITS = Object.freeze({
  provider_timeout_ms: 300000,
  overall_budget_ms: 900000,
  max_concurrency: 3,
});

function readIndependentAgentEvidence(query, requestJson, requestText) {
  const policy = agentProofPolicy(query.issue_number);
  const bindingIds = new Set(Object.values(policy.criteria)
    .filter(rule => rule.stage === query.stage)
    .flatMap(rule => rule.bindings));
  const reader = createTrustedReadContext({requestJson, requestText});
  return readPinnedCiActionBindings(query, reader, bindingIds);
}

// Single canonical evidence collection entrypoint for prepareCommand (#4859).
// Collects normalized facts through the trusted-main registry using one shared
// request-local reader, then derives read-only legacy compatibility views
// without SC-wording gating or duplicate generic GitHub API reads.
export async function populateCanonicalEvidence(context, options = {}) {
  const targetSha = String(context?.target_ref ?? '').trim();
  const hasCriteria = (context?.criteria?.length ?? 0) > 0;
  const hasManifest = Boolean(context?.source_manifest);
  if (!FULL_SHA_PATTERN.test(targetSha) || (!hasCriteria && !hasManifest)) {
    return context;
  }
  const repo = options.repository || process.env.GITHUB_REPOSITORY || 'BestNathan/nession';
  const issueNum = Number(context.issue?.number);
  const query = {
    repository: repo,
    target_sha: targetSha.toLowerCase(),
    stage: context.stage,
    ...(Number.isSafeInteger(issueNum) && issueNum > 0 ? { issue_number: issueNum } : {}),
    ...(context.deployment ? { environment: String(context.deployment) } : {}),
  };
  const visualTriad = context.stage === 'pr' &&
    (context.criteria ?? []).some(requiresPrVisualEvidenceCriterion);
  const workspaceRoot = String(process.env.GITHUB_WORKSPACE ?? '').trim();
  const workspace = workspaceRoot ? path.join(workspaceRoot, 'workspace') : null;
  const metricsRoot = workspaceRoot ? path.join(workspaceRoot, 'provider-metrics') : null;
  const { collection, legacyPrViews, legacyCiEvidence } = await collectCanonicalEvidence(query, {
    requestJson: githubGet,
    requestText: githubJobLog,
    issueBody: context.issue?.body ?? null,
    issue: context.issue ?? null,
    workspace,
    metricsRoot,
    sourceManifest: context.source_manifest ?? null,
    acceptanceSources: context.acceptance_sources ?? null,
    visualTriad,
    limits: ACCEPTANCE_EVIDENCE_LIMITS,
    ...options,
  });
  context.evidence_collection = collection;
  context.ci_evidence = legacyCiEvidence;
  if (context.stage === 'pr') {
    context.pr_required_quality = legacyPrViews.pr_required_quality;
    context.pr_required_quality_exposed = true;
    context.pr_web_quality = legacyPrViews.pr_web_quality;
    context.pr_tooling_quality = legacyPrViews.pr_tooling_quality;
    context.pr_rust_quality = legacyPrViews.pr_rust_quality;
    context.pr_ci_triad = legacyPrViews.pr_ci_triad;
    if (legacyPrViews.pr_pages_migration) {
      context.pr_pages_migration = legacyPrViews.pr_pages_migration;
    }
    if (visualTriad && context.pr_ci_triad?.status === 'pass' &&
        context.pr_ci_triad?.receipt?.variant === 'visual' &&
        validPrCiTriadReceipt(context.pr_ci_triad.receipt, context.target_ref)) {
      // Trusted-main verifier, never model/PR code, supplies these five
      // GitHub-bound Quality + browser evidence receipts to the Agent.
      context.ci_evidence = {
        kind: 'verified_pr_visual_ci_v1',
        target_sha: context.target_ref,
        receipt: context.pr_ci_triad.receipt,
      };
    }
  }
  return context;
}

async function prepareCommand(issueNumber, stage, targetRef, outFile, deployment, ciEvidenceFile) {
  const issue = fetchIssue(issueNumber);
  if (String(issue.state).toUpperCase() !== 'OPEN') throw new Error('requirement #' + issueNumber + ' is not open');
  if (!isAcceptanceIssue(issue)) throw new Error('issue #' + issueNumber + ' must be labeled bug or requirement');

  // Older workflow definitions (GitHub re-runs preserve them) still pass a
  // collector-produced ci-evidence path. It is deliberately accepted but NOT
  // read: #4892 retired that parallel collection path. Providers re-read the
  // authenticated sources for the same exact target and reproduce any
  // historical binding from the data ledger.
  if (ciEvidenceFile && ciEvidenceFile !== '-') {
    console.log('ignoring legacy ci-evidence file; provider collection is authoritative: ' +
      String(ciEvidenceFile).slice(0, 256));
  }
  const ciEvidence = null;
  const replacementCommentId = process.env.ACCEPTANCE_REPLACEMENT_COMMENT_ID || '';
  if (replacementCommentId && (stage !== 'pr' ||
      process.env.DETERMINISTIC_RESULT_JSON))
    throw new Error('independent PR replacement requires real PR-stage Agent evidence');
  const replacement = replacementCommentId
    ? liveIndependentReplacement(issue,targetRef,replacementCommentId) : null;
  if (replacementCommentId && !replacement)
    throw new Error('independent PR replacement lacks current Owner/PR/merge proof');
  const deploymentBinding = resolveDeployedAgentBinding(stage, deployment, targetRef);
  let context = buildAcceptanceContext(issue, stage, {
    targetRef,
    deployment,
    deploymentBinding,
    ciEvidence,
    method: 'agent',
    // Only a LIVE PR Agent evaluation skips previously source-accepted SCs.
    // Historical Case/CI readback must still see those original criteria.
    skipAcceptedPrCriteria: !replacement,
    skipAcceptedMergedCriteria: !process.env.DETERMINISTIC_RESULT_JSON,
    runId: process.env.ACCEPTANCE_RUN_ID ?? process.env.GITHUB_RUN_ID,
  });
  context = await recoverFailedQualityPrCriteriaAsync(issue, context);
  // A green accepted source whose SAME PR advanced is re-evaluated at the
  // merged head; the updater re-attests the lineage before projecting (#4204).
  context = await recoverAdvancedGreenPrCriteriaAsync(issue, context);
  if (replacement) {
    const selected = context.criteria.map(x=>x.criterion).sort();
    if (JSON.stringify(selected) !== JSON.stringify(replacement.criteria))
      throw new Error('independent replacement must re-evaluate every historical PR SC');
    context.pr_source_replacement = replacement;
  }
  await populateCanonicalEvidence(context);
  if (replacement && (context.pr_required_quality?.status !== 'pass' ||
      !validPrRequiredQualityReceipt(context.pr_required_quality.receipt,
        replacement.target_ref)))
    throw new Error('independent replacement lacks exact-head required Quality');
  fs.writeFileSync(outFile, JSON.stringify(context, null, 2) + '\n');
  console.log('prepared ' + context.criteria.length + ' ' + context.stage + ' criteria for requirement #' + issueNumber);
  if (context.evidence_collection) {
    console.log(formatCollectionDiagnostics(context.evidence_collection));
  }
}

async function normalizeCommand(contextFile, rawFile, outFile, source) {
  const context = JSON.parse(fs.readFileSync(contextFile, 'utf8'));
  const raw = JSON.parse(fs.readFileSync(rawFile, 'utf8'));
  const normalized = verified4342HistoryCriterion(context,
    verified4342DownstreamCriterion(context,
      verified4342AuditCriterion(context,
      verifiedIssueAudit3843Criterion(context, verifiedIssueAuditCriterion(
        context, normalizeAcceptanceResult(context, raw, source))))));
  // The trusted normalizer—not the model—decides whether a claimed live
  // failed-Full publication has authenticated source/Store/Bug receipts.
  const gated = enforceNativeConvergenceAdmission4477(context,
    enforceConvergenceWriter4059(context,
    enforcePrRequiredQuality(context,
      enforceLiveFullFailure(context,
        enforcePrRustQuality(context, enforcePrWebQuality(context,
          enforcePrCiTriad(context, normalized)))))));
  // Trusted prepare-time source lineage is retained only as a locator;
  // the Issue writer re-authenticates it from independent GitHub REST.
  const frozen = {
    ...enforceChromeRuntimeProof(context, enforceAdmissionIntakeProof(context, gated)),
    ...(context.pr_quality_recovery
      ? {pr_quality_recovery: context.pr_quality_recovery} : {}),
    ...(context.pr_head_advance
      ? {pr_head_advance: context.pr_head_advance} : {}),
    ...(context.pr_source_replacement
      ? {pr_source_replacement: context.pr_source_replacement} : {}),
  };
  const qualified = await qualifyQualityLifecycleResult(frozen, target=>readQualityLifecycle(target,githubGet));
  fs.writeFileSync(outFile, JSON.stringify(enforceAgentProofPolicy(qualified, context.evidence_collection), null, 2) + '\n');
}

function isSupersededRunError(error) {
  return error instanceof Error && /^SC-\d{2,} has newer acceptance run \d+; refusing stale run \d+$/.test(error.message);
}

// Legitimate zero-pending runs never project SC updates, but they must still
// prove exact-attempt contract/plan integrity before invoking the canonical
// close guard. Absent/invalid plans, stale digests, non-empty/forged payloads,
// and stages with remaining unaccepted agent criteria fail closed.
export function verifyZeroPendingResult(issue, normalized) {
  if (!issue || typeof issue !== 'object') throw new Error('issue is required for zero-pending reconciliation');
  if (!isOpenAcceptanceIssue(issue)) {
    return { action: 'skip', reason: 'requirement #' + issue.number + ' is closed; skipping stale zero-pending reconciliation' };
  }
  if (!isAcceptanceIssue(issue)) {
    throw new Error('issue #' + issue.number + ' must be labeled bug or requirement');
  }
  if (!normalized || typeof normalized !== 'object') {
    throw new Error('zero-pending acceptance result must be an object');
  }
  if (Number(normalized.issue) !== Number(issue.number)) {
    throw new Error('result targets issue #' + normalized.issue + ', not #' + issue.number);
  }
  const stage = stageOf(normalized.stage);
  const runId = runIdOf(normalized.run_id);
  if (String(normalized.source ?? '') !== 'no-criteria') {
    throw new Error('zero-pending reconciliation requires source=no-criteria');
  }
  if (!Array.isArray(normalized.selected_criteria) || normalized.selected_criteria.length !== 0) {
    throw new Error('zero-pending reconciliation requires empty selected_criteria');
  }
  if (!Array.isArray(normalized.criteria) || normalized.criteria.length !== 0) {
    throw new Error('zero-pending reconciliation requires empty criteria');
  }
  const contract = parseContract(issue.body);
  if (!contract.plan) {
    throw new Error('zero-pending reconciliation requires an explicit Acceptance Plan');
  }
  if (contract.criteria.size === 0) {
    throw new Error('zero-pending reconciliation requires at least one Success Criterion');
  }
  const digest = contractDigest(contract);
  if (digest !== normalized.contract_sha256) {
    throw new Error('requirement contract changed after acceptance started; refusing stale zero-pending reconciliation');
  }
  const unacceptedInStage = [...contract.criteria.values()]
    .filter((criterion) => canonicalAcceptanceStage(contract.rows.get(criterion.id).stage) === stage)
    .filter((criterion) => {
      const entry = contract.plan.get(criterion.id);
      if (!entry || entry.when === 'deployed') return false;
      return isProofEligible(entry, stage, 'agent');
    })
    .filter((criterion) => !acceptedPrSourceRef(criterion, contract.rows.get(criterion.id)));
  if (unacceptedInStage.length > 0) {
    throw new Error(
      'zero-pending reconciliation rejected: stage ' + stage + ' still has unaccepted criteria: ' +
      unacceptedInStage.map((criterion) => criterion.id).join(', ')
    );
  }
  return {
    action: 'reconcile',
    issue: Number(issue.number),
    stage,
    run_id: runId,
    contract_sha256: digest,
  };
}

function verifyZeroPendingCommand(issueNumber, resultFile) {
  const issue = fetchIssue(issueNumber);
  const candidate = JSON.parse(fs.readFileSync(resultFile, 'utf8'));
  const verdict = verifyZeroPendingResult(issue, candidate);
  console.log(
    verdict.action === 'skip'
      ? verdict.reason
      : 'verified zero-pending Acceptance result for #' + verdict.issue +
        ' stage=' + verdict.stage + ' run=' + verdict.run_id + '; proceeding to close-guard reconciliation'
  );
  return verdict;
}

export async function qualifyIndependentAgentClosure(repository, issue, {
  requestJson = githubGet, requestText = githubJobLog,
} = {}) {
  const policy = agentProofPolicy(issue.number);
  if (!policy) return {qualified: true};
  const contract = parseContract(issue.body);
  const candidate = { issue: issue.number, contract_sha256: contractDigest(contract) };
  const collections = new Map();
  for (const [id, rule] of Object.entries(policy.criteria)) {
    const row = contract.rows.get(id);
    const marker = /^run [1-9]\d*; ref ([a-f0-9]{40}); source agent(?:-[a-z0-9-]+)?; verified-proof: ([a-f0-9]{64});/.exec(row?.evidence ?? '');
    if (row?.result !== 'Pass' || !marker || candidate.contract_sha256 !== policy.contract ||
        repository !== policy.repository || planStageForProof(contract, id) !== rule.stage)
      return {qualified: false, reason: id + ' lacks a current independent proof bundle'};
    const [, target_ref, expected] = marker;
    const key = rule.stage + ':' + target_ref;
    if (!collections.has(key)) {
      const collection = await readIndependentAgentEvidence({
        repository, issue_number: issue.number, target_sha: target_ref, stage: rule.stage,
      }, requestJson, requestText);
      collections.set(key, collection);
    }
    const evidence = collections.get(key);
    if (agentProofDigest({...candidate, target_ref, stage: rule.stage}, id, evidence) !== expected) {
      const failures = evidence.errors.filter(error =>
        rule.bindings.some(binding => error.startsWith(binding + ':')));
      const detail = failures.length ? ': ' + failures.join(' | ').slice(0, 500) : '';
      return {qualified: false, reason: id + ' independent proof could not be re-authenticated' + detail};
    }
  }
  return {qualified: true};
}

function planStageForProof(contract, id) {
  const entry = contract.plan?.get(id);
  const stage = canonicalAcceptanceStage(contract.rows.get(id)?.stage);
  return isProofEligible(entry, stage, 'agent') ? stage : null;
}

async function applyCommand(issueNumber, resultFile) {
  const issue = fetchIssue(issueNumber);
  // A prepared Acceptance result is not authority to rewrite an Issue that
  // the native lifecycle has already closed while this Run was in flight.
  if (!isOpenAcceptanceIssue(issue)) {
    console.log('requirement #' + issueNumber + ' is closed; skipping stale Acceptance update');
    return;
  }
  if (!isAcceptanceIssue(issue)) throw new Error('issue #' + issueNumber + ' must be labeled bug or requirement');
  const candidate = JSON.parse(fs.readFileSync(resultFile, 'utf8'));
  if (Number(candidate.issue) !== Number(issueNumber)) throw new Error('result targets issue #' + candidate.issue + ', not #' + issueNumber);
  let normalized = await qualifyQualityLifecycleResult(candidate, target=>readQualityLifecycle(target,githubGet));
  const policy = agentProofPolicy(issueNumber);
  let agentProofEvidence;
  if (policy && normalized.criteria?.some(item =>
      policy.criteria[item.criterion] && item.result === 'Pass' &&
      item.evidence?.some?.(entry => entry.type === 'verified-proof')) &&
      FULL_SHA_PATTERN.test(normalized.target_ref ?? '')) {
    agentProofEvidence = await readIndependentAgentEvidence({
      repository: process.env.GITHUB_REPOSITORY, issue_number: issueNumber,
      target_sha: normalized.target_ref, stage: stageOf(normalized.stage),
    }, githubGet, githubJobLog);
    console.log('Independent proof readback verified ' + agentProofEvidence.evidence.length +
      ' binding(s), ' + agentProofEvidence.errors.length + ' read error(s)');
  }
  normalized = enforceAgentProofPolicy({
    ...normalized, criteria: normalized.criteria.map(normalizeCriterion),
  }, agentProofEvidence, {projection: true});
  if (!mayProjectConvergenceWriter4059(normalized))
    throw new Error('Convergence workflow-writer Pass lacks authenticated operation-level proof (#4137)');
  if (!mayProjectNativeConvergenceAdmission4477(normalized))
    throw new Error('Native convergence admission Pass lacks authenticated operation-level proof (#4477)');
  if (stageOf(normalized.stage) === 'pr' && (normalized.criteria ?? []).some(item =>
      item.result === 'Pass' && needsChromeRuntimeReceipt(normalized.issue, item.criterion))) {
    const verification = await populateCanonicalEvidence({
      stage: 'pr', target_ref: normalized.target_ref, issue: { number: normalized.issue },
      criteria: normalized.criteria,
    });
    const observed = chromeRuntimeReceipt(verification);
    if (!observed || JSON.stringify(observed) !== JSON.stringify(normalized.chrome_runtime_receipt))
      throw new Error('PR Acceptance Pass lacks independently authenticated Linux Chrome execution');
  }
  // A downloadable normalized result is not permission to project Pass. The
  // trusted Issue writer MUST independently re-read the latest exact-run
  // Quality status and compare its identity with the prepare-time receipt.
  // A rerun/new attempt invalidates the old normalization (#4146).
  if (stageOf(normalized.stage) === 'pr' &&
      (normalized.criteria ?? []).some(item => item.result === 'Pass')) {
    const actual = await collectPrRequiredQualityAsync(normalized.target_ref, githubGet);
    const claimed = normalized.pr_required_quality_receipt;
    if (actual.status !== 'pass' ||
        !validPrRequiredQualityReceipt(claimed, normalized.target_ref) ||
        !validPrRequiredQualityReceipt(actual.receipt, normalized.target_ref) ||
        claimed.run_id !== actual.receipt.run_id ||
        claimed.run_attempt !== actual.receipt.run_attempt ||
        claimed.scope_job_id !== actual.receipt.scope_job_id ||
        claimed.web_check_job_id !== actual.receipt.web_check_job_id ||
        claimed.plan_digest !== actual.receipt.plan_digest ||
        claimed.verifier_job_id !== actual.receipt.verifier_job_id ||
        JSON.stringify(claimed.job_outcomes) !== JSON.stringify(actual.receipt.job_outcomes)) {
      throw new Error('PR Acceptance Pass lacks current independent exact-HEAD required Quality qualification');
    }
  }
  // An old accepted source can be re-evaluated only after independent proof
  // that its Quality failed and a SAME-PR descendant now passes Quality.
  // Never trust a prepared Artifact's claimed recovery selector by itself.
  if (normalized.pr_quality_recovery) {
    const recovery = normalized.pr_quality_recovery;
    const readback = await liveFailedPrQualityRecoveryAsync(issueNumber,
      recovery.previous, normalized.target_ref);
    if (!readback || readback.pr_number !== recovery.pr_number ||
        recovery.next !== normalized.target_ref ||
        recovery.issue !== issueNumber ||
        !Array.isArray(recovery.criteria) ||
        recovery.criteria.length === 0 || recovery.criteria.length > 16 ||
        recovery.criteria.some(id => !normalized.selected_criteria.includes(id)) ||
        recovery.qualified_quality_run_id !== readback.qualified_quality_run_id ||
        recovery.qualified_quality_attempt !== readback.qualified_quality_attempt) {
      throw new Error('PR Quality recovery lacks current authenticated same-PR source lineage');
    }
  }
  // The same implementing PR may advance a green accepted source to its merged
  // head. Re-attest same-PR ancestry and exact-HEAD Quality; never trust the
  // prepared Artifact's claimed advance by itself (#4204).
  if (normalized.pr_head_advance) {
    const advance = normalized.pr_head_advance;
    const readback = await liveSamePrHeadAdvanceAsync(issueNumber,
      advance.previous, normalized.target_ref);
    if (!readback || readback.pr_number !== advance.pr_number ||
        advance.next !== normalized.target_ref ||
        advance.issue !== issueNumber ||
        !Array.isArray(advance.criteria) ||
        advance.criteria.length === 0 || advance.criteria.length > 16 ||
        advance.criteria.some(id => !normalized.selected_criteria.includes(id)) ||
        advance.qualified_quality_run_id !== readback.qualified_quality_run_id ||
        advance.qualified_quality_attempt !== readback.qualified_quality_attempt) {
      throw new Error('PR head advance lacks current authenticated same-PR green Quality lineage');
    }
  }
  let replacementReadback = null;
  if (normalized.pr_source_replacement) {
    // An authenticated, already projected same Run is a no-op. Replayed
    // delivery never consumes the historical one-shot replacement again.
    const prior = normalized.pr_source_replacement;
    const marker = 'independent-replacement:'+prior.previous_pr+':'+
      prior.replacement_pr+':'+normalized.run_id;
    const report = parseAcceptanceReport(extractSection(issue.body,'Acceptance Report'));
    if (issue.body.includes('<!-- '+marker+' -->') &&
        normalized.selected_criteria?.every(id =>
          new RegExp('^run '+normalized.run_id+'; ref '+normalized.target_ref+
            '; source agent(?:-[a-z0-9-]+)?;','i').test(
              String(report.rows.get(id)?.evidence || '')))) {
      console.log('replacement Acceptance '+normalized.run_id+' already projected; no-op');
      return;
    }
    replacementReadback = liveIndependentReplacement(issue,normalized.target_ref,
      normalized.pr_source_replacement.comment_id);
    if (!replacementReadback ||
        JSON.stringify(replacementReadback) !==
          JSON.stringify(normalized.pr_source_replacement) ||
        normalized.source === 'deterministic-caller')
      throw new Error('replacement Acceptance result lacks independent current Owner/PR/source attestation');
  }
  // Concurrent Acceptance runs may finish out of order. Never project older
  // evidence over a newer run, but treat the superseded updater as a no-op.
  // All other contract, provenance and result validation errors still fail.
  const intakeReadbacks = {};
  if (stageOf(normalized.stage) === 'post-merge') {
    const intakeContract = parseContract(issue.body);
    for (const id of normalized.selected_criteria ?? normalized.criteria.map(c=>c.criterion)) {
      const criterion = {...intakeContract.criteria.get(id), ...intakeContract.plan?.get(id)};
      const predicate = intakePredicate(criterion);
      const receipt = normalized.intake_receipts?.[id];
      if (!eligibleIntakeReceipt(receipt,normalized.target_ref,predicate,criterion)) continue;
      try {
        const read = predicate === 'full-intake-admission-replay' ? readClassifierReplay : readFullFailureIntake;
        intakeReadbacks[id] = await read(receipt.repository, normalized.target_ref,
          receipt.consumer_run_id, receipt.consumer_run_attempt, {getJson:githubGet,getText:githubJobLog});
      } catch (error) {
        console.log(id+' Intake readback unavailable; criterion remains Pending: '+error.message);
      }
    }
  }
  let updated;
  try {
    const conflicts = [...new Set(priorAcceptedPrRefs(issue.body, normalized))];
    // One explicit source lineage proof may authorize multiple SCs anchored
    // to the same prior head; multiple predecessors are ambiguous and rejected.
    const proof = !replacementReadback && conflicts.length === 1
      ? livePrSourceSupersession(issueNumber, conflicts[0], normalized.target_ref)
      : null;
    const deploymentBinding = resolveDeployedAgentBinding(
      normalized.stage, normalized.deployment, normalized.target_ref);
    updated = applyAcceptanceResultToBody(issue.body, normalized,
      { prSourceSupersession: proof,
        prSourceReplacement: replacementReadback, intakeReadbacks, agentProofEvidence,
        deploymentBinding });
  } catch (error) {
    if (isSupersededRunError(error)) {
      console.log('superseded acceptance run ' + normalized.run_id + ' for requirement #' + issueNumber + '; newer Issue evidence preserved');
      return;
    }
    throw error;
  }
  if (updated === issue.body) {
    console.log('requirement #' + issueNumber + ' already matches acceptance run ' + normalized.run_id);
    return;
  }
  // Quality/source readback may take minutes. Re-fetch at the LAST write
  // boundary: a successful closed-Issue reconciliation supersedes this pending
  // Run. A changed body also cannot be replaced by a stale whole-body edit.
  const applied = commitOpenAcceptanceIssue(issue,
    () => fetchIssue(issueNumber),
    () => execFileSync(
      'gh',
      ['issue', 'edit', String(issueNumber), '--repo', process.env.GITHUB_REPOSITORY, '--body-file', '-'],
      { input: updated, encoding: 'utf8', env: process.env }
    ));
  if (!applied) {
    console.log('requirement #' + issueNumber + ' closed during Acceptance verification; no Issue edit');
    return;
  }
  const counts = normalized.criteria.reduce((acc, item) => {
    acc[item.result] = (acc[item.result] ?? 0) + 1;
    return acc;
  }, {});
  console.log('updated requirement #' + issueNumber + ': ' + JSON.stringify(counts));
}

function fixtureBody() {
  return [
    '## Requirements: fixture',
    '',
    'Keep this paragraph exactly.',
    '',
    '### Success Criteria',
    '',
    '- [ ] SC-01 deterministic update works',
    '- [ ] SC-02 failing acceptance stays unchecked',
    '',
    '## Acceptance Report',
    '',
    '| Criterion | Stage | Result | Evidence |',
    '|---|---|---|---|',
    '| SC-01 | staging | Pending | implementation pending |',
    '| SC-02 | post-merge | Pending | requires production deployment; verify after release |',
    '',
    '## Product alignment',
    '',
    '- [x] aligned',
    '',
    '---',
    '**Status:** Approved',
  ].join('\n');
}

function selfTestClosedIssueGuard() {
  const open = { number: 4297, state: 'OPEN', body: 'accepted evidence' };
  const closed = { ...open, state: 'CLOSED' };
  assert.equal(isOpenAcceptanceIssue(open), true);
  assert.equal(isOpenAcceptanceIssue(closed), false);
  assert.throws(() => isOpenAcceptanceIssue({ ...open, state: 'UNKNOWN' }),
    /unexpected Issue state/);
  let reads = 0;
  let writes = 0;
  const readOpen = () => { reads++; return open; };
  const write = () => { writes++; };
  assert.equal(commitOpenAcceptanceIssue(closed, readOpen, write), false,
    'a closed Issue at entry must not even re-read or write');
  assert.equal(reads, 0);
  assert.equal(writes, 0);
  assert.equal(commitOpenAcceptanceIssue(open, () => {
    reads++;
    return closed;
  }, write), false, 'closure during source verification must not write');
  assert.equal(writes, 0);
  assert.throws(() => commitOpenAcceptanceIssue(open, () =>
    ({ ...open, body: 'newer SC evidence' }), write),
  /refusing stale body overwrite/, 'concurrent report updates must not be overwritten');
  assert.equal(writes, 0);
  assert.throws(() => commitOpenAcceptanceIssue(open, () =>
    ({ ...open, number: 4241 }), write),
  /refusing stale body overwrite/, 'an unrelated Issue snapshot must never authorize an edit');
  assert.equal(writes, 0);
  assert.equal(commitOpenAcceptanceIssue(open, readOpen, write), true,
    'an unchanged open Issue must still use the native updater');
  assert.equal(writes, 1);
  assert.equal(commitOpenAcceptanceIssue(closed, readOpen, write), false,
    'late replay after closure remains a no-op');
  assert.equal(writes, 1);
}

async function selfTest() {
  selfTestIndependentAgentProof();
  const guardedBody = fixtureBody().replaceAll('SC-02', 'SC-03').replaceAll('staging', 'post-merge');
  const guardedIssue = {number: 5383, body: guardedBody};
  const guarded = buildAcceptanceContext(guardedIssue, 'post-merge', {
    targetRef: '1'.repeat(40), runId: 49855481301,
  });
  const claims = normalizeAcceptanceResult(guarded, {criteria: guarded.criteria.map(({criterion}) => ({
    criterion, result: 'Pass', evidence: [{type: 'workflow', value: 'successful adjacent CI'}],
  }))}, 'agent-qwen');
  const guardedProjection = applyAcceptanceResultToBody(guardedBody, claims);
  assert.doesNotMatch(guardedProjection, /- \[x\] SC-/);
  assert.doesNotMatch(guardedProjection, /\| Pass \|/);
  const claimedClose = {...guardedIssue, body: guardedBody.replaceAll('Pending', 'Pass')
    .replaceAll('- [ ] SC-', '- [x] SC-')};
  const guardedClosure = await qualifyIndependentAgentClosure('BestNathan/nession', claimedClose, {
    requestJson: () => assert.fail('unbound rows must be denied before network readback'),
  });
  assert.equal(guardedClosure.qualified, false);

  const { query: chromeQuery, fact: chromeFact } = await selfTestChromeCanary();
  const chromeSummary = buildEvidenceModelSummary({ query: chromeQuery, evidence: [chromeFact] });
  assert.deepEqual(chromeSummary.facts[0].facts.receipt, chromeFact.payload.receipt);
  assert.equal(chromeSummary.facts[0].establishes_sc_verdict, false);
  const { query: extensionQuery, fact: extensionFact } = await selfTestChromeNativeExtension();
  const extensionCollection = {query:extensionQuery,evidence:[extensionFact]};
  const extensionSummary = buildEvidenceModelSummary(extensionCollection);
  assert.deepEqual(extensionSummary.facts[0].facts.receipt, extensionFact.payload.receipt);
  assert.equal(extensionSummary.facts[0].establishes_sc_verdict, false);
  const extensionContext = {issue:{number:5308},target_ref:extensionQuery.target_sha,
    evidence_collection:extensionCollection,criteria:[{criterion:'SC-01'}]};
  const extensionResult = {stage:'pr',issue:5308,target_ref:extensionQuery.target_sha,
    criteria:[{criterion:'SC-01',result:'Pass'}]};
  assert.equal(enforceChromeRuntimeProof(extensionContext,extensionResult).criteria[0].result,'Pass');
  assert.equal(enforceChromeRuntimeProof({...extensionContext,evidence_collection:null},extensionResult).criteria[0].result,'Pending');
  assert.equal(enforceChromeRuntimeProof({...extensionContext,target_ref:chromeQuery.target_sha},extensionResult).criteria[0].result,'Pending');
  assert.equal(validChromeRuntimeReceiptForIssue(5308,chromeFact.payload.receipt,chromeQuery.target_sha),false);

  const unauthorizedChromeFacts = buildEvidenceModelSummary({
    query: chromeQuery,
    evidence: [
      { ...chromeFact, authoritative: false },
      { ...chromeFact, payload: { ...chromeFact.payload,
        receipt: { ...chromeFact.payload.receipt, candidate: 'd'.repeat(40) } } },
    ],
  });
  assert.ok(unauthorizedChromeFacts.facts.every(entry => !entry.facts.receipt));
  await selfTestFullFailureIntakeProof();
  // Exercise the actual projector and closure gate, not just the predicate.
  const intakeSha = '5758f9340517b1c91e4e77f650dd5e8707a7af06';
  const intakeBody = fixtureBody()
    .replace('failing acceptance stays unchecked', 'Downstream failure intake distinguishes admission-only failure/no candidate artifact from test assertion failures')
    .replace('- [ ] SC-01 deterministic update works', '- [x] SC-01 deterministic update works')
    .replace('| SC-01 | staging | Pending | implementation pending |', '| SC-01 | staging | Pass | run 99; ref abc123; source agent; fixture passed |');
  const intakeContext = buildAcceptanceContext({number: 4042, body: intakeBody}, 'post-merge',
    {targetRef: intakeSha, runId: 46607729947});
  const forgedIntake = normalizeAcceptanceResult(intakeContext, {criteria:[{criterion:'SC-02',result:'Pass',
    summary:'unrelated green publisher', evidence:[{type:'workflow',value:'run 46599044465 success; intake 46607686845 skipped'}]}]}, 'agent-qwen');
  const projectedIntake = applyAcceptanceResultToBody(intakeBody, forgedIntake);
  assert.match(projectedIntake, /SC-02 [|] post-merge [|] Pending [|]/);
  assert.match(projectedIntake, /SC-01 [|] staging [|] Pass [|] run 99/);
  assert.match(projectedIntake, /missing authenticated live admission-only Intake classification/);
  assert.equal(validateRequirementBody(projectedIntake, {mode:'closure'}).ok, false);
  assert.equal(enforceAdmissionIntakeProof(intakeContext, forgedIntake).criteria[0].result, 'Pending');

  selfTestClosedIssueGuard();
  assert.equal(selfTestPrCiTriad(), true);
  // #4231: the aggregate Quality receipt is visible to the model only for an
  // explicitly activated PR criterion; unactivated/staging views omit it.
  const aggregateView = {
    stage: 'pr',
    pr_required_quality: { status: 'pass', receipt: { kind: 'pr_required_quality_v1' } },
    pr_required_quality_exposed: true,
    criteria: [],
    requirement_body: '',
  };
  assert.equal(acceptanceModelView(aggregateView).pr_required_quality?.status, 'pass');
  assert.equal(acceptanceModelView({
    ...aggregateView, pr_required_quality_exposed: false }).pr_required_quality, null);
  assert.equal(acceptanceModelView({
    ...aggregateView, stage: 'staging' }).pr_required_quality, null);
  // Both issue kinds use the same trusted Acceptance context/projector.
  // Discussions without an eligible label remain out of scope.
  for (const labels of [['bug'], [{ name: 'bug' }], ['requirement'], [{ name: 'requirement' }]]) {
    assert.equal(isAcceptanceIssue({ labels }), true);
  }
  for (const labels of [[], ['ci'], ['test', 'documentation']]) {
    assert.equal(isAcceptanceIssue({ labels }), false);
  }
  const issue = { number: 1360, title: 'Requirement: fixture', url: 'https://example.test/1360', body: fixtureBody() };
  const staging = buildAcceptanceContext(issue, 'staging', {
    targetRef: 'abc123',
    deployment: 'staging',
    runId: 100,
    ciEvidence: {
      schema_version: 1,
      kind: 'acceptance_ci_evidence',
      target_sha: 'abc123',
      direct_runs: [{ id: 42, name: 'E2E Tests', status: 'completed', conclusion: 'success', head_sha: 'abc123' }],
      pull_requests: [],
    },
  });
  assert.deepEqual(staging.criteria.map((item) => item.criterion), ['SC-01']);
  assert.equal(staging.ci_evidence.target_sha, 'abc123');
  assert.equal(staging.ci_evidence.direct_runs[0].id, 42);
  const pass = normalizeAcceptanceResult(staging, {
    criteria: [{
      criterion: 'SC-01',
      result: 'pass',
      evidence: [{ type: 'test', value: 'node scripts/acceptance-executor.mjs self-test' }],
      summary: 'fixture passed',
    }],
  }, 'deterministic');
  const passedBody = applyAcceptanceResultToBody(issue.body, pass);
  assert.match(passedBody, /- \[x\] SC-01 deterministic update works/);
  assert.match(passedBody, /\| SC-01 \| staging \| Pass \| run 100; ref abc123;/);
  assert.match(passedBody, /Keep this paragraph exactly\./);
  assert.equal(validateRequirementBody(passedBody, { mode: 'merge' }).ok, true);

  // #4137: a trusted post-merge replay restores the disproven #4059 SC-02 to
  // Pending and preserves the original invalid Pass row verbatim in history.
  const mainSha4059 = 'a'.repeat(40);
  const invalidSc02 = 'run 44678335169; ref ' + mainSha4059 + '; source agent-qwen; ' +
    'workflow: Convergence run 44678377431 conclusion=success';
  const body4059 = [
    '## Success Criteria',
    '- [x] SC-01 deterministic policy fixture',
    '- [x] SC-02 real source-bound Convergence run',
    '- [x] SC-03 no weakened auto-merge',
    '',
    '## Acceptance Plan',
    '```yaml', 'acceptance:', '  SC-01:', '    when: pr', '    method: agent',
    '  SC-02:', '    when: merged', '    branch: main', '    method: agent',
    '  SC-03:', '    when: pr', '    method: agent', '```', '',
    '## Acceptance Report',
    '| Criterion | Result | Evidence |', '|---|---|---|',
    '| SC-01 | Pass | run 100; ref ' + 'f'.repeat(40) + '; source agent-qwen; test: fixture |',
    '| SC-02 | Pass | ' + invalidSc02 + ' |',
    '| SC-03 | Pass | run 100; ref ' + 'f'.repeat(40) + '; source agent-qwen; test: fixture |',
  ].join('\n');
  const pending4059 = {
    issue: 4059, stage: 'post-merge', target_ref: mainSha4059, run_id: 45332410930,
    source: 'agent-qwen', contract_sha256: contractDigest(parseContract(body4059)),
    selected_criteria: ['SC-02'],
    criteria: [{ criterion: 'SC-02', result: 'Pending', evidence: [],
      summary: 'Workflow writer authorization is unproven' }],
  };
  const restored4059 = applyAcceptanceResultToBody(body4059, pending4059);
  assert.match(restored4059, /\| SC-02 \| Pending \|/, 'active SC-02 restored to Pending');
  assert.match(restored4059, /- \[ \] SC-02/, 'SC-02 checkbox unchecked');
  assert.match(restored4059, /## Acceptance Source Recovery History/);
  assert.match(restored4059, new RegExp('SC-02 historical Pass at ' + mainSha4059));
  assert.ok(restored4059.includes('44678335169'), 'original Waker evidence preserved verbatim');
  assert.ok(restored4059.includes('44678377431'), 'original BLOCKED source preserved verbatim');
  assert.equal((restored4059.match(/convergence-writer-4059:/g) || []).length, 1,
    'the history row is recorded once');
  const otherIssue = applyAcceptanceResultToBody(body4059, { ...pending4059, issue: 4140 });
  assert.equal(otherIssue.includes('convergence-writer-4059:'), false,
    'the preservation is scoped to #4059');

  // #4253: a force-pushed/orphaned historical SC can be re-evaluated only
  // after an independently validated replacement. Preserve exact old receipt
  // in history; NEVER copy old "Pass" into a new unsigned result.
  const oldPrSha='a'.repeat(40), newPrSha='b'.repeat(40);
  const replacementBody=[
    '## Success Criteria',
    '- [x] SC-01 original behavior must be proved again',
    '',
    '## Acceptance Plan',
    '```yaml','acceptance:','  SC-01:','    when: pr',
    '    method: agent','```','',
    '## Acceptance Report','| Criterion | Result | Evidence |',
    '|---|---|---',
    '| SC-01 | Pass | run 100; ref '+oldPrSha+
      '; source agent-qwen; test: historical source |',
  ].join('\n');
  const replaceIssue={number:19,title:'historical',body:replacementBody};
  const replaceContext=buildAcceptanceContext(replaceIssue,'pr',{
    targetRef:newPrSha,runId:207,skipAcceptedPrCriteria:false,method:'agent'});
  const replacementProof={issue:19,previous_pr:31,replacement_pr:32,
    target_ref:newPrSha,comment_id:501,
    old_sources:[oldPrSha],criteria:['SC-01']};
  const replacementRaw=normalizeAcceptanceResult(replaceContext,{
    criteria:[{criterion:'SC-01',result:'Pass',
      evidence:[{type:'test',value:'new independent source fixture'}],
      summary:'independently re-run at replacement head'}]},
    'agent-qwen');
  const replacementResult={...replacementRaw,pr_source_replacement:replacementProof};
  assert.throws(()=>applyAcceptanceResultToBody(replacementBody,replacementResult),
    /cannot be overwritten by unrelated exact head/);
  assert.throws(()=>applyAcceptanceResultToBody(replacementBody,replacementResult,
    {prSourceReplacement:{...replacementProof,comment_id:502}}),
    /cannot be overwritten by unrelated exact head/);
  const replaced=applyAcceptanceResultToBody(replacementBody,replacementResult,
    {prSourceReplacement:replacementProof});
  assert.match(replaced,/\| SC-01 \| Pass \| run 207; ref b{40}; source agent-qwen;/);
  assert.match(replaced,/independent-replacement:31:32:207/);
  assert.match(replaced,/run 100; ref a{40}; source agent-qwen; test: historical source/);
  assert.equal(validateRequirementBody(replaced,{mode:'closure'}).ok,true);
  assert.throws(()=>applyAcceptanceResultToBody(replacementBody,
    {...replacementResult,pr_source_replacement:{...replacementProof,
      criteria:[]}},
    {prSourceReplacement:replacementProof}),/cannot be overwritten/);
  assert.equal(buildAcceptanceContext(replaceIssue,'pr',{
    targetRef:newPrSha,runId:207,method:'agent',
    skipAcceptedPrCriteria:true}).criteria.length,0,
    'normal acceptance never overwrites accepted sources without explicit recovery');

  // #5419: liveIndependentReplacement verifies closed-unmerged superseded PR +
  // tree-verified 1-parent squash-merged successor and fails closed on tree mismatch.
  const prevRepoEnv = process.env.GITHUB_REPOSITORY;
  process.env.GITHUB_REPOSITORY = 'BestNathan/nession';
  try {
    const repRepo = { full_name: 'BestNathan/nession' };
    const squashTree = '7'.repeat(40);
    const liveComment = {
      id: 501,
      body: '/accept replace 31 32',
      user: { login: 'BestNathan', type: 'User' },
      author_association: 'OWNER',
      created_at: '2026-11-19T08:00:00Z',
      updated_at: '2026-11-19T08:00:00Z',
      issue_url: 'https://api.github.com/repos/BestNathan/nession/issues/19',
    };
    const liveOldPr = {
      number: 31, state: 'closed', merged_at: null,
      closed_at: '2026-11-18T10:00:00Z',
      body: 'Refs #19.', title: 'superseded',
      head: { sha: oldPrSha, repo: repRepo },
      base: { ref: 'main', repo: repRepo }, merge_commit_sha: null,
    };
    const liveNewPr = {
      number: 32, state: 'closed', merged_at: '2026-11-19T07:00:00Z',
      body: 'Implements #19.', title: 'replacement',
      head: { sha: newPrSha, repo: repRepo },
      base: { ref: 'main', repo: repRepo }, merge_commit_sha: 'f'.repeat(40),
    };
    const liveRead = (p) => {
      if (p.endsWith('/issues/comments/501')) return liveComment;
      if (p.endsWith('/pulls/31')) return liveOldPr;
      if (p.endsWith('/pulls/32')) return liveNewPr;
      if (p.endsWith('/commits/' + newPrSha + '/pulls?per_page=100')) {
        return [{ number: 32, merged_at: liveNewPr.merged_at, head: liveNewPr.head, base: liveNewPr.base }];
      }
      if (p.endsWith('/branches/main')) return { commit: { sha: 'c'.repeat(40) } };
      if (p.endsWith('/commits/' + liveNewPr.merge_commit_sha)) {
        return { sha: liveNewPr.merge_commit_sha, commit: { tree: { sha: squashTree } }, parents: [{ sha: '1'.repeat(40) }] };
      }
      if (p.endsWith('/commits/' + newPrSha)) {
        return { sha: newPrSha, commit: { tree: { sha: squashTree } } };
      }
      if (p.includes('/compare/')) {
        return { status: 'ahead', behind_by: 0, ahead_by: 1, base_commit: { sha: liveNewPr.merge_commit_sha }, merge_base_commit: { sha: liveNewPr.merge_commit_sha } };
      }
      throw new Error('unexpected liveIndependentReplacement read: ' + p);
    };
    const liveProof = liveIndependentReplacement(
      { number: 19, state: 'open', labels: [{ name: 'requirement' }], body: replacementBody },
      newPrSha, '501', liveRead,
    );
    assert.deepEqual(liveProof, replacementProof);
    assert.equal(
      liveIndependentReplacement(
        { number: 19, state: 'open', labels: [{ name: 'requirement' }], body: replacementBody },
        newPrSha, '501',
        (p) => p.endsWith('/commits/' + newPrSha)
          ? { sha: newPrSha, commit: { tree: { sha: '8'.repeat(40) } } }
          : liveRead(p),
      ),
      null,
      'squash commit with mismatched tree fails closed in liveIndependentReplacement',
    );
  } finally {
    if (prevRepoEnv === undefined) delete process.env.GITHUB_REPOSITORY;
    else process.env.GITHUB_REPOSITORY = prevRepoEnv;
  }

  // #3857: a later PR addressing only a pending post-merge criterion
  // must not redispatch already accepted PR-head SCs on a foreign SHA.
  const exactA='a'.repeat(40),exactB='b'.repeat(40);
  const anchoredBody=[
    '## Success Criteria',
    '- [x] SC-01 original behavior accepted',
    '- [x] SC-02 immutable E2E protection accepted',
    '- [ ] SC-03 live post-merge Audit readback pending',
    '- [x] SC-04 exact-head CI accepted',
    '## Acceptance Plan',
    '\x60\x60\x60yaml',
    'acceptance:',
    '  SC-01:','    when: pr','    method: agent',
    '  SC-02:','    when: pr','    method: agent',
    '  SC-03:','    when: merged','    branch: main','    method: agent',
    '  SC-04:','    when: pr','    method: agent',
    '\x60\x60\x60',
    '## Acceptance Report',
    '| Criterion | Result | Evidence |',
    '|---|---|---|',
    '| SC-01 | Pass | run 1; ref '+exactA+'; source agent-qwen; evidence |',
    '| SC-02 | Pass | run 1; ref '+exactA+'; source agent-qwen; evidence |',
    '| SC-03 | Pending | trusted main readback pending |',
    '| SC-04 | Pass | run 1; ref '+exactA+'; source agent-qwen; evidence |',
  ].join('\n');
  const anchoredIssue={number:3843,title:'Bug: audit readback',body:anchoredBody};
  const foreignPr=buildAcceptanceContext(anchoredIssue,'pr',{
    targetRef:exactB,runId:2,skipAcceptedPrCriteria:true,
  });
  assert.deepEqual(foreignPr.criteria,[],'accepted PR receipts are not re-evaluated');
  assert.deepEqual(buildAcceptanceContext(anchoredIssue,'pr',{
    targetRef:exactA,runId:1,method:'agent',
  }).criteria.map(x=>x.criterion),['SC-01','SC-02','SC-04'],
  'historical readers must retain accepted source criteria; Case-mode contract is exercised separately');
  const pendingPr=buildAcceptanceContext({...anchoredIssue,
    body:anchoredBody.replace('- [x] SC-02 immutable',
      '- [ ] SC-02 immutable').replace('| SC-02 | Pass |','| SC-02 | Pending |')},'pr',{
    targetRef:exactB,runId:2,skipAcceptedPrCriteria:true,
  });
  assert.deepEqual(pendingPr.criteria.map(x=>x.criterion),['SC-02']);
  assert.deepEqual(buildAcceptanceContext(anchoredIssue,'post-merge',{
    targetRef:exactB,runId:3,
  }).criteria.map(x=>x.criterion),['SC-03']);
  // A user-edited Pass without a canonical projected exact-source receipt
  // is NOT an accepted result and must not disappear from audit visibility.
  const inventedPass=anchoredBody.replace(
    'run 1; ref '+exactA+'; source agent-qwen; evidence',
    'human-provided text without source Run');
  assert.deepEqual(buildAcceptanceContext({...anchoredIssue,body:inventedPass},
    'pr',{targetRef:exactB,runId:2,skipAcceptedPrCriteria:true}).criteria.map(x=>x.criterion),['SC-01']);
  // Only checkbox+accepted outcome freezes a prior source; an inconsistent
  // checkbox/report pair does not silently disappear from repair visibility.
  assert.deepEqual(buildAcceptanceContext({...anchoredIssue,
    body:anchoredBody.replace('- [x] SC-04','- [ ] SC-04')},'pr',{
    targetRef:exactB,runId:2,skipAcceptedPrCriteria:true,
  }).criteria.map(x=>x.criterion),['SC-04']);

  // #4146: old model Pass at failing PR Quality is neither immutable success
  // nor a reason to borrow a newer, unrelated PR's green CI. The same
  // implementing PR can be re-evaluated only with actual GitHub ancestry,
  // exact-head Quality success and fully retained historical row evidence.
  const recoveryPr={number:4188,title:'fix (#3843)',body:'Refs #3843',
    state:'closed',merged_at:'2026-11-20T10:17:54Z',
    head:{sha:exactB,repo:{full_name:'BestNathan/nession'}},
    base:{ref:'main',repo:{full_name:'BestNathan/nession'}}};
  const recoveryProof={
    issue:3843,previous:exactA,next:exactB,repo:'BestNathan/nession',
    comparison:{status:'ahead',ahead_by:2,behind_by:0,
      base_commit:{sha:exactA},merge_base_commit:{sha:exactA}},
    previous_pulls:[recoveryPr],next_pulls:[recoveryPr],
  };
  const qualitySucceeded={status:'pass',receipt:{
    kind:'pr_required_quality_v1',
    repository:'BestNathan/nession',workflow:'.github/workflows/ci-quality.yml',
    head_sha:exactB,result:'success',run_id:99,run_attempt:1,
    scope_job_id:98,web_check_job_id:97,
    scope_step:'Classify the exact PR or main-push change',
    web_check_step:'Enforce applicable Quality results at the stable check name',
    job_outcomes:{'instruction-check':'skipped','workflow-check':'skipped',
      'rust-check':'skipped','tooling-check':'success','web-tests':'skipped'},
  }};
  const qualityRecover=verifiedFailedPrQualityRecovery(3843,exactA,exactB,{
    previousQuality:{status:'fail',reason:'old web-check failed'},
    nextQuality:qualitySucceeded,sourceProof:recoveryProof});
  assert.equal(qualityRecover.pr_number,4188);
  for (const bad of [
    {previousQuality:{status:'pass'},nextQuality:qualitySucceeded,sourceProof:recoveryProof},
    {previousQuality:{status:'pending'},nextQuality:qualitySucceeded,sourceProof:recoveryProof},
    {previousQuality:{status:'fail'},nextQuality:{status:'pending'},sourceProof:recoveryProof},
    {previousQuality:{status:'fail'},nextQuality:{...qualitySucceeded,
      receipt:{...qualitySucceeded.receipt,head_sha:exactA}},sourceProof:recoveryProof},
    {previousQuality:{status:'fail'},nextQuality:qualitySucceeded,
      sourceProof:{...recoveryProof,comparison:{...recoveryProof.comparison,behind_by:1}}},
    {previousQuality:{status:'fail'},nextQuality:qualitySucceeded,
      sourceProof:{...recoveryProof,next_pulls:[{...recoveryPr,number:4189,
        body:'Supersedes #4188'}]}},
    {previousQuality:{status:'fail'},nextQuality:qualitySucceeded,
      sourceProof:{...recoveryProof,next_pulls:[{...recoveryPr,
        merged_at:null,state:'closed'}]}},
  ])assert.equal(verifiedFailedPrQualityRecovery(3843,exactA,exactB,bad),null);
  const recoverContext=recoverFailedQualityPrCriteria(anchoredIssue,
    buildAcceptanceContext(anchoredIssue,'pr',{
      targetRef:exactB,runId:200,method:'agent',skipAcceptedPrCriteria:true}),
    {recoveryReader:()=>qualityRecover});
  assert.deepEqual(recoverContext.criteria.map(x=>x.criterion),
    ['SC-01','SC-02','SC-04']);
  const recoveredResult=normalizeAcceptanceResult(recoverContext,{
    criteria:recoverContext.criteria.map(c=>({criterion:c.criterion,result:'Pass',
      evidence:'test: independent Quality and same-PR source proof'})),
  },'agent-qwen');
  const recoveredBody=applyAcceptanceResultToBody(anchoredBody,{
    ...recoveredResult,pr_quality_recovery:{...qualityRecover,criteria:['SC-01','SC-02','SC-04']}},
    {prSourceSupersession:recoveryProof});
  assert.match(recoveredBody,/Acceptance Source Recovery History/);
  assert.match(recoveredBody,/SC-01 prior Pass at a{40}/);
  assert.match(recoveredBody,/SC-04 prior Pass at a{40}/);
  assert.match(recoveredBody,/SC-01 \| Pass \| run 200; ref b{40};/);
  assert.equal(validateRequirementBody(recoveredBody,{mode:'closure'}).ok,false,
    'merged-stage SC-03 remains independently Pending after PR recovery');
  const stillLocked=recoverFailedQualityPrCriteria(anchoredIssue,
    buildAcceptanceContext(anchoredIssue,'pr',{
      targetRef:exactB,runId:200,method:'agent',skipAcceptedPrCriteria:true}),
    {recoveryReader:()=>null});
  assert.deepEqual(stillLocked.criteria,[]);
  // #4204: a GREEN accepted source may advance to its same implementing PR's
  // descendant merged head. Selection restores the locked criteria and the
  // updater rebinds them while preserving the prior row. A different PR,
  // non-descendant head, closed-unmerged PR or failed/pending Quality at
  // either end selects nothing.
  const previousGreen={status:'pass',receipt:{...qualitySucceeded.receipt,
    head_sha:exactA}};
  const advance=verifiedSamePrHeadAdvance(3843,exactA,exactB,{
    previousQuality:previousGreen,nextQuality:qualitySucceeded,
    sourceProof:recoveryProof});
  assert.equal(advance.pr_number,4188);
  assert.equal(advance.qualified_quality_run_id,99);
  for (const bad of [
    {previousQuality:{status:'fail'},nextQuality:qualitySucceeded,sourceProof:recoveryProof},
    {previousQuality:{status:'pending'},nextQuality:qualitySucceeded,sourceProof:recoveryProof},
    {previousQuality:previousGreen,nextQuality:{status:'pending'},sourceProof:recoveryProof},
    {previousQuality:previousGreen,nextQuality:{...qualitySucceeded,
      receipt:{...qualitySucceeded.receipt,head_sha:exactA}},sourceProof:recoveryProof},
    {previousQuality:previousGreen,nextQuality:qualitySucceeded,
      sourceProof:{...recoveryProof,comparison:{...recoveryProof.comparison,behind_by:1}}},
    {previousQuality:previousGreen,nextQuality:qualitySucceeded,
      sourceProof:{...recoveryProof,next_pulls:[{...recoveryPr,number:4189,
        body:'Supersedes #4188'}]}},
    {previousQuality:previousGreen,nextQuality:qualitySucceeded,
      sourceProof:{...recoveryProof,next_pulls:[{...recoveryPr,
        merged_at:null,state:'closed'}]}},
    {previousQuality:previousGreen,nextQuality:qualitySucceeded,
      sourceProof:{...recoveryProof,next_pulls:[{...recoveryPr,head:{...recoveryPr.head,
        sha:exactA}}]}},
  ])assert.equal(verifiedSamePrHeadAdvance(3843,exactA,exactB,bad),null,
    'only the same PR, descendant, green-Quality advance may re-select');
  const advancedContext=recoverAdvancedGreenPrCriteria(anchoredIssue,
    buildAcceptanceContext(anchoredIssue,'pr',{
      targetRef:exactB,runId:300,method:'agent',skipAcceptedPrCriteria:true}),
    {recoveryReader:()=>advance});
  assert.deepEqual(advancedContext.criteria.map(x=>x.criterion),
    ['SC-01','SC-02','SC-04']);
  assert.equal(advancedContext.pr_head_advance.pr_number,4188);
  const noAdvance=recoverAdvancedGreenPrCriteria(anchoredIssue,
    buildAcceptanceContext(anchoredIssue,'pr',{
      targetRef:exactB,runId:300,method:'agent',skipAcceptedPrCriteria:true}),
    {recoveryReader:()=>null});
  assert.deepEqual(noAdvance.criteria,[]);
  const advancedResult=normalizeAcceptanceResult(advancedContext,{
    criteria:advancedContext.criteria.map(c=>({criterion:c.criterion,result:'Pass',
      evidence:'test: source-aligned tests at the advanced head'})),
  },'agent-qwen');
  const advancedBody=applyAcceptanceResultToBody(anchoredBody,{
    ...advancedResult,
    pr_head_advance:{...advance,criteria:['SC-01','SC-02','SC-04']}},
    {prSourceSupersession:recoveryProof});
  assert.match(advancedBody,/SC-01 prior Pass at a{40}/);
  assert.match(advancedBody,/same implementing PR advanced its head/);
  assert.match(advancedBody,/SC-01 \| Pass \| run 300; ref b{40};/);
  assert.equal(validateRequirementBody(advancedBody,{mode:'closure'}).ok,false,
    'merged-stage SC-03 remains independently Pending after the head advance');
  // #4874: a rebase removes the accepted commit from GitHub's PR association,
  // so the same implementing PR's contiguous force-push chain is the only
  // lineage. The replay path selects the locked criteria and the updater
  // rebinds them; a broken chain, different PR, foreign repository or
  // incomplete timeline still selects nothing.
  const rebaseMiddle='d'.repeat(40);
  const chainStep=(before,after)=>({__typename:'HeadRefForcePushedEvent',
    beforeCommit:{oid:before},afterCommit:{oid:after}});
  const rebaseNodes=[chainStep(exactA,rebaseMiddle),chainStep(rebaseMiddle,exactB)];
  const forcePushedPr={...recoveryPr,state:'open',merged_at:null};
  const rebaseProof={...recoveryProof,
    comparison:{status:'diverged',ahead_by:23,behind_by:4,
      base_commit:{sha:exactA},merge_base_commit:{sha:'c'.repeat(40)}},
    previous_pulls:[],next_pulls:[forcePushedPr],
    force_push_chains:[{pr_number:4188,merged:true,state:'MERGED',
      head_ref_oid:exactB,nodes:rebaseNodes}]};
  assert.equal(verifiedForcePushPrSourceSupersession(3843,exactA,exactB,rebaseProof)
    .pr_number,4188,'a contiguous same-PR force-push chain binds the rebased source');
  assert.equal(verifiedPrSourceSupersession(3843,exactA,exactB,rebaseProof),true);
  const rebasedAdvance=verifiedSamePrHeadAdvance(3843,exactA,exactB,{
    previousQuality:previousGreen,nextQuality:qualitySucceeded,sourceProof:rebaseProof});
  assert.equal(rebasedAdvance.pr_number,4188);
  for (const bad of [
    {...rebaseProof,force_push_chains:[]},
    {...rebaseProof,force_push_chains:[{...rebaseProof.force_push_chains[0],
      nodes:[chainStep(exactA,rebaseMiddle),chainStep('e'.repeat(40),exactB)]}]},
    {...rebaseProof,force_push_chains:[{...rebaseProof.force_push_chains[0],
      nodes:[chainStep(exactB,exactA)]}]},
    {...rebaseProof,force_push_chains:[{...rebaseProof.force_push_chains[0],
      nodes:[chainStep(exactA,rebaseMiddle)]}]},
    {...rebaseProof,force_push_chains:[{...rebaseProof.force_push_chains[0],
      merged:false,state:'CLOSED'}]},
    {...rebaseProof,force_push_chains:[{...rebaseProof.force_push_chains[0],
      head_ref_oid:exactA}]},
    {...rebaseProof,force_push_chains:[{...rebaseProof.force_push_chains[0],
      pr_number:4189}]},
    {...rebaseProof,repo:'Other/project'},
    {...rebaseProof,comparison:{...rebaseProof.comparison,behind_by:0}},
    {...rebaseProof,comparison:{...rebaseProof.comparison,status:'ahead'}},
  ]) assert.equal(verifiedPrSourceSupersession(3843,exactA,exactB,bad),false,
    'only a contiguous same-PR force-push chain ending at the next head binds');
  for (const bad of [
    {previousQuality:{status:'fail'},nextQuality:qualitySucceeded,sourceProof:rebaseProof},
    {previousQuality:previousGreen,nextQuality:{status:'pending'},sourceProof:rebaseProof},
    {previousQuality:previousGreen,nextQuality:{...qualitySucceeded,
      receipt:{...qualitySucceeded.receipt,head_sha:exactA}},sourceProof:rebaseProof},
  ]) assert.equal(verifiedSamePrHeadAdvance(3843,exactA,exactB,bad),null,
    'a rebased lineage still requires green exact-head Quality at both ends');
  const rebasedContext=recoverAdvancedGreenPrCriteria(anchoredIssue,
    buildAcceptanceContext(anchoredIssue,'pr',{
      targetRef:exactB,runId:400,method:'agent',skipAcceptedPrCriteria:true}),
    {recoveryReader:()=>rebasedAdvance});
  assert.deepEqual(rebasedContext.criteria.map(x=>x.criterion),
    ['SC-01','SC-02','SC-04']);
  const rebasedResult=normalizeAcceptanceResult(rebasedContext,{
    criteria:rebasedContext.criteria.map(c=>({criterion:c.criterion,result:'Pass',
      evidence:'test: rebased same-PR lineage at the merged head'})),
  },'agent-qwen');
  const rebasedBody=applyAcceptanceResultToBody(anchoredBody,{
    ...rebasedResult,
    pr_head_advance:{...rebasedAdvance,criteria:['SC-01','SC-02','SC-04']}},
    {prSourceSupersession:rebaseProof});
  assert.match(rebasedBody,/SC-01 prior Pass at a{40}/);
  assert.match(rebasedBody,/same implementing PR advanced its head/);
  assert.match(rebasedBody,/SC-01 \| Pass \| run 400; ref b{40};/);
  assert.throws(()=>applyAcceptanceResultToBody(anchoredBody,{
    ...rebasedResult,
    pr_head_advance:{...rebasedAdvance,criteria:['SC-01','SC-02','SC-04']}},
    {prSourceSupersession:{...rebaseProof,force_push_chains:[]}}),
  /cannot be overwritten/);
  // The collector reads the GraphQL timeline only for a diverged compare and
  // rejects errored, paginated or mismatched responses without a chain.
  const savedRebaseRepo=process.env.GITHUB_REPOSITORY;
  process.env.GITHUB_REPOSITORY='BestNathan/nession';
  const divergedCalls=[];
  const divergedEvidence=payload=>(args,options)=>{
    divergedCalls.push(args);
    assert.equal(options?.maxBuffer,GITHUB_EVIDENCE_MAX_BUFFER);
    if(args[1]==='graphql') return payload;
    const path=args[1];
    if(path.includes('/compare/')) return JSON.stringify(rebaseProof.comparison);
    if(path.endsWith('/pulls?per_page=100')) return JSON.stringify(
      path.includes(exactA)?[]:[forcePushedPr]);
    throw new Error('unexpected evidence path '+path);
  };
  const completeTimeline=JSON.stringify({number:4188,merged:true,state:'MERGED',
    head_ref_oid:exactB,has_next_page:false,nodes:rebaseNodes});
  const liveRebase=livePrSourceSupersession(3843,exactA,exactB,
    divergedEvidence(completeTimeline));
  assert.equal(liveRebase.force_push_chains.length,1);
  assert.equal(liveRebase.force_push_chains[0].pr_number,4188);
  assert.equal(verifiedPrSourceSupersession(3843,exactA,exactB,liveRebase),true);
  assert.equal(divergedCalls.filter(args=>args[1]==='graphql').length,1);
  assert.equal(divergedCalls.filter(args=>args[1]!=='graphql').length,3);
  for (const payload of [
    JSON.stringify({number:4188,merged:true,state:'MERGED',head_ref_oid:exactB,
      has_next_page:true,nodes:rebaseNodes}),
    JSON.stringify({errors:[{message:'partial'}]}),
    JSON.stringify({number:4189,merged:true,state:'MERGED',head_ref_oid:exactB,
      has_next_page:false,nodes:rebaseNodes}),
    JSON.stringify({number:4188,merged:true,state:'MERGED',head_ref_oid:exactA,
      has_next_page:false,nodes:rebaseNodes}),
    JSON.stringify({number:4188,merged:true,state:'MERGED',head_ref_oid:exactB,
      has_next_page:false,nodes:[]}),
    JSON.stringify({number:4188,merged:true,state:'MERGED',head_ref_oid:exactB,
      has_next_page:false,nodes:[chainStep(exactA,rebaseMiddle)]}),
    '{"number":',
  ]) {
    const broken=livePrSourceSupersession(3843,exactA,exactB,divergedEvidence(payload));
    assert.equal(verifiedPrSourceSupersession(3843,exactA,exactB,broken),false,
      'an incomplete or mismatched force-push timeline selects nothing');
  }
  const graphqlUnavailableExecute=(args,options)=>{
    if(args[1]!=='graphql') return divergedEvidence('null')(args,options);
    throw Object.assign(new Error('gh graphql failed'),{code:'ENOENT'});
  };
  const graphqlUnavailable=livePrSourceSupersession(3843,exactA,exactB,
    graphqlUnavailableExecute);
  assert.deepEqual(graphqlUnavailable.force_push_chains,[]);
  assert.equal(verifiedPrSourceSupersession(3843,exactA,exactB,graphqlUnavailable),false);

  // Async head-advance recovery passes verified forcePushContext only when
  // nextQuality is green and sourceProof binds a valid same-PR force-push chain.
  const asyncCalls = [];
  const asyncAdvance = await liveSamePrHeadAdvanceAsync(3843, exactA, exactB, {
    qualityReader: async (sha, opts) => {
      asyncCalls.push({ sha, hasCtx: Boolean(opts?.forcePushContext), prNumber: opts?.forcePushContext?.prNumber ?? null });
      return sha === exactB ? qualitySucceeded : previousGreen;
    },
    sourceReader: () => rebaseProof,
    timelineReader: async () => ({ number: 4188, merged: true, state: 'MERGED', head_ref_oid: exactB, has_next_page: false, nodes: rebaseNodes }),
  });
  assert.equal(asyncAdvance.pr_number, 4188);
  assert.deepEqual(asyncCalls, [
    { sha: exactB, hasCtx: false, prNumber: null },
    { sha: exactA, hasCtx: true, prNumber: 4188 },
  ]);

  // Same-PR force-push followed by a trailing normal descendant commit (#5906):
  // exactA --force-push--> rebaseMiddle --normal commit (ahead_by=1, behind_by=0)--> exactB.
  const trailingNodes = [chainStep(exactA, rebaseMiddle)];
  const trailingCompare = {
    status: 'ahead', base_commit: { sha: rebaseMiddle },
    merge_base_commit: { sha: rebaseMiddle }, ahead_by: 1, behind_by: 0,
  };
  const trailingProof = {
    ...rebaseProof,
    force_push_chains: [{
      pr_number: 4188, merged: true, state: 'MERGED', head_ref_oid: exactB,
      nodes: trailingNodes,
      trailing_comparison: { base: rebaseMiddle, comparison: trailingCompare },
    }],
  };
  assert.deepEqual(verifiedForcePushPrSourceSupersession(3843, exactA, exactB, trailingProof),
    { pr_number: 4188 });
  assert.equal(verifiedSamePrHeadAdvance(3843, exactA, exactB, {
    previousQuality: previousGreen, nextQuality: qualitySucceeded, sourceProof: trailingProof,
  })?.pr_number, 4188);
  const trailingExecute = (args, options) => {
    assert.equal(options?.maxBuffer, GITHUB_EVIDENCE_MAX_BUFFER);
    if (args[1] === 'graphql') {
      return JSON.stringify({
        number: 4188, merged: true, state: 'MERGED', head_ref_oid: exactB,
        has_next_page: false, nodes: trailingNodes,
      });
    }
    const p = args[1];
    if (p.includes('/compare/' + exactA + '...' + exactB)) return JSON.stringify(rebaseProof.comparison);
    if (p.includes('/compare/' + rebaseMiddle + '...' + exactB)) return JSON.stringify(trailingCompare);
    if (p.endsWith('/pulls?per_page=100')) return JSON.stringify(p.includes(exactA) ? [] : [forcePushedPr]);
    throw new Error('unexpected trailing evidence path ' + p);
  };
  const liveTrailing = livePrSourceSupersession(3843, exactA, exactB, trailingExecute);
  assert.equal(verifiedPrSourceSupersession(3843, exactA, exactB, liveTrailing), true);
  // Negative fixtures: diverged trailing comparison, behind_by > 0, mismatched base,
  // later unrelated force-push after rebaseMiddle, or closed-unmerged PR all fail closed.
  const unrelatedHead = '8'.repeat(40);
  const unrelatedAfter = '9'.repeat(40);
  for (const badChain of [
    { ...trailingProof.force_push_chains[0], trailing_comparison: { base: rebaseMiddle, comparison: { ...trailingCompare, status: 'diverged' } } },
    { ...trailingProof.force_push_chains[0], trailing_comparison: { base: rebaseMiddle, comparison: { ...trailingCompare, behind_by: 1 } } },
    { ...trailingProof.force_push_chains[0], trailing_comparison: { base: exactA, comparison: { ...trailingCompare, base_commit: { sha: exactA }, merge_base_commit: { sha: exactA } } } },
    { ...trailingProof.force_push_chains[0], nodes: [...trailingNodes, chainStep(unrelatedHead, unrelatedAfter)] },
    { ...trailingProof.force_push_chains[0], merged: false, state: 'CLOSED' },
  ]) {
    assert.equal(verifiedForcePushPrSourceSupersession(3843, exactA, exactB, {
      ...rebaseProof, force_push_chains: [badChain],
    }), null);
  }
  const asyncSelected = await recoverAdvancedGreenPrCriteriaAsync(anchoredIssue,
    buildAcceptanceContext(anchoredIssue, 'pr', {
      targetRef: exactB, runId: 401, method: 'agent', skipAcceptedPrCriteria: true,
    }), { recoveryReader: async () => asyncAdvance });
  assert.deepEqual(asyncSelected.criteria.map(x => x.criterion), ['SC-01', 'SC-02', 'SC-04']);
  // Negative async checks: failing nextQuality, failing previousQuality, broken chain.
  assert.equal(await liveSamePrHeadAdvanceAsync(3843, exactA, exactB, {
    qualityReader: async sha => sha === exactB ? { status: 'fail' } : previousGreen,
    sourceReader: () => rebaseProof,
  }), null);
  assert.equal(await liveSamePrHeadAdvanceAsync(3843, exactA, exactB, {
    qualityReader: async sha => sha === exactB ? qualitySucceeded : { status: 'pending' },
    sourceReader: () => rebaseProof,
  }), null);
  let brokenPassedCtx = false;
  assert.equal(await liveSamePrHeadAdvanceAsync(3843, exactA, exactB, {
    qualityReader: async (sha, opts) => {
      if (sha === exactA && opts?.forcePushContext) brokenPassedCtx = true;
      return sha === exactB ? qualitySucceeded : previousGreen;
    },
    sourceReader: () => ({ ...rebaseProof, force_push_chains: [] }),
  }), null);
  assert.equal(brokenPassedCtx, false, 'broken force-push chain must not pass forcePushContext');

  if(savedRebaseRepo===undefined) delete process.env.GITHUB_REPOSITORY;
  else process.env.GITHUB_REPOSITORY=savedRebaseRepo;
  // The old Issue is never silently accepted just because a new Run exists.
  const post = buildAcceptanceContext({ ...issue, body: passedBody }, 'post-merge', {
    targetRef: 'def456', deployment: 'production', runId: 101,
  });
  const fail = normalizeAcceptanceResult(post, {
    criteria: [{
      criterion: 'SC-02',
      result: 'Fail',
      evidence: [{ type: 'smoke', value: 'production reconnect failed' }],
      summary: 'observable failure',
    }],
  }, 'agent-cursor');
  const failedBody = applyAcceptanceResultToBody(passedBody, fail);
  assert.match(failedBody, /- \[ \] SC-02 failing acceptance stays unchecked/);
  assert.match(failedBody, /\| SC-02 \| post-merge \| Fail \| run 101; ref def456;/);
  assert.equal(validateRequirementBody(failedBody, { mode: 'closure' }).ok, false);
  // A rerun retains the workflow run ID but has a different attempt.
  // Only exact-attempt artifact lookup prevents reusing the prior verdict.
  const corrected=normalizeAcceptanceResult(post,{
    criteria:[{criterion:'SC-02',result:'Pass',
      evidence:[{type:'workflow',value:'new attempt independently passed'}],
      summary:'verified correction'}],
  },'agent-cursor');
  const correctedBody=applyAcceptanceResultToBody(failedBody,corrected);
  assert.match(correctedBody, /- \[x\] SC-02 failing acceptance stays unchecked/);
  assert.match(correctedBody, /\| SC-02 \| post-merge \| Pass \| run 101;/);
  assert.equal(applyAcceptanceResultToBody(correctedBody,corrected),correctedBody);
  const workflow=fs.readFileSync(new URL('../.github/workflows/agent-sc-acceptance.yml',
    import.meta.url),'utf8');
  const receipts=[...workflow.matchAll(/^\s*name: (acceptance-result-[^\r\n]+)$/gm)]
    .map(match=>match[1]);
  const exact='acceptance-result-${{ inputs.issue_number }}-${{ inputs.stage }}-${{ github.run_id }}-${{ github.run_attempt }}';
  assert.deepEqual(receipts,[exact,exact],
    'Acceptance upload and download must bind both Run ID and Attempt');
  const renderReceipt=(attempt)=>exact
    .replace('${{ inputs.issue_number }}','1702')
    .replace('${{ inputs.stage }}','post-merge')
    .replace('${{ github.run_id }}','38516094498')
    .replace('${{ github.run_attempt }}',String(attempt));
  assert.equal(renderReceipt(1),'acceptance-result-1702-post-merge-38516094498-1');
  assert.equal(renderReceipt(2),'acceptance-result-1702-post-merge-38516094498-2');
  assert.notEqual(renderReceipt(1),renderReceipt(2));

  // #5284: legitimate zero-pending runs must verify exact-attempt contract/plan
  // integrity and still run the canonical close guard, without mutating SC rows
  // or reconciling failed/skipped/invalid-plan runs.
  const updateJob = workflow.slice(workflow.indexOf('  update-issue:'));
  assert.match(updateJob, /needs\.execute\.result == 'success'/,
    'update-issue must fail closed on failed or skipped execute runs');
  assert.match(updateJob, /needs\.execute\.outputs\.criteria_count != '0' \|\| needs\.execute\.outputs\.source == 'no-criteria'/,
    'update-issue must allow legitimate zero-pending no-criteria reconciliation only');
  assert.match(updateJob, /verify-zero-pending "\$\{ISSUE_NUMBER\}" "\$\{result_file\}"/,
    'zero-pending path must validate contract without invoking SC projector');
  assert.match(updateJob, /node scripts\/issue-lifecycle-reconcile\.mjs issue "\$\{ISSUE_NUMBER\}"/,
    'update-issue must run canonical close guard after zero-pending verification');
  const zeroPrBody = [
    '## Success Criteria',
    '- [x] SC-01 exact PR head verified',
    '',
    '## Acceptance Plan',
    '```yaml',
    'acceptance:',
    '  SC-01:',
    '    when: pr',
    '    method: agent',
    '```',
    '',
    '## Acceptance Report',
    '| Criterion | Result | Evidence |',
    '|---|---|---|',
    '| SC-01 | Pass | run 101; ref ' + 'a'.repeat(40) + '; source agent-qwen; test: green |',
  ].join('\n');
  const zeroIssue = { number: 5284, state: 'OPEN', labels: [{ name: 'bug' }], body: zeroPrBody };
  const zeroPostMergeCtx = buildAcceptanceContext(zeroIssue, 'post-merge', {
    targetRef: 'b'.repeat(40), runId: 202, method: 'agent', skipAcceptedMergedCriteria: true,
  });
  assert.deepEqual(zeroPostMergeCtx.criteria, []);
  const zeroPostMergeResult = normalizeAcceptanceResult(zeroPostMergeCtx, { criteria: [] }, 'no-criteria');
  assert.deepEqual(verifyZeroPendingResult(zeroIssue, zeroPostMergeResult), {
    action: 'reconcile', issue: 5284, stage: 'post-merge', run_id: 202,
    contract_sha256: zeroPostMergeCtx.contract_sha256,
  });
  const zeroPrCtx = buildAcceptanceContext(zeroIssue, 'pr', {
    targetRef: 'a'.repeat(40), runId: 203, method: 'agent', skipAcceptedPrCriteria: true,
  });
  assert.deepEqual(zeroPrCtx.criteria, []);
  const zeroPrResult = normalizeAcceptanceResult(zeroPrCtx, { criteria: [] }, 'no-criteria');
  assert.equal(verifyZeroPendingResult(zeroIssue, zeroPrResult).action, 'reconcile');
  assert.equal(
    verifyZeroPendingResult({ ...zeroIssue, state: 'CLOSED' }, zeroPrResult).action,
    'skip',
    'already-closed Issue must be an idempotent no-op'
  );
  // Projector itself must still reject empty results.
  assert.throws(
    () => applyAcceptanceResultToBody(zeroPrBody, zeroPrResult),
    /selects no criteria/
  );
  // Negative fixtures: absent plan, invalid plan, stale digest, unaccepted SC,
  // wrong source, non-empty payload, wrong issue, non-acceptance label.
  const noPlanBody = [
    '## Success Criteria',
    '- [x] SC-01 legacy without plan',
    '',
    '## Acceptance Report',
    '| Criterion | Stage | Result | Evidence |',
    '|---|---|---|---|',
    '| SC-01 | pr | Pass | run 101; ref ' + 'a'.repeat(40) + '; source agent-qwen; test: green |',
  ].join('\n');
  const noPlanIssue = { ...zeroIssue, body: noPlanBody };
  const noPlanCtx = buildAcceptanceContext(noPlanIssue, 'post-merge', {
    targetRef: 'b'.repeat(40), runId: 204, method: 'agent', skipAcceptedMergedCriteria: true,
  });
  const noPlanResult = normalizeAcceptanceResult(noPlanCtx, { criteria: [] }, 'no-criteria');
  assert.throws(
    () => verifyZeroPendingResult(noPlanIssue, noPlanResult),
    /requires an explicit Acceptance Plan/
  );
  assert.throws(
    () => verifyZeroPendingResult(
      { ...zeroIssue, body: zeroPrBody.replace('when: pr', 'when: invalid-stage') },
      zeroPrResult
    ),
    /invalid acceptance contract/
  );
  assert.throws(
    () => verifyZeroPendingResult(
      { ...zeroIssue, body: zeroPrBody.replace('exact PR head verified', 'contract edited later') },
      zeroPrResult
    ),
    /refusing stale zero-pending reconciliation/
  );
  const stillPendingBody = zeroPrBody
    .replace('- [x] SC-01', '- [ ] SC-01')
    .replace('| Pass | run 101; ref ' + 'a'.repeat(40) + '; source agent-qwen; test: green |', '| Pending | awaiting proof |');
  const stillPendingIssue = { ...zeroIssue, body: stillPendingBody };
  const forgedDigestCtx = buildAcceptanceContext(stillPendingIssue, 'pr', {
    targetRef: 'a'.repeat(40), runId: 205, method: 'agent', skipAcceptedPrCriteria: true,
  });
  assert.throws(
    () => verifyZeroPendingResult(stillPendingIssue, {
      ...zeroPrResult, contract_sha256: forgedDigestCtx.contract_sha256,
    }),
    /still has unaccepted criteria: SC-01/
  );
  assert.throws(
    () => verifyZeroPendingResult(zeroIssue, { ...zeroPrResult, source: 'deterministic-caller' }),
    /requires source=no-criteria/
  );
  assert.throws(
    () => verifyZeroPendingResult(zeroIssue, { ...zeroPrResult, source: 'agent-qwen' }),
    /requires source=no-criteria/
  );
  assert.throws(
    () => verifyZeroPendingResult(zeroIssue, { ...zeroPrResult, selected_criteria: ['SC-01'] }),
    /requires empty selected_criteria/
  );
  assert.throws(
    () => verifyZeroPendingResult(zeroIssue, { ...zeroPrResult, criteria: [{ criterion: 'SC-01', result: 'Pass' }] }),
    /requires empty criteria/
  );
  assert.throws(
    () => verifyZeroPendingResult(zeroIssue, { ...zeroPrResult, issue: 9999 }),
    /result targets issue #9999, not #5284/
  );
  assert.throws(
    () => verifyZeroPendingResult({ ...zeroIssue, labels: [{ name: 'ci' }] }, zeroPrResult),
    /must be labeled bug or requirement/
  );

  assert.throws(
    () => normalizeAcceptanceResult(staging, { criteria: [{ criterion: 'SC-99', result: 'Pass', evidence: 'ghost' }] }),
    /unknown or wrong-stage/
  );
  assert.throws(() => normalizeAcceptanceResult(staging, { criteria: [] }), /missing criteria: SC-01/);
  assert.throws(() => applyAcceptanceResultToBody(issue.body, { ...pass, criteria: [] }), /missing criteria: SC-01/);
  assert.throws(
    () => normalizeAcceptanceResult(staging, { criteria: [{ criterion: 'SC-01', result: 'Pass', evidence: 'implementation pending' }] }),
    /requires concrete evidence/
  );

  // #2860: a model's text about a successful Issue Audit is NOT proof. An
  // exact-target, exact-run attested receipt is required and owns the final
  // evidence rather than allowing a wrong/skipped run in model prose.
  const pinned=SIDEBAR_AUDIT_REPAIR_PROOF;
  const sourceProof={
    status:'authenticated-historical-repair-readback',
    source_run_id:pinned.sourceRunId,source_attempt:pinned.sourceAttempt,
    target_issue:pinned.targetIssueNumber,source_event:pinned.event,
    provider:'qwen',issue_contract_pass:true,
    owner_trigger_verified:true,source_main_ancestry_confirmed:true,
    verified_risk_tier:'verification:scoped',
    source_job_id:927,source_sha:'a'.repeat(40),
    label_event_ids:[123,124],protected_e2e_selected_ids:pinned.expectedE2EIds,
  };
  const auditContext={
    issue:{number:pinned.acceptanceIssue},stage:'post-merge',
    ci_evidence:{authenticated_issue_audit_repair_readback:sourceProof},
  };
  const forged={
    criteria:[{criterion:pinned.criterion,result:'Pass',evidence:[
      {type:'workflow',value:'wrong successful run 42219064219 with skipped agent'}
    ],summary:'wrong run passed'}],
  };
  const fixed=verifiedIssueAuditCriterion(auditContext,forged);
  assert.deepEqual(fixed.criteria[0].evidence,[{
    type:'authenticated-issue-audit',
    value:'run '+pinned.sourceRunId+'/'+pinned.sourceAttempt+
      ', agent job 927, target #'+pinned.targetIssueNumber+
      ', source '+sourceProof.source_sha+
      ', owner-triggered main ancestor, tier verification:scoped'+
      ', verified canonical Issue/E2E and bot label writes',
  }]);
  assert.doesNotMatch(fixed.criteria[0].summary,/42219064219/);
  for(const invalid of [
    null,{...sourceProof,source_run_id:42219064219},
    {...sourceProof,target_issue:2855},
    {...sourceProof,source_job_id:0},
    {...sourceProof,source_attempt:2},
    {...sourceProof,label_event_ids:[]},
    {...sourceProof,owner_trigger_verified:false},
    {...sourceProof,source_main_ancestry_confirmed:false},
    {...sourceProof,verified_risk_tier:null},
    {...sourceProof,protected_e2e_selected_ids:['unrelated']},
  ])assert.throws(()=>verifiedIssueAuditCriterion({...auditContext,
    ci_evidence:{authenticated_issue_audit_repair_readback:invalid}},forged),
    /lacks authenticated exact-target/);
  assert.equal(verifiedIssueAuditCriterion({...auditContext,ci_evidence:null},{
    criteria:[{criterion:pinned.criterion,result:'Pending',evidence:[],summary:'Not proven'}],
  }).criteria[0].result,'Pending');

  // Live #42224832591: a historical source was attested by the dedicated
  // collector, but the model returned Pending solely because an unrelated
  // generic source_ancestry array was empty. The trusted exact-source proof
  // owns this historical assertion, so normalize it to Pass deterministically.
  const uncertain={criteria:[{
    criterion:pinned.criterion,result:'Pending',
    evidence:[{type:'workflow',value:'source_ancestry was empty'}],
    summary:'Model cannot infer historical ancestry from the generic list',
  }]};
  const proven=verifiedIssueAuditCriterion(auditContext,uncertain);
  assert.equal(proven.criteria[0].result,'Pass');
  assert.deepEqual(proven.criteria[0].evidence,fixed.criteria[0].evidence);
  const without=verifiedIssueAuditCriterion({...auditContext,ci_evidence:null},uncertain);
  assert.equal(without.criteria[0].result,'Pending');
  assert.equal(verifiedIssueAuditCriterion(auditContext,{
    criteria:[{criterion:pinned.criterion,result:'Fail',evidence:[],summary:'Contradictory live failure'}],
  }).criteria[0].result,'Fail');
  for(const tampered of [
    {...sourceProof,owner_trigger_verified:false},
    {...sourceProof,source_main_ancestry_confirmed:false},
    {...sourceProof,verified_risk_tier:'verification:integration'},
  ])assert.equal(verifiedIssueAuditCriterion({...auditContext,
    ci_evidence:{authenticated_issue_audit_repair_readback:tampered}},
    uncertain).criteria[0].result,'Pending');

  // #3843: An exact owner-command, Agent job and repaired target readback
  // can decide SC-03 independently; a model's unsupported Pass is rejected.
  const repair3843=ISSUE_AUDIT_3843_PROOF,repairSha='e50fa7672740164222c1168416c1e5784927847a';
  const completeProof={
    status:'authenticated-repair-readback',
    source_run_id:repair3843.sourceRunId,source_attempt:repair3843.sourceAttempt,
    target_issue:repair3843.targetIssueNumber,source_event:'workflow_dispatch',
    source_sha:repairSha,target_sha:repairSha,provider:'qwen',
    source_comment_id:repair3843.sourceCommentId,
    repair_comment_id:repair3843.repairCommentId,
    owner_trigger_verified:true,repair_ack_verified:true,
    issue_contract_pass:true,verified_risk_tier:'verification:integration',
    protected_e2e_rows:0,protected_e2e_selected_ids:[],
    protected_e2e_none_verified:true,label_event_ids:[1,2,3,4],
    source_job_id:42,
  };
  const repairedContext={issue:{number:repair3843.acceptanceIssue},
    target_ref:repairSha,stage:'post-merge',
    ci_evidence:{authenticated_issue_audit_3843_readback:completeProof}};
  const pendingRepair={criteria:[{criterion:'SC-03',result:'Pending',evidence:[],
    summary:'model cannot see the cross-Issue source Run'}]};
  assert.equal(verifiedIssueAudit3843Criterion(repairedContext,pendingRepair)
    .criteria[0].result,'Pass');
  assert.equal(verifiedIssueAudit3843Criterion({...repairedContext,ci_evidence:null},
    pendingRepair).criteria[0].result,'Pending');
  assert.throws(()=>verifiedIssueAudit3843Criterion(
    {...repairedContext,ci_evidence:null},{criteria:[{
      criterion:'SC-03',result:'Pass',evidence:[],summary:'untrusted claim'}]}),
    /lacks authenticated #3837/);
  for(const tampered of [
    {source_run_id:0},{target_issue:3843},{source_sha:'f'.repeat(40)},
    {source_comment_id:1},{repair_ack_verified:false},
    {protected_e2e_rows:1},{protected_e2e_none_verified:false},
    {label_event_ids:[]},
  ])assert.equal(verifiedIssueAudit3843Criterion({...repairedContext,
    ci_evidence:{authenticated_issue_audit_3843_readback:{...completeProof,...tampered}}},
    pendingRepair).criteria[0].result,'Pending');
  assert.equal(verifiedIssueAudit3843Criterion(repairedContext,{criteria:[{
    criterion:'SC-03',result:'Fail',evidence:[],summary:'trusted conflicting failure'}]})
    .criteria[0].result,'Fail');

  // #3545: a later read-only Agent on tooling PR #3540 cannot downgrade the
  // already accepted implementation PR #3529, even with a larger run ID.
  const hostingHead = '7c7d36f9456d901d252abcfbbe5d2a991f202ba7';
  const toolingHead = '06857762ece34cf9cbcd50c21454470ed39456f1';
  const prBody = fixtureBody()
    .replace('staging | Pending', 'pr | Pending')
    .replace('staging | Pass', 'pr | Pass');
  const prIssue = { ...issue, body: prBody };
  const first = normalizeAcceptanceResult(buildAcceptanceContext(prIssue, 'pr',
    {targetRef: hostingHead,runId: 43607237629}), {
    criteria:[{criterion:'SC-01',result:'Pass',
      evidence:'test: exact-head source aligned Web acceptance'}]}, 'agent-qwen');
  const accepted = applyAcceptanceResultToBody(prBody, first);
  const later = normalizeAcceptanceResult(buildAcceptanceContext(prIssue, 'pr',
    {targetRef: toolingHead,runId: 43611457037}), {
    criteria:[{criterion:'SC-01',result:'Fail',evidence:'test: unrelated source'}]},
  'agent-qwen');
  assert.throws(()=>applyAcceptanceResultToBody(accepted,later),
    /accepted PR source .* cannot be overwritten/);
  const properRetry = normalizeAcceptanceResult(buildAcceptanceContext(prIssue, 'pr',
    {targetRef: hostingHead,runId: 43611749900}), {
    criteria:[{criterion:'SC-01',result:'Pass',evidence:'test: recovered exact-head check'}]},
  'agent-qwen');
  assert.match(applyAcceptanceResultToBody(accepted,properRetry),/run 43611749900/);
  const sourcePr=(number,sha,body='Fixes #1360')=>({
    number,body,title:'fix (#1360)',head:{sha,repo:{full_name:'BestNathan/nession'}},
    base:{ref:'staging',repo:{full_name:'BestNathan/nession'}}});
  const compare={status:'ahead',ahead_by:1,behind_by:0,
    base_commit:{sha:hostingHead},merge_base_commit:{sha:hostingHead}};
  const proof={issue:1360,previous:hostingHead,next:toolingHead,
    repo:'BestNathan/nession',comparison:compare,
    previous_pulls:[sourcePr(3529,hostingHead)],
    next_pulls:[sourcePr(3540,toolingHead)]};
  assert.equal(verifiedPrSourceSupersession(1360,hostingHead,toolingHead,proof),false,
    'a later implementing PR must explicitly supersede the original');
  const successor={...sourcePr(3540,toolingHead,'Fixes #1360\nSupersedes #3529')};
  assert.equal(verifiedPrSourceSupersession(1360,hostingHead,toolingHead,
    {...proof,next_pulls:[successor]}),true);
  assert.match(applyAcceptanceResultToBody(accepted,later,
    {prSourceSupersession:{...proof,next_pulls:[successor]}}),/run 43611457037/);
  for(const bad of [
    {...proof,comparison:{...compare,behind_by:1},next_pulls:[successor]},
    {...proof,next_pulls:[{...successor,body:'Refs #1360\nSupersedes #3529',
      title:'tooling (#3479)'}]},
    {...proof,previous_pulls:[],next_pulls:[successor]},
    {...proof,next_pulls:[successor],issue:1361},
  ]) assert.equal(verifiedPrSourceSupersession(1360,hostingHead,toolingHead,bad),false);
  // #3581: GitHub evidence is projected and buffered. A large compare/PR
  // response overflowed the historical unbounded spawnSync buffer; the
  // collector must request only the needed fields and cap its child buffer.
  const savedRepo=process.env.GITHUB_REPOSITORY;
  process.env.GITHUB_REPOSITORY='BestNathan/nession';
  const evidenceCalls=[];
  const boundedEvidence=(args,options)=>{
    evidenceCalls.push({args,options});
    const path=args[1];
    assert.ok(args.includes('--jq'),'the evidence request must project only required fields: '+path);
    assert.equal(options?.maxBuffer,GITHUB_EVIDENCE_MAX_BUFFER,
      'the evidence child buffer must use the explicit safe cap');
    if(path.includes('/compare/')) return JSON.stringify(compare);
    if(path.endsWith('/pulls?per_page=100')) {
      return JSON.stringify(path.includes(hostingHead)
        ? [sourcePr(3529,hostingHead)] : [successor]);
    }
    throw new Error('unexpected evidence path '+path);
  };
  const live=livePrSourceSupersession(1360,hostingHead,toolingHead,boundedEvidence);
  assert.equal(live.comparison.ahead_by,1);
  assert.equal(live.previous_pulls.length,1);
  assert.equal(live.next_pulls.length,1);
  assert.equal(verifiedPrSourceSupersession(1360,hostingHead,toolingHead,live),true);
  assert.equal(evidenceCalls.length,3);
  // A response larger than the cap, invalid JSON, a missing comparison or an
  // incomplete PR page must fail closed instead of projecting fabricated
  // evidence.
  const enobufs=Object.assign(new Error('spawnSync gh ENOBUFS'),{code:'ENOBUFS'});
  assert.throws(()=>livePrSourceSupersession(1360,hostingHead,toolingHead,()=>{throw enobufs}),
    /exceeded the 8388608-byte bound/);
  assert.throws(()=>livePrSourceSupersession(1360,hostingHead,toolingHead,()=>'{"status":'),
    /truncated or not valid JSON/);
  const noCompare=args=>args[1].includes('/compare/')
    ? JSON.stringify({status:'ahead'}) : JSON.stringify([]);
  assert.throws(()=>livePrSourceSupersession(1360,hostingHead,toolingHead,noCompare),
    /incomplete: comparison metadata/);
  const hundred=Array.from({length:100},(_,index)=>sourcePr(4000+index,hostingHead));
  const fullPage=args=>args[1].includes('/compare/')
    ? JSON.stringify(compare) : JSON.stringify(hundred);
  assert.throws(()=>livePrSourceSupersession(1360,hostingHead,toolingHead,fullPage),
    /pagination is incomplete/);
  // Stale heads and mismatched repositories stay unverifiable.
  for(const stale of [
    {...proof,previous:'f'.repeat(40)},
    {...proof,next:'a'.repeat(40)},
    {...proof,next_pulls:[{...successor,head:{...successor.head,
      repo:{full_name:'Other/project'}}}]},
  ]) assert.equal(verifiedPrSourceSupersession(1360,hostingHead,toolingHead,stale),false);
  if(savedRepo===undefined) delete process.env.GITHUB_REPOSITORY;
  else process.env.GITHUB_REPOSITORY=savedRepo;
  const newer = passedBody.replace('run 100; ref abc123;', 'run 200; ref newer;');
  assert.throws(() => applyAcceptanceResultToBody(newer, pass), /newer acceptance run 200/);
  assert.equal(isSupersededRunError(new Error('SC-01 has newer acceptance run 200; refusing stale run 100')), true);
  assert.equal(isSupersededRunError(new Error('requirement contract changed after acceptance started; refusing stale result')), false);
  assert.equal(isSupersededRunError(new Error('SC-01 has newer acceptance run 200; refusing stale run 100; forged')), false);
  // Exact original Run may recover the wrong-head Pending, but never an old
  // same-head result, an untrusted method, a different Issue, or a Pending.
  const historyMarker='<!-- nession-convergence-batch:v1 branch=staging main='+
    '8352d3abb6f3c73b07db2fed1357566aa17f74b2 lane='+
    'f7e2d008ed497d85554b2aa88801f4d86177f873 head='+
    '91af0907d508224d55e469adfa6442f440b70432 -->';
  const recover={issue:2984,stage:'pre-merge',
    target_ref:'91af0907d508224d55e469adfa6442f440b70432',
    run_id:42461722784,source:'agent-qwen'};
  const wrongHeadEvidence='run 42567297018; ref '+
    '1fa2da8efcac407188bc7143f245721e45432bf1; source agent-qwen; unrelated PR';
  assert.equal(originalStagingPrRecovery(historyMarker,recover,'SC-01',
    wrongHeadEvidence,{result:'Pass'}),true);
  assert.equal(originalStagingPrRecovery(historyMarker,recover,'SC-01',
    wrongHeadEvidence,{result:'Pending'}),false);
  assert.equal(originalStagingPrRecovery(historyMarker,{...recover,issue:9999},
    'SC-01',wrongHeadEvidence,{result:'Pass'}),false);
  assert.equal(originalStagingPrRecovery(historyMarker,{...recover,run_id:42461722785},
    'SC-01',wrongHeadEvidence,{result:'Pass'}),false);
  assert.equal(originalStagingPrRecovery(historyMarker,recover,'SC-01',
    wrongHeadEvidence.replace('1fa2da8efcac407188bc7143f245721e45432bf1',
      recover.target_ref),{result:'Pass'}),false);
  assert.equal(originalStagingPrRecovery('unbound Issue',recover,'SC-01',
    wrongHeadEvidence,{result:'Pass'}),false);
  const changed = passedBody.replace('deterministic update works', 'changed wording');
  assert.throws(() => applyAcceptanceResultToBody(changed, pass), /contract changed/);

  const multiBody = fixtureBody().replace(
    '| SC-02 | post-merge | Pending | requires production deployment; verify after release |',
    '| SC-02 | staging | Pending | second staging criterion pending |',
  );
  const multiIssue = { ...issue, body: multiBody };
  const multiContext = buildAcceptanceContext(multiIssue, 'staging', {
    targetRef: 'a'.repeat(40),
    deployment: 'staging',
    runId: 300,
  });
  assert.deepEqual(multiContext.criteria.map((item) => item.criterion), ['SC-01', 'SC-02']);
  const caseRecord = {
    issue: 1360,
    criterion: 'SC-01',
    stage: 'staging',
    target_sha: 'a'.repeat(40),
    contract_sha256: multiContext.contract_sha256,
    execution_id: 'b'.repeat(64),
    case_tree_sha: 'c'.repeat(40),
    case_revision: 'a'.repeat(40),
    result: 'Pass',
    verifiers: [{
      type: 'runtime',
      result: 'Pass',
      summary: 'runtime proof',
      evidence: [{ type: 'runtime', value: 'proof=ok' }],
    }],
  };
  const caseProjection = normalizeAcceptanceCaseResult(multiContext, caseRecord);
  assert.deepEqual(caseProjection.selected_criteria, ['SC-01']);
  const partialBody = applyAcceptanceResultToBody(multiBody, caseProjection);
  assert.match(partialBody, /\| SC-01 \| staging \| Pass \| run 300;/);
  assert.match(partialBody, /\| SC-02 \| staging \| Pending \| second staging criterion pending \|/);
  assert.throws(
    () => applyAcceptanceResultToBody(multiBody, { ...caseProjection, selected_criteria: ['SC-99'] }),
    /unknown or belongs to another stage/,
  );

  const failedCase = {
    ...caseRecord,
    result: 'Fail',
    verifiers: [
      caseRecord.verifiers[0],
      { type: 'runtime', result: 'Fail', summary: 'macOS: socket rejected\n\n    at launchOld\r\n    at verify' },
    ],
  };
  const failedCaseProjection = normalizeAcceptanceCaseResult(multiContext, failedCase);
  assert.equal(failedCaseProjection.criteria[0].summary, 'runtime proof | macOS: socket rejected at launchOld at verify');
  assert.match(applyAcceptanceResultToBody(multiBody, failedCaseProjection), /\| SC-01 \| staging \| Fail \| run 300;/);
  assert.match(failedCase.verifiers[1].summary, /\n\n/);
  const unavailableCase = normalizeAcceptanceCaseResult(multiContext, {
    ...caseRecord,
    result: 'Error',
    infrastructure_error: 'runtime setup failed\rpermission denied',
  });
  assert.equal(unavailableCase.criteria[0].result, 'Pending');
  assert.equal(unavailableCase.criteria[0].summary, 'Acceptance Case infrastructure error: runtime setup failed permission denied');

  // Explicit SC plan: Agent-only and executable proofs are disjoint.
  // Deployed cases must NOT be verified merely by a main merged SHA.
  const plannedBody = fixtureBody().replace('## Product alignment', [
    '## Acceptance Plan', '',
    '\x60\x60\x60yaml',
    'acceptance:',
    '  SC-01:',
    '    when: merged',
    '    branch: staging',
    '    method: case',
    '  SC-02:',
    '    when: deployed',
    '    environment: production',
    '    method: case',
    '\x60\x60\x60', '', '## Product alignment',
  ].join('\n').replace(/\\x60/g, '\x60'));
  const plannedIssue = { ...issue, body: plannedBody };
  const agentOnly = buildAcceptanceContext(plannedIssue, 'staging', {
    targetRef: 'a'.repeat(40), runId: 400, method: 'agent',
  });
  const caseOnly = buildAcceptanceContext(plannedIssue, 'staging', {
    targetRef: 'a'.repeat(40), runId: 400, method: 'case',
  });
  assert.deepEqual(agentOnly.criteria, []);
  assert.deepEqual(caseOnly.criteria.map((entry) => entry.criterion), ['SC-01']);
  assert.notEqual(caseOnly.contract_sha256, staging.contract_sha256);
  const mainMergedCase = buildAcceptanceContext(plannedIssue, 'post-merge', {
    targetRef: 'b'.repeat(40), runId: 401, method: 'case',
  });
  assert.deepEqual(mainMergedCase.criteria, []);
  // A deployed run selects only the criteria bound to its exact environment,
  // and only when the caller supplies a trusted attested binding.
  const deployedContext = buildAcceptanceContext(plannedIssue, 'post-merge', {
    targetRef: 'b'.repeat(40), runId: 402, method: 'case',
    deploymentBinding: { environment_id: 'production', attested: true },
  });
  assert.deepEqual(deployedContext.criteria.map((entry) => entry.criterion), ['SC-02']);
  assert.equal(deployedContext.deployment_binding.environment_id, 'production');
  assert.deepEqual(buildAcceptanceContext(plannedIssue, 'post-merge', {
    targetRef: 'b'.repeat(40), runId: 403, method: 'case',
    deploymentBinding: { environment_id: 'production', attested: false },
  }).criteria, []);
  assert.deepEqual(buildAcceptanceContext(plannedIssue, 'post-merge', {
    targetRef: 'b'.repeat(40), runId: 404, method: 'case',
    deploymentBinding: { environment_id: 'staging-01', attested: true },
  }).criteria, []);
  // A deployed binding never selects branch-stage criteria as well.
  assert.deepEqual(buildAcceptanceContext(plannedIssue, 'staging', {
    targetRef: 'b'.repeat(40), runId: 405, method: 'case',
    deploymentBinding: { environment_id: 'production', attested: true },
  }).criteria, []);
  assert.throws(() => buildAcceptanceContext(plannedIssue, 'post-merge', {
    targetRef: 'b'.repeat(40), runId: 406, method: 'case',
    deploymentBinding: { environment_id: 'Bad Lane', attested: true },
  }), /deployment binding environment is invalid/);

  // #5586: resolveDeployedAgentBinding resolves attested staging/deployed records
  // for when: deployed + method: agent and fails closed when absent/unattested/mismatched.
  const deployedAgentSha = 'd'.repeat(40);
  const deployedAgentIssue = {
    number: 5586,
    body: [
      '## Success Criteria',
      '- [ ] SC-01 Staging deployed agent proof.',
      '- [ ] SC-02 Main merged agent proof.',
      '## Acceptance Plan',
      '```yaml',
      'acceptance:',
      '  SC-01:',
      '    when: deployed',
      '    environment: staging',
      '    method: agent',
      '  SC-02:',
      '    when: merged',
      '    branch: main',
      '    method: agent',
      '```',
      '## Acceptance Report',
      '| Criterion | Result | Evidence |',
      '|---|---|---|',
      '| SC-01 | Pending | - |',
      '| SC-02 | Pending | - |',
    ].join('\n'),
  };
  const stagingReceiptItem = {
    schema_version: 1,
    kind: 'nession_deployment_attestation',
    status: 'Attested',
    environment_id: 'staging',
    namespace: 'nession',
    cluster_context: 'home-k8s',
    gitops_revision: 'f'.repeat(40),
    observed_at: '2026-12-22T00:00:00Z',
    source_sha: deployedAgentSha,
    images: ['agent', 'server', 'ui'].map((role, idx) => ({
      role,
      declared_repository: 'ghcr.io/bestnathan/nession',
      repository: 'ghcr.io/bestnathan/nession',
      tag: role + '-ddddddd',
      digest: 'sha256:' + String(idx + 1).repeat(64),
    })),
    workloads: ['agent', 'server', 'ui'].map((role, idx) => ({
      role,
      name: 'nession-' + role,
      namespace: 'nession',
      uid: 'uid-' + role,
      generation: 3,
      observed_generation: 3,
      ready: true,
      image: 'ghcr.io/bestnathan/nession:' + role + '-ddddddd',
      image_id: 'ghcr.io/bestnathan/nession@sha256:' + String(idx + 1).repeat(64),
      declared_repository: 'ghcr.io/bestnathan/nession',
      repository: 'ghcr.io/bestnathan/nession',
      digest: 'sha256:' + String(idx + 1).repeat(64),
    })),
  };
  const validStagingRecord = {
    path: 'runs/2026-12-22/10-1/deployment/staging.json',
    record: enrichReceipt(stagingReceiptItem, {
      source: {
        repository: 'BestNathan/nession',
        run_id: 10,
        run_attempt: 1,
        workflow_id: 42,
        event: 'workflow_dispatch',
        head_sha: 'c'.repeat(40),
        head_branch: 'main',
      },
      workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/10',
      recordPath: 'runs/2026-12-22/10-1/deployment/staging.json',
    }),
  };
  const resolvedBinding = resolveDeployedAgentBinding('post-merge', 'staging', deployedAgentSha, {
    records: [validStagingRecord],
  });
  assert.equal(resolvedBinding?.environment_id, 'staging');
  assert.equal(resolvedBinding?.attested, true);
  const deployedAgentCtx = buildAcceptanceContext(deployedAgentIssue, 'post-merge', {
    targetRef: deployedAgentSha, runId: 407, method: 'agent', deployment: 'staging',
    deploymentBinding: resolvedBinding,
  });
  assert.deepEqual(deployedAgentCtx.criteria.map(c => c.criterion), ['SC-01']);
  const deployedAgentNorm = normalizeAcceptanceResult(deployedAgentCtx, {
    criteria: [{ criterion: 'SC-01', result: 'Pass', evidence: [{ type: 'workflow', value: 'staging-attested' }], summary: 'Verified on attested staging' }],
  }, 'agent-qwen');
  const deployedAgentApplied = applyAcceptanceResultToBody(deployedAgentIssue.body, deployedAgentNorm, {
    deploymentBinding: resolvedBinding,
  });
  assert.match(deployedAgentApplied, /\| SC-01 \| Pass \|/);
  assert.throws(() => applyAcceptanceResultToBody(deployedAgentIssue.body, deployedAgentNorm, {
    deploymentBinding: null,
  }), /does not match authenticated Acceptance Plan proof source/);
  assert.equal(resolveDeployedAgentBinding('post-merge', 'staging', deployedAgentSha, { records: [] }), null);
  assert.equal(resolveDeployedAgentBinding('post-merge', 'production', deployedAgentSha, { records: [validStagingRecord] }), null);
  assert.equal(resolveDeployedAgentBinding('post-merge', 'staging', 'c'.repeat(40), { records: [validStagingRecord] }), null);
  assert.equal(resolveDeployedAgentBinding('pr', 'staging', deployedAgentSha, { records: [validStagingRecord] }), null);

  // The Case runner emits the same deployment block the ingester validates.
  const deploymentFixture = {
    environment_id: 'staging-01', attested: true,
    attestation_execution_id: 'e'.repeat(64),
    gitops_revision: 'f'.repeat(40),
    image_digests: {
      agent: 'sha256:' + '1'.repeat(64),
      server: 'sha256:' + '2'.repeat(64),
      ui: 'sha256:' + '3'.repeat(64),
    },
  };
  const boundRecord = deploymentRecord(deploymentFixture, 'b'.repeat(40));
  assert.equal(boundRecord.environment_id, 'staging-01');
  assert.equal(boundRecord.deployed_source_sha, 'b'.repeat(40));
  assert.equal(deploymentRecord(null, 'b'.repeat(40)), null);
  assert.throws(() => deploymentRecord({ ...deploymentFixture, attested: false }, 'b'.repeat(40)),
    /must be attested/);
  assert.throws(() => deploymentRecord({ ...deploymentFixture, image_digests: { agent: 'latest' } },
    'b'.repeat(40)), /not immutable/);
  assert.throws(() => deploymentRecord({ ...deploymentFixture, gitops_revision: 'short' },
    'b'.repeat(40)), /40-character/);
  assert.throws(() => normalizeAcceptanceCaseResult(agentOnly, {
    issue: 1360, stage: 'staging', criterion: 'SC-01',
    contract_sha256: agentOnly.contract_sha256, target_sha: agentOnly.target_ref,
  }), /criterion is absent/);

  const mixedBody = plannedBody
    .replace('| SC-02 | post-merge | Pending |', '| SC-02 | staging | Pending |')
    .replace('    method: case\n  SC-02:', '    method: agent\n  SC-02:')
    .replace('    when: deployed\n    environment: production\n    method: case',
      '    when: merged\n    branch: staging\n    method: case');
  const mixedIssue = { ...issue, body: mixedBody };
  const mixedAgent = buildAcceptanceContext(mixedIssue, 'staging', {
    targetRef: 'c'.repeat(40), runId: 420, method: 'agent',
  });
  const mixedCase = buildAcceptanceContext(mixedIssue, 'staging', {
    targetRef: 'c'.repeat(40), runId: 421, method: 'case',
  });
  assert.deepEqual(mixedAgent.criteria.map((x) => x.criterion), ['SC-01']);
  assert.deepEqual(mixedCase.criteria.map((x) => x.criterion), ['SC-02']);
  const mixedAgentResult = normalizeAcceptanceResult(mixedAgent, {
    criteria: [{ criterion: 'SC-01', result: 'Pass', evidence: 'test: exact SHA static proof' }],
  }, 'agent-cursor');
  assert.deepEqual(mixedAgentResult.selected_criteria, ['SC-01']);
  const mixedAgentBody = applyAcceptanceResultToBody(mixedBody, mixedAgentResult);
  assert.match(mixedAgentBody, /\| SC-02 \| staging \| Pending \|/);
  const forgedCase = normalizeAcceptanceResult(mixedCase, {
    criteria: [{ criterion: 'SC-02', result: 'Pass', evidence: 'test: runtime execution proof' }],
  }, 'agent-cursor');
  assert.throws(() => applyAcceptanceResultToBody(mixedAgentBody, forgedCase), /selected method does not match/);
  const mixedCaseResult = { ...forgedCase, source: 'case-runner' };
  const fullyAccepted = applyAcceptanceResultToBody(mixedAgentBody, mixedCaseResult);
  assert.match(fullyAccepted, /\| SC-01 \| staging \| Pass \|/);
  assert.match(fullyAccepted, /\| SC-02 \| staging \| Pass \|/);

  // Plan is the only source of timing/method in the canonical v2 format.
  // The read-only plan and trusted projector must derive exactly the same
  // compatibility stage as the old explicit four-column representation.
  const v2Body = mixedBody
    .replace('| Criterion | Stage | Result | Evidence |', '| Criterion | Result | Evidence |')
    .replace('|---|---|---|---|', '|---|---|---|')
    .replace('| SC-01 | staging | Pending |', '| SC-01 | Pending |')
    .replace('| SC-02 | staging | Pending |', '| SC-02 | Pending |');
  const v2Issue = { ...issue, body: v2Body };
  const v2Agent = buildAcceptanceContext(v2Issue, 'staging', {
    targetRef: 'c'.repeat(40), runId: 420, method: 'agent',
  });
  const v2Case = buildAcceptanceContext(v2Issue, 'staging', {
    targetRef: 'c'.repeat(40), runId: 421, method: 'case',
  });
  assert.equal(v2Agent.contract_sha256, mixedAgent.contract_sha256);
  assert.equal(v2Case.contract_sha256, mixedCase.contract_sha256);
  assert.deepEqual(v2Agent.criteria.map((x) => x.criterion), ['SC-01']);
  assert.deepEqual(v2Case.criteria.map((x) => x.criterion), ['SC-02']);
  const v2Accepted = applyAcceptanceResultToBody(v2Body,
    normalizeAcceptanceResult(v2Agent, {
      criteria: [{ criterion: 'SC-01', result: 'Pass', evidence: 'test: source and CI tied to SHA' }],
    }, 'agent-cursor'));
  assert.match(v2Accepted, /\| SC-01 \| Pass \| run 420;/);
  assert.match(v2Accepted, /\| SC-02 \| Pending \|/);
  assert.doesNotMatch(v2Accepted, /\| SC-01 \| staging \|/);
  assert.throws(() => applyAcceptanceResultToBody(v2Body,
    normalizeAcceptanceResult(v2Agent, {
      criteria: [{ criterion: 'SC-01', result: 'Pass', evidence: 'test: source and CI tied to SHA' }],
    }, 'case-runner')), /selected method does not match/);

  // The projector must not accept a raw Pass without a source-bound Web
  // execution receipt; pure static SCs keep their normal source-proof path.
  // Here a text claim is intentional: 'source' is reserved for a declared,
  // pinned orphan-branch manifest, independently rejected by #3068's owner.
  const webBody = fixtureBody()
    .replace('SC-01 deterministic update works',
      'SC-01 A deterministic integration test records Web navigation requests and verifies retries')
    .replace('## Product alignment', 'Scenario: Web integration fixtures\n\n## Product alignment')
    .replace('| SC-01 | staging |', '| SC-01 | pr |');
  const webIssue = { ...issue, body: webBody };
  const webContext = buildAcceptanceContext(webIssue, 'pr', {
    targetRef: 'a'.repeat(40), runId: 700, method: 'agent',
  });
  const rawWebPass = normalizeAcceptanceResult(webContext, {
    criteria: [{ criterion: 'SC-01', result: 'Pass',
      evidence: [{ type: 'text', value: 'Code inspection alone is not an authenticated exact-head Web Quality receipt' }] }],
  }, 'agent-cursor');
  assert.throws(() => applyAcceptanceResultToBody(webBody, rawWebPass),
    /lacks authenticated exact-head Web Quality receipt/);
  const downgraded = enforcePrWebQuality(webContext, rawWebPass);
  assert.equal(downgraded.criteria[0].result, 'Pending');
  assert.match(applyAcceptanceResultToBody(webBody, downgraded),
    /\| SC-01 \| pr \| Pending \|/);
  // The same barrier applies to an explicit exact-head Rust Quality
  // obligation: source review alone cannot project Pass (#3584 SC-02).
  const rustBody = fixtureBody()
    .replace('SC-01 deterministic update works',
      'SC-01 Exact-head Rust coverage/Quality on the repair PR completes successfully')
    .replace('| SC-01 | staging |', '| SC-01 | pr |');
  const rustBodyContext = buildAcceptanceContext({ ...issue, body: rustBody }, 'pr', {
    targetRef: 'a'.repeat(40), runId: 701, method: 'agent',
  });
  const rawRustPass = normalizeAcceptanceResult(rustBodyContext, {
    criteria: [{ criterion: 'SC-01', result: 'Pass',
      evidence: [{ type: 'text', value: 'Source inspection is not an exact-head Rust Quality receipt' }] }],
  }, 'agent-cursor');
  assert.throws(() => applyAcceptanceResultToBody(rustBody, rawRustPass),
    /lacks authenticated exact-head Rust Quality receipt/);
  const rustDowngraded = enforcePrRustQuality(rustBodyContext, rawRustPass);
  assert.equal(rustDowngraded.criteria[0].result, 'Pending');
  assert.match(applyAcceptanceResultToBody(rustBody, rustDowngraded),
    /\| SC-01 \| pr \| Pending \|/);

  // A green publisher job must never be projected as a live failure->Bug Pass.
  const failureText='Full Regression failed exact-Main-SHA observations enter deduplicated Bug repair flow';
  assert.equal(requiresLiveFullFailureProof(failureText),true);
  const failureContext={stage:'post-merge',criteria:[{criterion:'SC-03',text:failureText}],
    ci_evidence:{verified_live_main_full_failure_publication:{status:'Pending',
      reason:'missing authenticated failed Main Full source'}}};
  const fakePublisher={criteria:[{criterion:'SC-03',result:'Pass',
    evidence:[{type:'workflow',value:'successful Acceptance / E2E Failure Bug push run'}],
    summary:'live publication proved'}]};
  assert.equal(enforceLiveFullFailure(failureContext,fakePublisher).criteria[0].result,'Pending');
  assert.equal(enforceLiveFullFailure({...failureContext,ci_evidence:null},fakePublisher)
    .criteria[0].result,'Pending');
  // Existing acceptance-executor-selftest Gate also exercises the exact-PR
  // collector. These fixtures run without GitHub secrets or network calls.
  execFileSync(process.execPath,
    [fileURLToPath(new URL('./acceptance-pr-web-quality-receipt.mjs',import.meta.url)),'self-test'],
    {stdio:'inherit'});
  execFileSync(process.execPath,
    [fileURLToPath(new URL('./acceptance-staging-batch-pr-evidence.mjs',import.meta.url)),'self-test'],
    {stdio:'inherit'});
  execFileSync(process.execPath,
    [fileURLToPath(new URL('./acceptance-pr-quality-waker.mjs',import.meta.url)),'self-test'],
    {stdio:'inherit'});
  execFileSync(process.execPath,
    [fileURLToPath(new URL('./evidence/selftest.mjs',import.meta.url))],
    {stdio:'inherit'});
  console.log('acceptance-executor self-test: legacy, mixed-method and provenance cases passed');
}

function usage() {
  return 'usage: acceptance-executor.mjs <self-test|prepare ISSUE STAGE TARGET_REF OUT [DEPLOYMENT] [CI_EVIDENCE_JSON]|normalize-result CONTEXT RAW OUT SOURCE|apply ISSUE RESULT|verify-zero-pending ISSUE RESULT>';
}

async function main() {
  const [command, ...args] = process.argv.slice(2);
  if (command === 'self-test') return selfTest();
  if (command === 'prepare') {
    if (args.length < 4) throw new Error(usage());
    return await prepareCommand(Number(args[0]), args[1], args[2], args[3], args[4], args[5]);
  }
  if (command === 'normalize-result') {
    if (args.length < 4) throw new Error(usage());
    return normalizeCommand(args[0], args[1], args[2], args[3]);
  }
  if (command === 'apply') {
    if (args.length < 2) throw new Error(usage());
    return applyCommand(Number(args[0]), args[1]);
  }
  if (command === 'verify-zero-pending') {
    if (args.length < 2) throw new Error(usage());
    return verifyZeroPendingCommand(Number(args[0]), args[1]);
  }
  throw new Error(usage());
}

if (import.meta.url === 'file://' + process.argv[1]) {
  try {
    await main();
  } catch (error) {
    console.error(error instanceof Error ? (error.stack ?? error.message) : error);
    process.exitCode = 1;
  }
}
