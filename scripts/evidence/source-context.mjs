// Shared trusted source snapshot for Evidence Providers (#4892).
// One request-local, read-only view of the GitHub Actions / Git / PR facts
// every provider needs. Providers never re-implement route selection and never
// read collector-specific files: they consume this context and their
// data-only bindings.
//
// Failure here is a real source failure: the bounded collector isolates it per
// provider observation instead of converting it into green/absent evidence.

import fs from 'node:fs';
import path from 'node:path';
import {
  workflowRunsForSha,
  collectExactHeadE2eSteps,
  collectSelectedE2eRunReceipts,
  collectNotRequiredE2eReceipts,
  collectAcceptanceBatchReceipts,
  collectFullGateProvisionReceipts,
  collectSourceAncestry,
  collectAncestryRuns,
  collectAncestryReceipts,
  checkGitAncestor,
  checkGitMergeCommit,
  collectPinnedProviderEvidence,
  collectImplementationGateEvidence,
  collectTargetPushE2eRuns,
  pinnedHistoricalOrchestratorIds,
  pinnedHistoricalProviderChains,
  attestHistoricalOrchestrator,
  attestHistoricalProviderChain,
  collectLaneEvidenceReceipts,
  attestExactHeadE2eSteps,
  parentEvidenceDiscovery,
  parentEvidenceEligible,
} from '../acceptance-ci-evidence.mjs';
import { parseIssueE2E } from '../issue-e2e-contract.mjs';
import {
  collectLinkedIssueE2EEvidence,
  collectHistoricalE2EForPull,
} from '../acceptance-e2e-lineage.mjs';
import { collectCrossIssueAcceptance } from '../acceptance-cross-issue-receipt.mjs';

const FULL_SHA = /^[a-f0-9]{40}$/;
const MAX_ASSOCIATED_PULLS = 5;

function repositoryFrom(query) {
  return String(query.repository ?? '');
}

function workspaceFrom(reader) {
  const explicit = reader?.workspace;
  if (typeof explicit === 'string' && explicit.trim()) return explicit.trim();
  const root = String(process.env.GITHUB_WORKSPACE ?? '').trim();
  if (!root) return null;
  const nested = path.join(root, 'workspace');
  if (fs.existsSync(nested)) return nested;
  return root;
}

// Artifact bindings authenticate their own subjects. Give them the same
// read-only transport and workspace without collecting unrelated run receipts.
export function sourceAccess(reader) {
  return {
    get: (apiPath) => reader.getJson(apiPath),
    getPublic: (apiPath) => reader.getPublicActionsJson(apiPath),
    getText: reader.getText ? (apiPath, max) => reader.getText(apiPath, max) : undefined,
    workspace: workspaceFrom(reader),
  };
}

function metricsRootFrom(reader) {
  const explicit = reader?.metricsRoot;
  if (typeof explicit === 'string' && explicit.trim()) return explicit.trim();
  const root = String(process.env.GITHUB_WORKSPACE ?? '').trim();
  if (!root) return null;
  return path.join(root, 'provider-metrics');
}

function checkAncestor(workspace, target, source) {
  return checkGitAncestor(workspace, target, source);
}

const contextCache = new WeakMap();

// The registry may invoke several providers concurrently. They all share one
// snapshot so GitHub is read once per query and provider isolation remains.
export function sourceContext(query, reader) {
  if (!reader || typeof reader !== 'object') {
    throw new Error('source context requires a trusted reader');
  }
  let entry = contextCache.get(reader);
  if (!entry) {
    entry = {};
    contextCache.set(reader, entry);
  }
  // A reader is reusable plumbing, not a query identity. Never serve one
  // query's snapshot to a different target/stage/Issue even if a caller
  // reuses the reader object.
  const key = [query.repository, query.target_sha, query.stage,
    query.issue_number ?? ''].join('|').toLowerCase();
  if (entry.key !== key) {
    entry.key = key;
    entry.promise = buildSourceContext(query, reader);
  }
  return entry.promise;
}

