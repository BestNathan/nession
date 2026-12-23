import {readActivationHealth, readPinnedMainQuality} from '../ci/quality-plan-review.mjs';
import {collectQualityHistory} from './quality-history.mjs';
import {collectAutomaticRegistryHistory} from './quality-registry-history.mjs';
import {readProtectedPreflightReplay} from './quality-preflight-replay.mjs';
import {readWorkflowJob,readWorkflowJobLogs} from './workflow-job.mjs';
import {readClosureReadback} from './closure-readback.mjs';
import {readSchedulerDeliveryEvidence} from './scheduler-delivery.mjs';
import {readV2LifecycleReadback} from './v2-lifecycle-readback.mjs';
import {readProtectedAdmission, readProtectedAdmissionControls} from './protected-admission-readback.mjs';
import {readClosureCanaries, readOriginalPrRecovery} from './closure-canary-readback.mjs';
import { readDeployedCaseRejections, readDeploymentReceiptReplay, readDeploymentDemandControls, readDeployedCaseDemandReuse, readIssueSessionCaseReadback } from './deployed-case-readback.mjs';
import {readDeploymentWriteRecovery, readLifecycleControlsAndHistory} from './deployment-lifecycle-readback.mjs';
import {downloadedResult} from '../acceptance-cross-issue-receipt.mjs';
// Typed historical source codecs (#4892).
//
// A codec re-authenticates one historical receipt from its immutable source
// identity (GitHub Run/Attempt/Job/Artifact, Git object, Store bytes). Codecs
// are called only through a data binding in bindings.mjs. They do not select
// their own Issue scope and they never project an SC verdict.
//
// Each codec returns either:
//   - a receipt value (stored under the binding's legacy field), or
//   - { value, fields?, pagesMigrationReceipt? } when one receipt must also
//     feed a typed provider observation.
// Returning null/undefined/no entries means "the source does not prove this
// binding for the exact target"; that is a skip, not a fabricated success.

import { execFileSync, spawnSync } from 'node:child_process';
import { collectVerifiedPrQualityCost, collectSecretRoutingQuality }
  from '../acceptance-pr-quality-cost-study.mjs';
import { collectOriginalQwenReview }
  from '../acceptance-qwen-3001-pr-evidence.mjs';
import { collectOriginalStagingPr }
  from '../acceptance-staging-batch-pr-evidence.mjs';
import { collect as collectPrPagesE2E }
  from '../acceptance-pr-pages-e2e-evidence.mjs';
import { collect as collectPrPagesMigration }
  from '../acceptance-pr-pages-migration-evidence.mjs';
import { collectPrRegressionEvidence }
  from '../acceptance-4117-pr-evidence.mjs';
import {
  collectVerifiedAgentTelemetryRecords,
  collectAuthenticatedReplayDenials,
  collectHistoricalReporterE2eRerun,
} from '../acceptance-ci-evidence.mjs';
import { collectHistoricalRecovery } from '../acceptance-telemetry-recovery-proof.mjs';
import { collectWorkflowRegressions }
  from '../acceptance-telemetry-regression-proof.mjs';
import { collectRunStoreFixtureEvidence }
  from '../acceptance-run-store-fixture-evidence.mjs';
import { collectAuthenticatedAgentFixture }
  from '../acceptance-run-store-agent-fixture-evidence.mjs';
import { collectCasMatrixEvidence }
  from '../acceptance-run-store-cas-evidence.mjs';
import { collectAuthenticatedCheckpoint }
  from '../acceptance-run-store-checkpoint-evidence.mjs';
import { collectAuthenticatedAudit }
  from '../acceptance-run-store-audit-evidence.mjs';
import { collectFiveModeAcceptanceEvidence }
  from '../acceptance-run-store-five-mode-evidence.mjs';
import { collectDevelopmentReadback }
  from '../acceptance-development-readback.mjs';
import {
  collectIssueAuditReadback,
  SIDEBAR_AUDIT_REPAIR_PROOF,
  ISSUE_AUDIT_3843_PROOF,
} from '../acceptance-issue-audit-readback.mjs';
import { collectStagingAcrEvidence } from '../acceptance-staging-acr-readback.mjs';
import { collectPublicPagesObservation }
  from '../acceptance-pages-deployment-receipt.mjs';
