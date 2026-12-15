#!/usr/bin/env node
// Read-only exact-head admission adapter for trusted main checkouts.
import { pathToFileURL } from 'node:url';

import { parseContents, verifySource } from './acceptance-staging-history-proof.mjs';
import { REPOSITORY, sourceRunIdentity, validateStoredRecord } from './deployment-attestation-ingest.mjs';
import { ISSUE_ENVIRONMENT_ID, ISSUE_POOL_PATH, issueDeploymentOwnership } from './issue-environment-contract.mjs';
import { evaluateIssueEnvironmentAdmission } from './issue-environment-admission.mjs';
import { requireIssueWorkflowRun } from './issue-environment-command.mjs';
import { githubFetcher } from './lib/agent/github-read.mjs';

const SHA = /^[a-f0-9]{40}$/;
const INDEX = /^([1-9][0-9]{0,15})-([1-9][0-9]{0,15})-([a-z][a-z0-9-]{0,62})\.json$/;
const RECORD = /^runs\/\d{4}-\d{2}-\d{2}\/[1-9][0-9]{0,15}-[1-9][0-9]{0,15}\/deployment\/[a-z][a-z0-9-]{0,62}\.json$/;
const PROBE_STEP = 'Collect bounded remote-staging observations through existing tunnel';
const MAX_INDEX_ENTRIES = 100;
const MAX_ISSUE_DEPLOYMENTS = 20;

const positive = value => Number.isSafeInteger(value) && value > 0;
const isSha = value => typeof value === 'string' && SHA.test(value);
const contentsAt = (path, sha) => 'contents/' + path + '?ref=' + sha;

function check(condition, message) {
  if (!condition) throw new Error(message);
}

async function protectedRef(get, ref) {
  const response = await get('git/ref/heads/' + ref);
  check(response?.ref === 'refs/heads/' + ref && response.object?.type === 'commit' &&
    isSha(response.object.sha), 'unable to pin protected ' + ref + ' ref');
  return response.object.sha;
}

async function indexEntries(get, directory, revision) {
  const endpoint = contentsAt(directory, revision);
  let entries;
  try { entries = await get(endpoint); }
  catch (error) {
    if (error?.message === 'GitHub read failed: ' + endpoint + ' (404)') return [];
    throw error;
  }
  check(Array.isArray(entries) && entries.length <= MAX_INDEX_ENTRIES,
    'invalid or unbounded deployment index');
  const paths = new Set();
  const selected = [];
  for (const entry of entries) {
    const match = INDEX.exec(entry?.name ?? '');
    check(entry?.type === 'file' && match && entry.path === directory + '/' + entry.name &&
      !paths.has(entry.path), 'invalid or duplicate deployment index path');
    paths.add(entry.path);
    if (!ISSUE_ENVIRONMENT_ID.test(match[3])) continue;
    const runId = Number(match[1]);
    const attempt = Number(match[2]);
    check(positive(runId) && positive(attempt), 'invalid Run/Attempt in deployment index path');
    selected.push({ path: entry.path, runId, attempt, environment: match[3] });
  }
  check(selected.length <= MAX_ISSUE_DEPLOYMENTS, 'unbounded exact-head Issue deployment index');
  return selected;
}

function assertProbeJob(jobs, source) {
  const list = jobs?.jobs;
  check(Array.isArray(list) && list.length === jobs.total_count && list.length <= 100,
    'incomplete or unbounded Identity job inventory');
  const attest = list.filter(job => job?.name === 'attest' && job.run_id === source.run_id &&
    job.run_attempt === source.run_attempt && job.status === 'completed' && job.conclusion === 'success');
  check(attest.length === 1 && Array.isArray(attest[0].steps) &&
    attest[0].steps.filter(step => step?.name === PROBE_STEP && step.status === 'completed' &&
      step.conclusion === 'success').length === 1, 'missing authenticated Identity probe step success');
}