async function buildSourceContext(query, reader) {
  const repo = repositoryFrom(query);
  const sha = String(query.target_sha ?? '').toLowerCase();
  const stage = String(query.stage ?? '');
  if (!FULL_SHA.test(sha)) throw new Error('source context requires an exact target SHA');
  const issueNumber = Number.isSafeInteger(query.issue_number) && query.issue_number > 0
    ? query.issue_number
    : null;
  const { get, getPublic, getText, workspace } = sourceAccess(reader);
  // Prefer the complete Issue object (labels drive Full Regression policy).
  // A body-only reader (older callers) still works, but must not silently
  // erase labels from the issue the executor already fetched.
  const issue = reader.issue && typeof reader.issue === 'object'
    ? reader.issue
    : reader.issueBody && typeof reader.issueBody === 'string'
      ? { number: issueNumber, body: reader.issueBody }
      : issueNumber
        ? await get('/repos/' + repo + '/issues/' + issueNumber)
        : null;

  const directRuns = await workflowRunsForSha(repo, sha, get);
  const rawPulls = await get('/repos/' + repo + '/commits/' + sha + '/pulls?per_page=10');
  const pulls = (Array.isArray(rawPulls) ? rawPulls : [])
    .filter((pull) => pull?.head?.sha)
    .slice(0, MAX_ASSOCIATED_PULLS);

  const pullRunsBySha = new Map();
  for (const pull of pulls) {
    const headSha = String(pull.head.sha);
    if (!pullRunsBySha.has(headSha)) {
      pullRunsBySha.set(headSha, await workflowRunsForSha(repo, headSha, get));
    }
  }

  const selectedRunReceiptsBySha = new Map();
  const notRequiredRunReceiptsBySha = new Map();
  const exactHeadStepsBySha = new Map();
  const batchReceiptsBySha = new Map();
  for (const [headSha, runs] of pullRunsBySha) {
    selectedRunReceiptsBySha.set(headSha,
      await collectSelectedE2eRunReceipts(repo, headSha, runs, get));
    notRequiredRunReceiptsBySha.set(headSha,
      await collectNotRequiredE2eReceipts(repo, headSha, runs, get));
    exactHeadStepsBySha.set(headSha,
      await collectExactHeadE2eSteps(repo, headSha, runs, get));
    batchReceiptsBySha.set(headSha,
      await collectAcceptanceBatchReceipts(repo, headSha, runs, get));
  }

  const exactHeadE2eSteps = await collectExactHeadE2eSteps(repo, sha, directRuns, get);
  const selectedRunReceipts = await collectSelectedE2eRunReceipts(repo, sha, directRuns, get);
  const notRequiredRunReceipts = await collectNotRequiredE2eReceipts(repo, sha, directRuns, get);
  const fullGateProvisionReceipts = await collectFullGateProvisionReceipts(repo, sha, directRuns, get);
  const acceptanceBatchReceipts = await collectAcceptanceBatchReceipts(repo, sha, directRuns, get);

  const metricsRoot = metricsRootFrom(reader);
  const ancestry = workspace && issue
    ? await collectSourceAncestry(repo, workspace, sha, { issueNumber, issue, get })
    : { ancestry: [], pinnedRunIds: [] };
  const sourceAncestry = ancestry.ancestry;
  const ancestryRuns = workspace
    ? await collectAncestryRuns(repo, sourceAncestry, sha,
        (repoName, wanted) => workflowRunsForSha(repoName, wanted, get),
        ancestry.pinnedRunIds)
    : [];
  const ancestryReceipts = await collectAncestryReceipts(repo, sourceAncestry, sha,
    (repoName, wanted) => workflowRunsForSha(repoName, wanted, get), get, reader.getText ? (p) => reader.getText(p) : undefined);

  const targetMergeProof = workspace && sourceAncestry.length && stage === 'post-merge'
    ? checkGitMergeCommit(workspace, sha, sourceAncestry.map((x) => x.ancestor_sha))
    : null;
  const declaredMergeCommits = targetMergeProof === null ? [] : sourceAncestry
    .filter((x) => x.is_ancestor && x.ancestor_sha !== sha)
    .map((x) => checkGitMergeCommit(workspace, x.ancestor_sha,
      sourceAncestry.map((entry) => entry.ancestor_sha)));
  const historicalAncestry = workspace && stage === 'post-merge'
    ? declaredMergeCommits
      .filter((x) => x.status === 'verified' && x.is_ordinary_merge)
      .flatMap((merge) => sourceAncestry
        .filter((entry) => entry.ancestor_sha !== merge.target_sha)
        .map((entry) => checkAncestor(workspace, merge.target_sha, entry.ancestor_sha)))
    : [];

  const historicalOrchestratorRuns = [];
  const historicalProviderChains = [];
  if (workspace && stage === 'post-merge' && issueNumber && issue) {
    const pinned = pinnedHistoricalOrchestratorIds(issue.body);
    const verifiedMergeShas = new Set(declaredMergeCommits
      .filter((x) => x.status === 'verified' && x.is_ordinary_merge)
      .map((x) => x.target_sha));
    for (const runId of pinned) {
      const source = await get('/repos/' + repo + '/actions/runs/' + runId);
      if (!verifiedMergeShas.has(source.head_sha)) {
        throw new Error('historical source SHA is not a verified merged ancestor');
      }
      historicalOrchestratorRuns.push(attestHistoricalOrchestrator(
        source, source.head_sha, runId, repo));
    }
    for (const pins of pinnedHistoricalProviderChains(issue.body)) {
      const already = historicalOrchestratorRuns.find((run) => run.id === pins.orchestrator_run_id);
      if (!already) {
        throw new Error('historical dependency Orchestrator Run was not independently attested');
      }
      const [provider, metrics, orchestrator, jobs] = await Promise.all([
        get('/repos/' + repo + '/actions/runs/' + pins.provider_run_id),
        get('/repos/' + repo + '/actions/runs/' + pins.metrics_run_id),
        get('/repos/' + repo + '/actions/runs/' + pins.orchestrator_run_id),
        get('/repos/' + repo + '/actions/runs/' + pins.orchestrator_run_id +
          '/attempts/' + pins.orchestrator_attempt + '/jobs?per_page=100'),
      ]);
      historicalProviderChains.push(attestHistoricalProviderChain(
        pins, provider, metrics, orchestrator, jobs, verifiedMergeShas, repo));
    }
  }

  const providerWakeEvidence = await collectPinnedProviderEvidence(repo, sha, {
    stage,
    get,
    workspace: String(process.env.GITHUB_WORKSPACE ?? '') || undefined,
  });

  const targetPushE2eRuns = stage === 'post-merge'
    ? await collectTargetPushE2eRuns(repo, sha, get)
    : [];

  let implementationPulls = [];
  let relatedAcceptance = [];
  let linkedIssueE2E = [];
  const historicalE2EByPr = new Map();
  if (issueNumber && issue) {
    const hasE2eSection = /^## E2E Verification\s*$/m.test(String(issue.body ?? ''));
    if (hasE2eSection) {
      for (const pull of pulls) {
        historicalE2EByPr.set(Number(pull.number),
          await collectHistoricalE2EForPull(repo, pull, get));
      }
      linkedIssueE2E = await collectLinkedIssueE2EEvidence(repo, issueNumber, get, undefined, sha);
      if (stage === 'post-merge') {
        const parentNumber = parentEvidenceDiscovery(issue);
        if (parentNumber !== null) {
          const parent = await get('/repos/' + repo + '/issues/' + parentNumber);
          if (parent?.number !== parentNumber || parent?.pull_request) {
            throw new Error('invalid related Issue provenance target');
          }
          const contract = parseIssueE2E(parent.body, { requireDeclaration: true });
          if (parentEvidenceEligible(contract)) {
            const proof = await collectLinkedIssueE2EEvidence(repo, parentNumber, get, undefined, sha);
            linkedIssueE2E.push(...proof.map((item) => ({
              ...item,
              behavior_owner_issue: parentNumber,
              related_child_issue: issueNumber,
              relationship_provenance: 'candidate parent only; source Plan and protected receipts remain authoritative',
            })));
          }
        }
      }
    }
    if (['staging', 'post-merge'].includes(stage)) {
      relatedAcceptance = await collectCrossIssueAcceptance(repo, issue.body, sha, issueNumber, get,
        attestExactHeadE2eSteps);
    }
    if (stage === 'post-merge') {
      implementationPulls = await collectImplementationGateEvidence(repo, issueNumber, issue, sha);
    }
  }

  // Deployment/Pages lane receipts are an authenticated post-merge/staging
  // source. A PR head does not own a deployment identity, so do not spend
  // two workflow listings (and their failure surface) on it.
  const laneEvidence = ['staging', 'post-merge'].includes(stage)
    ? await collectLaneEvidenceReceipts(repo, get,
        reader.getText ? (p) => reader.getText(p) : undefined)
    : { deployment_attestation_receipts: [], staging_lane_admission_receipts: [] };

  return {
    repository: repo,
    sha,
    stage,
    issueNumber,
    issue,
    issueBody: String(issue?.body ?? ''),
    directRuns,
    pulls,
    pullRunsBySha,
    selectedRunReceiptsBySha,
    notRequiredRunReceiptsBySha,
    exactHeadStepsBySha,
    batchReceiptsBySha,
    exactHeadE2eSteps,
    selectedRunReceipts,
    notRequiredRunReceipts,
    fullGateProvisionReceipts,
    acceptanceBatchReceipts,
    workspace,
    metricsRoot,
    sourceAncestry,
    ancestryRuns,
    ancestryReceipts,
    targetMergeProof,
    declaredMergeCommits,
    historicalAncestry,
    historicalOrchestratorRuns,
    historicalProviderChains,
    providerWakeEvidence,
    targetPushE2eRuns,
    implementationPulls,
    historicalE2EByPr,
    linkedIssueE2E,
    relatedAcceptance,
    laneEvidence,
    get,
    getPublic,
    getText,
    checkAncestor: (target, source) => checkAncestor(workspace, target, source),
  };
}