import { collectPublicPagesE2E } from '../acceptance-pages-e2e-readback.mjs';
import { collectPublicPagesLineage } from '../acceptance-pages-lineage-readback.mjs';
import { collectPublicWorkflowPublications }
  from '../acceptance-pages-workflow-receipt.mjs';
import { collectPagesMigrationPublications }
  from '../acceptance-pages-migration-publication.mjs';
import { collectKnowledgePublication }
  from '../acceptance-knowledge-publisher-evidence.mjs';
import { collectKnowledgeProposalCleanup }
  from '../acceptance-knowledge-proposal-cleanup-evidence.mjs';
import { collectKnowledgeWriter2358 } from '../acceptance-knowledge-writer-2358.mjs';
import {
  collectExternalRuntime5095,
  collectExternalRuntime5096,
} from '../acceptance-external-runtime-5095-5096.mjs';
import { collectExternalRuntime5554 } from '../acceptance-external-runtime-5554.mjs';
import { collectExternalRuntime5546 } from '../acceptance-external-runtime-5546.mjs';
import { collectSandbox3145 } from '../acceptance-knowledge-sandbox-3145.mjs';
import { collectToolchain4160 } from '../acceptance-toolchain-4160-evidence.mjs';
import { collectToolchain4241 } from '../acceptance-toolchain-4241-evidence.mjs';
import { collectReplacement4253 }
  from '../acceptance-replacement-4253-readback.mjs';
import { collectConflictProbe4124 }
  from '../acceptance-conflict-probe-4124-evidence.mjs';
import { collectExactStagingBatchProof }
  from '../acceptance-staging-history-proof.mjs';
import { collectConvergenceWriter4059 }
  from '../acceptance-convergence-writer-4137.mjs';
import { collectAuthenticatedQwenChain }
  from '../acceptance-qwen-chain-evidence.mjs';
import { collectQwen3433Recovery } from '../acceptance-qwen-3433-recovery.mjs';
import { collectQwen4174 } from '../acceptance-qwen-4174-recovery.mjs';
import { collectQwen4192Premodel }
  from '../acceptance-qwen-4192-premodel-recovery.mjs';
import { collectOriginalCompositeReviewer4012 }
  from '../acceptance-qwen-4012-reviewer-history.mjs';
import { collectE2eWakeReceipts } from '../acceptance-postrun-e2e-receipt.mjs';
import { collectRoutingProof } from '../acceptance-routing-proof.mjs';
import { collectRelatedBugCompletion }
  from '../acceptance-bug-bootstrap-receipt.mjs';
import { collectHistoricalBrowserDesignProof }
  from '../acceptance-browser-design-history.mjs';
import { collectVerifiedCiCostStudy } from '../acceptance-ci-cost-study.mjs';
import { collectQualityProbe4672 } from '../acceptance-quality-probe-4672.mjs';
import { collectQualityPolicyReadback } from '../acceptance-quality-policy-readback.mjs';
import { collectQualityAssociationReadback } from './quality-association-readback.mjs';
import {
  collectMetricsReplayLineage,
  collectMetricsReplayAdmissionProof,
} from '../acceptance-metrics-replay-proof.mjs';
import { collect4342AuditMetrics }
  from '../acceptance-4342-metrics-evidence.mjs';
import { collect4342PostStoreDelivery }
  from '../acceptance-4342-downstream-evidence.mjs';
import { collect4342HistoricalMetrics }
  from '../acceptance-4342-historical-evidence.mjs';

function tokenFromEnv() {
  return process.env.GITHUB_TOKEN || process.env.GH_TOKEN || '';
}

function git(workspace, ...args) {
  return execFileSync('git', ['-C', workspace, ...args], {
    encoding: 'utf8', timeout: 20000, maxBuffer: 4 * 1024 * 1024,
  });
}

function isAncestor(workspace) {
  return (source, target) => {
    const result = spawnSync('git', ['-C', workspace, 'merge-base', '--is-ancestor',
      source, target], { encoding: 'utf8', timeout: 20000 });
    return !result.error && result.status === 0;
  };
}