export async function readTrustedIssueDeployments({ repository, headSha, issueNumber, get }) {
  check(repository === REPOSITORY && isSha(headSha) && positive(issueNumber) &&
    typeof get === 'function', 'invalid repository, Issue or exact deployment head');
  const store = await protectedRef(get, 'acceptance-results');
  const entries = await indexEntries(get, 'indexes/by-sha/' + headSha + '/deployment', store);
  const matches = [];
  let gitops;
  for (const entry of entries) {
    const index = parseContents(await get(contentsAt(entry.path, store)), entry.path);
    check(index?.mode === 'deployment' && index.target_sha === headSha &&
      index.environment_id === entry.environment && index.source?.run_id === entry.runId &&
      index.source.run_attempt === entry.attempt && typeof index.record === 'string' &&
      RECORD.test(index.record), 'exact-head deployment index identity mismatch');
    const record = parseContents(await get(contentsAt(index.record, store)), index.record);
    const { item, source, execution_id, record_path } = validateStoredRecord(record);
    if (!item.issue_deployment || item.issue_deployment.issue_number !== issueNumber) continue;
    const attemptEndpoint = 'actions/runs/' + entry.runId + '/attempts/' + entry.attempt;
    const [run, jobs] = await Promise.all([get(attemptEndpoint), get(attemptEndpoint + '/jobs?per_page=100')]);
    requireIssueWorkflowRun('deploy-identity.yml', entry.runId, run);
    sourceRunIdentity({ workflow_run: run }, repository);
    verifySource(record, index, run, jobs);
    assertProbeJob(jobs, source);
    gitops ??= await protectedRef(get, 'gitops');
    if (item.gitops_revision !== gitops) {
      const comparison = await get('compare/' + item.gitops_revision + '...' + gitops + '?per_page=1');
      check(comparison?.merge_base_commit?.sha === item.gitops_revision,
        'historical deployment is outside protected GitOps ancestry');
    }
    const pool = parseContents(await get(contentsAt(ISSUE_POOL_PATH, item.gitops_revision)), ISSUE_POOL_PATH);
    const ownership = issueDeploymentOwnership(pool, item);
    const evidence = item.issue_deployment;
    check(ownership?.issue_number === issueNumber && ownership.allocation_id === evidence.allocation_id &&
      ownership.request_id === evidence.request_id, 'historical Issue deployment ownership mismatch');
    matches.push({
      record, record_path, run, ownership,
      observation: { ...evidence, execution_id, run_id: source.run_id, run_attempt: source.run_attempt },
    });
  }
  return matches;
}

function requireExactPR(pr, number, head) {
  check(pr?.number === number && pr.state === 'open' && pr.head?.sha === head &&
    pr.base?.repo?.full_name === REPOSITORY && isSha(pr.base.sha), 'current PR head or base does not match the protected request');
}

function protectedPRIdentity(pr) {
  return JSON.stringify([pr.number, pr.state, pr.draft, pr.head?.sha, pr.head?.ref,
    pr.head?.repo?.full_name, pr.base?.sha, pr.base?.ref, pr.base?.repo?.full_name, pr.title, pr.body]);
}

export async function evaluateTrustedIssueEnvironmentAdmission({ sourceRoot, pullNumber, expectedHead, get }) {
  check(typeof sourceRoot === 'string' && sourceRoot && positive(pullNumber) &&
    isSha(expectedHead) && typeof get === 'function', 'source checkout, PR number and exact PR head are required');
  const path = 'pulls/' + pullNumber;
  const pr = await get(path);
  requireExactPR(pr, pullNumber, expectedHead);
  const before = protectedPRIdentity(pr);
  const decision = await evaluateIssueEnvironmentAdmission({
    repository: REPOSITORY, sourceRoot, pullRequest: pr,
    readIssue: ({ issueNumber }) => get('issues/' + issueNumber),
    readTrustedDeployments: facts => readTrustedIssueDeployments({ ...facts, get }),
  });
  const current = await get(path);
  check(protectedPRIdentity(current) === before, 'PR identity or Issue association changed while evaluating proof');
  return decision;
}

// The live admission Gate succeeds only when the evaluated decision accepts
// the exact head. `pending`/`fail` describe a denial, so the adapter must
// exit non-zero for them (and for any unknown decision) or a denial would be
// indistinguishable from acceptance to the workflow, branch protection and
// credential-free readbacks.
export function admissionExitCode(decision) {
  return decision?.status === 'pass' || decision?.status === 'not_required' ? 0 : 1;
}

export async function runAdmissionCli({
  sourceRoot, number, expectedHead, get,
  log = line => console.log(line),
  evaluate = evaluateTrustedIssueEnvironmentAdmission,
}) {
  const decision = await evaluate({ sourceRoot, pullNumber: Number(number), expectedHead, get });
  log(JSON.stringify(decision));
  return admissionExitCode(decision);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const [sourceRoot, number, expectedHead, ...extra] = process.argv.slice(2);
    check(!extra.length && /^[1-9][0-9]{0,15}$/.test(number ?? ''),
      'usage: issue-environment-proof.mjs SOURCE_ROOT PR_NUMBER EXPECTED_HEAD');
    check(process.env.GITHUB_REPOSITORY === REPOSITORY && process.env.GITHUB_REF === 'refs/heads/main',
      'Issue deployment proof requires the trusted canonical main workflow');
    const get = githubFetcher(process.env.GH_TOKEN ?? process.env.GITHUB_TOKEN, { repository: REPOSITORY });
    process.exitCode = await runAdmissionCli({ sourceRoot, number, expectedHead, get });
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