function sourceUnchanged(workspace) {
  return (source, target, paths) => {
    const result = spawnSync('git', ['-C', workspace, 'diff', '--quiet',
      source, target, '--', ...paths], { stdio: 'ignore', timeout: 20000 });
    return !result.error && result.status === 0;
  };
}

function requireWorkspace(context) {
  if (!context.workspace) throw new Error('typed source binding requires a trusted workspace');
  return context.workspace;
}

const CODECS = new Map([
  ['workflow-job', readWorkflowJob],
  ['workflow-job-log', readWorkflowJobLogs],
  ['closure-readback', readClosureReadback],
  ['protected-admission', async ctx => readProtectedAdmission(ctx, await readClosureReadback({
    ...ctx, binding: {observation: ctx.binding.observation.pendingClosure},
  }))],
  ['protected-admission-controls', readProtectedAdmissionControls],
  ['deployed-case-rejections', readDeployedCaseRejections],
  ['deployment-receipt-replay', readDeploymentReceiptReplay],
  ['deployment-demand-controls', readDeploymentDemandControls],
  ['deployed-case-demand-reuse', readDeployedCaseDemandReuse],
  ['issue-session-case-readback', readIssueSessionCaseReadback],
  ['deployment-lifecycle-recovery', async ctx => {
    const {pending, stale, recovered} = ctx.binding.observation;
    const [pendingReceipt, staleReceipt, recoveredReceipt] = await Promise.all([pending, stale, recovered]
      .map(entry => readClosureReadback({...ctx, sha: entry.checkout, binding: {observation: entry}})));
    return readDeploymentWriteRecovery(ctx, {pending: pendingReceipt, stale: staleReceipt, recovered: recoveredReceipt});
  }],
  ['lifecycle-controls-and-history', async ctx => {
    const {controls, history} = ctx.binding.observation;
    const [fixture, closure] = await Promise.all([
      readDeployedCaseRejections({...ctx, sha: controls.quality.head, binding: {observation: controls}}),
      readClosureReadback({...ctx, sha: history.checkout, binding: {observation: history.closure}}),
    ]);
    return readLifecycleControlsAndHistory(ctx, {fixture, closure});
  }],
  ['non-deployed-closure-canary', async ctx => {
    const [pending, closed] = await Promise.all(['pending', 'closed'].map(phase =>
      readClosureReadback({...ctx, binding: {observation: ctx.binding.observation[phase]}})));
    return readClosureCanaries(ctx, pending, closed);
  }],
  ['original-pr-head-recovery', ctx => readOriginalPrRecovery(ctx, (repository, artifact) =>
    downloadedResult(repository, artifact, process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN))],
  ['quality-attempt', ctx => collectQualityHistory(ctx)],
  ['quality-registry-history', ctx => collectAutomaticRegistryHistory(ctx, {readHealth:readPinnedMainQuality})],
  ['protected-quality-preflight', ctx => readProtectedPreflightReplay(ctx)],
  ['quality-activation', async ctx => {
    const {activation, ...locator} = ctx.binding.observation;
    const prefix = '/repos/' + ctx.repository;
    const ancestry = await ctx.get(prefix + '/compare/' + activation + '...' + ctx.sha + '?per_page=1');
    if (ancestry.merge_base_commit?.sha !== activation) return null;
    const receipt = await readActivationHealth(locator, ctx.get);
    if (receipt.activePolicy !== activation) throw Error('activation differs from registered evidence');
    return {head_sha:activation, ...receipt};
  }],
  ['pr-quality-cost', async (ctx) => collectVerifiedPrQualityCost({
    repo: ctx.repository,
    issueNumber: ctx.issueNumber,
    stage: ctx.binding.codec_stage ?? ctx.stage,
    targetSha: ctx.sha,
    get: ctx.get,
    getText: ctx.getText,
  })],

  ['pr-secret-routing', async (ctx) => collectSecretRoutingQuality({
    repo: ctx.repository,
    issueNumber: ctx.issueNumber,
    stage: ctx.binding.codec_stage ?? ctx.stage,
    targetSha: ctx.sha,
    get: ctx.get,
    getText: ctx.getText,
  })],

  ['qwen-3001', async (ctx) => collectOriginalQwenReview({
    repo: ctx.repository,
    issue: ctx.issueNumber,
    stage: ctx.binding.codec_stage ?? ctx.stage,
    targetSha: ctx.sha,
    get: ctx.get,
  })],

  ['pr-browser-repair', async (ctx) => collectPrRegressionEvidence({
    root: requireWorkspace(ctx),
    token: tokenFromEnv(),
    issueNumber: ctx.issueNumber,
    stage: ctx.stage,
  })],

  ['pr-pages-protocol', async (ctx) => {
    const receipt = await collectPrPagesE2E({
      root: requireWorkspace(ctx),
      token: tokenFromEnv(),
      issueNumber: ctx.issueNumber,
      stage: ctx.binding.codec_stage ?? ctx.stage,
    });
    return receipt?.verified_pr_pages_protocol_reference ?? null;
  }],

  ['pr-pages-migration', async (ctx) => {
    const receipt = await collectPrPagesMigration({
      root: requireWorkspace(ctx),
      token: tokenFromEnv(),
      issueNumber: ctx.issueNumber,
      stage: ctx.binding.codec_stage ?? ctx.stage,
    });
    return { value: receipt, pagesMigrationReceipt: receipt };
  }],

  ['original-staging-pr', async (ctx) => {
    const receipt = await collectOriginalStagingPr({
      issueNumber: ctx.issueNumber,
      stage: ctx.stage,
      targetSha: ctx.sha,
    });
    return receipt?.verified_original_staging_integration_pr ?? receipt;
  }],

  ['run-store-fixture', async (ctx) => collectRunStoreFixtureEvidence(
    ctx.repository, ctx.sha, ctx.directRuns, ctx.get)],

  ['run-store-agent-fixture', async (ctx) => collectAuthenticatedAgentFixture(
    ctx.repository, ctx.sha, ctx.directRuns, ctx.get)],

  ['run-store-cas', async (ctx) => collectCasMatrixEvidence(
    ctx.repository, ctx.sha, ctx.directRuns, ctx.get)],

  ['run-store-checkpoint', async (ctx) => collectAuthenticatedCheckpoint({
    repo: ctx.repository,
    sha: ctx.sha,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    githubSha: process.env.GITHUB_SHA,
    githubRef: process.env.GITHUB_REF,
  }, ctx.directRuns, ctx.get)],

  ['run-store-audit', async (ctx) => collectAuthenticatedAudit({
    repo: ctx.repository,
    sha: ctx.sha,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    githubSha: process.env.GITHUB_SHA,
    githubRef: process.env.GITHUB_REF,
  }, ctx.directRuns, ctx.get)],

  ['run-store-five-mode', async (ctx) => collectFiveModeAcceptanceEvidence({
    repo: ctx.repository,
    sha: ctx.sha,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    githubSha: process.env.GITHUB_SHA,
    githubRef: process.env.GITHUB_REF,
  })],

  ['metrics-replay-lineage', async (ctx) => {
    const workspace = requireWorkspace(ctx);
    return collectMetricsReplayLineage(ctx.repository, ctx.sha, workspace,
      ctx.get, ctx.getText);
  }],

  ['metrics-replay-denials', async (ctx) => collectAuthenticatedReplayDenials(
    ctx.repository, ctx.sha, ctx.directRuns, ctx.get, ctx.getText)],

  ['metrics-replay-admission', async (ctx) => {
    const workspace = requireWorkspace(ctx);
    return collectMetricsReplayAdmissionProof(ctx.repository, ctx.sha, workspace,
      ctx.get, ctx.getText);
  }],

  ['development-readback', async (ctx) => {
    const entries = await collectDevelopmentReadback({
      repo: ctx.repository,
      issue: ctx.issueNumber,
      stage: ctx.stage,
      targetSha: ctx.sha,
      workspace: requireWorkspace(ctx),
      get: ctx.get,
      readLog: ctx.getText,
    });
    return entries.length ? entries : null;
  }],

  ['qwen-chain', async (ctx) => collectAuthenticatedQwenChain({
    repo: ctx.repository,
    targetSha: ctx.sha,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    workspace: requireWorkspace(ctx),
    get: ctx.get,
    telemetryForRun: (runSha, run) => collectVerifiedAgentTelemetryRecords({
      metricsRoot: ctx.metricsRoot,
      repo: ctx.repository,
      sha: runSha,
      runs: [run],
    }),
  })],

  ['qwen-3433', async (ctx) => collectQwen3433Recovery({
    repo: ctx.repository,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    targetSha: ctx.sha,
    get: ctx.get,
  })],

  ['qwen-4174', async (ctx) => collectQwen4174({
    repo: ctx.repository,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    targetSha: ctx.sha,
    get: ctx.get,
  })],

  ['qwen-4192', async (ctx) => collectQwen4192Premodel({
    repo: ctx.repository,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    targetSha: ctx.sha,
    get: ctx.get,
  })],

  ['qwen-4012', async (ctx) => collectOriginalCompositeReviewer4012({
    repo: ctx.repository,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    targetSha: ctx.sha,
    get: ctx.get,
  })],

  ['issue-audit', async (ctx) => collectIssueAuditReadback({
    repo: ctx.repository,
    targetSha: ctx.sha,
    sourceRunId: 42176169666,
    targetIssueNumber: 2811,
    request: ctx.get,
    readLog: ctx.getText,
    isAncestor: isAncestor(requireWorkspace(ctx)),
    sourceUnchanged: sourceUnchanged(requireWorkspace(ctx)),
  })],

  ['issue-audit-sidebar', async (ctx) => collectIssueAuditReadback({
    repo: ctx.repository,
    targetSha: ctx.sha,
    sourceRunId: SIDEBAR_AUDIT_REPAIR_PROOF.sourceRunId,
    targetIssueNumber: SIDEBAR_AUDIT_REPAIR_PROOF.targetIssueNumber,
    proof: SIDEBAR_AUDIT_REPAIR_PROOF,
    request: ctx.get,
    readLog: ctx.getText,
    isAncestor: isAncestor(requireWorkspace(ctx)),
  })],

  ['issue-audit-3843', async (ctx) => collectIssueAuditReadback({
    repo: ctx.repository,
    targetSha: ctx.sha,
    sourceRunId: ISSUE_AUDIT_3843_PROOF.sourceRunId,
    targetIssueNumber: ISSUE_AUDIT_3843_PROOF.targetIssueNumber,
    proof: ISSUE_AUDIT_3843_PROOF,
    request: ctx.get,
    readLog: ctx.getText,
  })],

  ['convergence-writer', async (ctx) => {
    const receipt = await collectConvergenceWriter4059({
      repo: ctx.repository,
      targetSha: ctx.sha,
      runs: ctx.directRuns,
      get: ctx.get,
      getLog: ctx.getText,
    });
    if (!receipt) return null;
    return {
      fields: {
        authenticated_convergence_writer_4059: receipt,
        authenticated_native_convergence_admission: receipt,
      },
    };
  }],

  ['conflict-probe', async (ctx) => collectConflictProbe4124({
    repo: ctx.repository,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    targetSha: ctx.sha,
    get: ctx.get,
  })],

  ['staging-batch-proof', async (ctx) => collectExactStagingBatchProof({
    repo: ctx.repository,
    targetSha: ctx.sha,
    body: ctx.issueBody,
    get: ctx.get,
  })],

  ['staging-acr', async (ctx) => collectStagingAcrEvidence({
    repo: ctx.repository,
    sha: ctx.sha,
    get: ctx.get,
    getText: ctx.getText,
  })],

  ['pages-observation', async (ctx) => collectPublicPagesObservation(
    ctx.repository, ctx.sha, ctx.directRuns, ctx.get, ctx.getText)],

  ['pages-e2e', async (ctx) => collectPublicPagesE2E(
    ctx.repository, ctx.sha, ctx.directRuns, ctx.get, ctx.getText)],

  ['pages-lineage', async (ctx) => collectPublicPagesLineage(
    ctx.repository, ctx.sha, ctx.directRuns, ctx.get, ctx.getText)],

  ['pages-workflow', async (ctx) => collectPublicWorkflowPublications(
    ctx.repository, ctx.sha, ctx.directRuns, ctx.get, ctx.getText)],

  ['pages-migration-publication', async (ctx) => collectPagesMigrationPublications(
    ctx.repository, ctx.sha, ctx.directRuns, ctx.get, ctx.getText)],

  ['reporter-e2e-rerun', async (ctx) => collectHistoricalReporterE2eRerun(
    ctx.repository, ctx.issue, ctx.sha,
    { get: ctx.get, stage: ctx.stage })],

  ['telemetry-recovery', async (ctx) => collectHistoricalRecovery({
    repo: ctx.repository,
    issue: ctx.issue,
    stage: ctx.stage,
    targetSha: ctx.sha,
    workspace: ctx.workspace,
    metricsRoot: ctx.metricsRoot,
    request: ctx.get,
    readLog: ctx.getText,
    checkAncestor: ctx.checkAncestor,
  })],

  ['workflow-regressions', async (ctx) => collectWorkflowRegressions({
    repo: ctx.repository,
    issue: ctx.issue,
    stage: ctx.stage,
    targetSha: ctx.sha,
    workspace: ctx.workspace,
    request: ctx.get,
    checkAncestor: ctx.checkAncestor,
  })],

  ['e2e-wake', async (ctx) => collectE2eWakeReceipts({
    repo: ctx.repository,
    sha: ctx.sha,
    issue: ctx.issueNumber,
    get: ctx.get,
    getText: ctx.getText,
  })],

  ['routing-proof', async (ctx) => collectRoutingProof({
    repo: ctx.repository,
    sha: ctx.sha,
    get: ctx.get,
    getText: ctx.getText,
    issue: ctx.issueNumber,
  })],

  ['bug-completion', async (ctx) => collectRelatedBugCompletion(
    ctx.repository, ctx.issue, ctx.sha, ctx.get)],

  ['browser-design-history', async (ctx) => collectHistoricalBrowserDesignProof({
    repo: ctx.repository,
    issueNumber: ctx.issueNumber,
    get: ctx.get,
    getText: ctx.getText,
  })],

  ['knowledge-publication', async (ctx) => collectKnowledgePublication({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    issue: ctx.issueNumber,
    get: ctx.get,
    getLog: ctx.getText,
  })],

  ['knowledge-proposal-cleanup', async (ctx) => collectKnowledgeProposalCleanup({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    issue: ctx.issueNumber,
    get: ctx.get,
    getLog: ctx.getText,
  })],

  ['knowledge-writer-2358', async (ctx) => collectKnowledgeWriter2358({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    issue: ctx.issueNumber,
    get: ctx.get,
  })],
  ['external-runtime-5095', async (ctx) => collectExternalRuntime5095({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    get: ctx.get,
  })],
  ['external-runtime-5096', async (ctx) => collectExternalRuntime5096({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    get: ctx.get,
  })],
  ['external-runtime-5554', async (ctx) => collectExternalRuntime5554({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    get: ctx.get,
  })],
  ['external-runtime-5546', async (ctx) => collectExternalRuntime5546({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    get: ctx.get,
  })],

  ['knowledge-sandbox-3145', async (ctx) => collectSandbox3145({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    issue: ctx.issueNumber,
    get: ctx.get,
    getLog: ctx.getText,
  })],

  ['ci-cost-study', async (ctx) => collectVerifiedCiCostStudy({
    issueNumber: ctx.issueNumber,
    repo: ctx.repository,
    get: ctx.get,
    getText: ctx.getText,
  })],

  ['toolchain-4160', async (ctx) => collectToolchain4160({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    issue: ctx.issueNumber,
    get: ctx.get,
    getLog: ctx.getText,
  })],

  ['toolchain-4241', async (ctx) => collectToolchain4241({
    repo: ctx.repository,
    targetSha: ctx.sha,
    stage: ctx.stage,
    issue: ctx.issueNumber,
    get: ctx.get,
    getLog: ctx.getText,
  })],

  ['replacement-4253', async (ctx) => {
    const workspace = requireWorkspace(ctx);
    return collectReplacement4253({
      repo: ctx.repository,
      targetSha: ctx.sha,
      stage: ctx.stage,
      issue: ctx.issueNumber,
      get: ctx.get,
      getLog: ctx.getText,
      sourceUnchanged: sourceUnchanged(workspace),
    });
  }],

  ['quality-probe-4672', async (ctx) => collectQualityProbe4672({
    repo: ctx.repository,
    issue: ctx.issueNumber,
    stage: ctx.stage,
    targetSha: ctx.sha,
    get: ctx.get,
    getLog: ctx.getText,
  })],

  ['quality-policy-readback', async (ctx) => collectQualityPolicyReadback({
    repository: ctx.repository,
    sha: ctx.sha,
    get: ctx.get,
    binding: ctx.binding,
    issueNumber: ctx.issueNumber,
  })],

  ['quality-association-readback', async (ctx) => collectQualityAssociationReadback({
    repository: ctx.repository,
    sha: ctx.sha,
    get: ctx.get,
    binding: ctx.binding,
  })],

  ['metrics-4342-audit', async (ctx) => collect4342AuditMetrics({
    targetSha: ctx.sha,
    stage: ctx.stage,
    issue: ctx.issueNumber,
    workspace: requireWorkspace(ctx),
  })],

  ['metrics-4342-downstream', async (ctx) => collect4342PostStoreDelivery({
    sha: ctx.sha,
    stage: ctx.stage,
    issue: ctx.issueNumber,
    workspace: requireWorkspace(ctx),
  })],

  ['metrics-4342-history', async (ctx) => collect4342HistoricalMetrics({
    targetSha: ctx.sha,
    stage: ctx.stage,
    issue: ctx.issueNumber,
    workspace: requireWorkspace(ctx),
    metricsRoot: ctx.metricsRoot,
  })],

  ['scheduler-delivery', async (ctx) => readSchedulerDeliveryEvidence(ctx)],

  ['agent-v2-lifecycle-readback', async (ctx) => readV2LifecycleReadback(ctx)],
]);

export function getCodec(name) {
  return CODECS.get(name) ?? null;
}

export function codecNames() {
  return [...CODECS.keys()].sort();
}

// Execute the data bindings for one source family. Failures stay local to the
// binding and are surfaced in the provider observation; a failed historical
// proof can never be converted into an empty compatibility field.
// Normalize the three supported codec return shapes into one receipt value,
// the legacy compatibility fields it populates, and an optional typed Pages
// migration receipt. Exported so the mapping is fixture-tested directly.
export function resolveCodecResult(binding, result) {
  const wrapped = result !== null && typeof result === 'object' &&
    !Array.isArray(result) &&
    ('value' in result || result.fields || result.pagesMigrationReceipt);
  if (!wrapped) {
    return {
      value: result,
      fields: { [binding.field]: result },
      pagesMigrationReceipt: null,
    };
  }
  const value = 'value' in result
    ? result.value
    : Object.values(result.fields ?? {})[0];
  return {
    value,
    fields: result.fields ?? (value === undefined ? {} : { [binding.field]: value }),
    pagesMigrationReceipt: result.pagesMigrationReceipt ?? null,
  };
}

export async function executeBindings(family, query, context, bindings) {
  const fields = {};
  const results = [];
  const errors = [];
  for (const binding of bindings) {
    const codec = getCodec(binding.codec);
    if (!codec) {
      errors.push(binding.id + ': unregistered codec ' + binding.codec);
      continue;
    }
    if (binding.requires?.includes('workspace') && !context.workspace) {
      errors.push(binding.id + ': trusted workspace unavailable');
      continue;
    }
    try {
      const result = await codec({
        ...context,
        query,
        binding,
        stage: query.stage,
        repository: query.repository,
        sha: query.target_sha.toLowerCase(),
        issueNumber: query.issue_number,
      });
      if (result === null || result === undefined) {
        results.push({ binding_id: binding.id, status: 'not_applicable' });
        continue;
      }
      const resolved = resolveCodecResult(binding, result);
      if (resolved.value === null || resolved.value === undefined ||
          (Array.isArray(resolved.value) && resolved.value.length === 0)) {
        results.push({ binding_id: binding.id, status: 'not_applicable' });
        continue;
      }
      Object.assign(fields, resolved.fields);
      results.push({
        binding_id: binding.id,
        status: 'collected',
        value: resolved.value,
        evidence_kind: binding.evidence_kind ?? null,
        pages_migration_receipt: resolved.pagesMigrationReceipt,
      });
    } catch (error) {
      errors.push(binding.id + ': ' +
        (error instanceof Error ? error.message : String(error)));
    }
  }
  return { fields, results, errors };
}
