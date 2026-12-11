'use strict';
// Credential-free readback for the #5029 single-trunk cutover Cases.
//
// Post-merge Cases run against the exact target SHA with no GitHub token, so
// they may only read public, immutable evidence: merged PRs/commits, check
// runs, statuses, Issue events, and the public append-only
// `acceptance-results` store at a pinned revision. Nothing here trusts a
// caller-supplied verdict: every named record is re-read and re-validated.
// A transient public-API failure is reported as Pending by `runReadback`,
// never as a Pass or a fabricated Fail.

const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const REPOSITORY = 'BestNathan/nession';
const API = 'https://api.github.com/repos/' + REPOSITORY;
const RAW = 'https://raw.githubusercontent.com/' + REPOSITORY + '/';
const STORE_BRANCH = 'acceptance-results';
const ACTIONS_APP_ID = 15368;
const SHA = /^[a-f0-9]{40}$/;
const EXECUTION = /^[a-f0-9]{64}$/;
const INDEX_PATH =
  /^indexes\/by-sha\/[a-f0-9]{40}\/deployment\/([1-9][0-9]{0,15})-([1-9][0-9]{0,15})-([a-z][a-z0-9-]{0,62})\.json$/;
const RECORD_PATH = /^runs\/[0-9]{4}-[0-9]{2}-[0-9]{2}\/[1-9][0-9]{0,15}-[1-9][0-9]{0,15}\/deployment\/[a-z][a-z0-9-]{0,62}\.json$/;
const ACCEPTANCE_PATH = /^runs\/[0-9]{4}-[0-9]{2}-[0-9]{2}\/[1-9][0-9]{0,15}-[1-9][0-9]{0,15}\/[1-9][0-9]{0,15}\/SC-[0-9]{2,}\.json$/;
const RELEASE_PATH = /^environments\/issue-environment-releases\/[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\.json$/;

const ROOT = path.resolve(__dirname, '../../..');

class TransientReadbackError extends Error {
  constructor(message) {
    super(message);
    this.transient = true;
  }
}

function positive(value) {
  return Number.isSafeInteger(value) && value > 0;
}

async function readUrl(url, { allowMissing = false } = {}) {
  const host = new URL(url).hostname;
  assert.ok(host === 'api.github.com' || host === 'raw.githubusercontent.com',
    'unexpected public read host ' + host);
  let response;
  try {
    response = await fetch(url, {
      headers: {
        'User-Agent': 'nession-5029-single-trunk-readback',
        'Cache-Control': 'no-cache',
        Accept: 'application/vnd.github+json',
      },
      redirect: 'error',
      credentials: 'omit',
      signal: AbortSignal.timeout(25000),
    });
  } catch (error) {
    throw new TransientReadbackError('public read failed: ' +
      String(error && error.message ? error.message : error));
  }
  if (response.status === 404 && allowMissing) return null;
  if (response.status === 403 || response.status === 429 || response.status >= 500) {
    throw new TransientReadbackError(
      'public read temporarily unavailable (HTTP ' + response.status + ')');
  }
  assert.equal(response.status, 200,
    'HTTP ' + response.status + ' ' + new URL(url).pathname);
  return response.json();
}

function api(resource, options) {
  return readUrl(API + '/' + resource, options);
}

function pinned(revision) {
  assert.ok(typeof revision === 'string' && SHA.test(revision),
    'a full acceptance-results revision SHA is required');
  return revision;
}

async function storeJson(revision, recordPath, { allowMissing = false } = {}) {
  pinned(revision);
  assert.match(recordPath, new RegExp([INDEX_PATH.source, RECORD_PATH.source,
    ACCEPTANCE_PATH.source].join('|')), 'unsafe acceptance-results path');
  // A pinned commit revision, not the moving branch ref, is the URL ref.
  return readUrl(RAW + revision + '/' + recordPath, { allowMissing });
}

async function releaseArchive(revision, archivePath) {
  pinned(revision);
  assert.match(archivePath, RELEASE_PATH, 'unsafe release archive path');
  return readUrl(RAW + revision + '/' + archivePath);
}

function checkRuns(sha) {
  assert.match(sha, SHA, 'check-run query requires an exact SHA');
  return api('commits/' + sha + '/check-runs?per_page=100');
}

async function allCheckRuns(sha) {
  const runs = [];
  for (let page = 1; page <= 4; page += 1) {
    const body = await api('commits/' + sha + '/check-runs?per_page=100&page=' + page);
    assert.ok(Array.isArray(body?.check_runs), 'invalid check-run page');
    runs.push(...body.check_runs);
    if (!positive(body.total_count) || runs.length >= body.total_count ||
        body.check_runs.length === 0) break;
  }
  return runs;
}

function newest(runs) {
  return runs.slice().sort((a, b) => {
    const at = String(a.completed_at || a.started_at || '');
    const bt = String(b.completed_at || b.started_at || '');
    if (at !== bt) return at < bt ? 1 : -1;
    return Number(b.id) - Number(a.id);
  })[0];
}

async function requiredCheck(sha, context) {
  const runs = (await allCheckRuns(sha)).filter((run) => run?.name === context &&
    run?.head_sha === sha);
  assert.ok(runs.length > 0, 'required check ' + context + ' never ran on ' + sha);
  const latest = newest(runs);
  assert.ok(latest, 'no usable ' + context + ' check run on ' + sha);
  assert.equal(latest.status, 'completed', context + ' has not completed on ' + sha);
  // GitHub's branch protection treats a skipped required check as satisfied;
  // a context that ran with an unexpected scope is still recorded as skipped.
  assert.ok(['success', 'skipped'].includes(latest.conclusion),
    context + ' did not succeed on ' + sha + ' (' + latest.conclusion + ')');
  assert.equal(latest.app?.id, ACTIONS_APP_ID,
    context + ' was not produced by the trusted Actions App');
  return latest;
}

async function requiredStatus(sha, context) {
  const entry = await statusEntry(sha, context);
  assert.ok(entry, 'no ' + context + ' status exists on ' + sha);
  assert.equal(entry.state, 'success', context + ' did not succeed on ' + sha);
  assert.match(String(entry.avatar_url || ''), /\/in\/15368(?:\?|$)/,
    context + ' was not produced by the trusted Actions App');
  const runId = Number(/\/actions\/runs\/([1-9][0-9]*)/.exec(String(entry.target_url || ''))?.[1]);
  assert.ok(positive(runId), context + ' has no producing Actions Run');
  const producer = await api('actions/runs/' + runId);
  assert.equal(producer?.path, '.github/workflows/release-staging-convergence.yml',
    context + ' was not published by its trusted workflow owner');
  assert.equal(producer.head_sha, sha, context + ' was published for a different SHA');
  return entry;
}

async function statusEntry(sha, context) {
  assert.match(sha, SHA, 'status query requires an exact SHA');
  const body = await api('commits/' + sha + '/status?per_page=100');
  assert.ok(Array.isArray(body?.statuses), 'invalid combined status inventory');
  const matches = body.statuses.filter((entry) => entry?.context === context);
  if (!matches.length) return null;
  return matches.slice().sort((a, b) =>
    String(b.created_at || '').localeCompare(String(a.created_at || '')))[0];
}

/** Require a named check run on the exact SHA to have failed. */
async function failedCheck(sha, context) {
  const runs = (await allCheckRuns(sha)).filter((run) => run?.name === context &&
    run?.head_sha === sha);
  assert.ok(runs.length > 0, 'check ' + context + ' never ran on ' + sha);
  const latest = newest(runs);
  assert.equal(latest.status, 'completed', context + ' has not completed on ' + sha);
  assert.equal(latest.conclusion, 'failure',
    context + ' did not fail on ' + sha + ' (' + latest.conclusion + ')');
  assert.equal(latest.app?.id, ACTIONS_APP_ID,
    context + ' was not produced by the trusted Actions App');
  return latest;
}

function pull(number) {
  assert.ok(positive(Number(number)), 'PR number is required');
  return api('pulls/' + Number(number));
}

function pullCommits(number) {
  assert.ok(positive(Number(number)), 'PR number is required');
  return api('pulls/' + Number(number) + '/commits?per_page=100');
}

function commit(sha) {
  assert.match(sha, SHA, 'commit query requires an exact SHA');
  return api('commits/' + sha);
}

function issue(number) {
  assert.ok(positive(Number(number)), 'Issue number is required');
  return api('issues/' + Number(number));
}

function runAttempt(runId, attempt) {
  assert.ok(positive(Number(runId)) && positive(Number(attempt)), 'run/attempt required');
  return api('actions/runs/' + Number(runId) + '/attempts/' + Number(attempt));
}

async function runJobs(runId, attempt) {
  assert.ok(positive(Number(runId)) && positive(Number(attempt)), 'run/attempt required');
  const body = await api('actions/runs/' + Number(runId) +
    '/attempts/' + Number(attempt) + '/jobs?per_page=100');
  assert.ok(Array.isArray(body?.jobs), 'invalid job inventory');
  return body.jobs;
}

/** Require `ancestorSha` to be an ancestor of (or equal to) `headSha`. */
async function assertAncestor(ancestorSha, headSha) {
  assert.match(ancestorSha, SHA, 'ancestor SHA must be exact');
  assert.match(headSha, SHA, 'head SHA must be exact');
  const comparison = await api('compare/' + ancestorSha + '...' + headSha + '?per_page=1');
  assert.ok(['ahead', 'identical'].includes(comparison?.status),
    'commit ' + ancestorSha + ' is not an ancestor of ' + headSha +
    ' (status ' + comparison?.status + ')');
  return comparison;
}

/** A merged ordinary product PR: base main, exact head, squash merge shape. */
async function assertSquashMerged(pullNumber, expectedHead, expectedMerge) {
  const value = await pull(pullNumber);
  assert.equal(value.state, 'closed');
  assert.equal(value.merged, true, 'PR ' + pullNumber + ' is not merged');
  assert.equal(value.base?.ref, 'main', 'PR ' + pullNumber + ' does not target main');
  assert.equal(value.head?.sha, expectedHead,
    'PR ' + pullNumber + ' head is not the expected SHA');
  assert.equal(value.merge_commit_sha, expectedMerge,
    'PR ' + pullNumber + ' merge commit is not the expected SHA');
  assert.ok(Number.isFinite(Date.parse(value.merged_at)), 'missing merge time');
  const merged = await commit(expectedMerge);
  assert.equal((merged.parents || []).length, 1,
    'PR ' + pullNumber + ' was not squash-merged (expected one parent)');
  return value;
}

/** Re-read the store index and record, then re-authenticate the producing Run. */
async function assertDeploymentRecord({
  revision, indexPath, recordPath, headSha, issueNumber, environment,
}) {
  pinned(revision);
  const indexMatch = INDEX_PATH.exec(indexPath);
  assert.ok(indexMatch, 'deployment index path is invalid');
  const indexSha = /^indexes\/by-sha\/([a-f0-9]{40})\/deployment\//.exec(indexPath)[1];
  assert.equal(indexSha, headSha, 'deployment index directory is not the head');
  assert.equal(recordPath.startsWith('runs/'), true, 'deployment record path is invalid');
  assert.match(recordPath, RECORD_PATH, 'deployment record path is invalid');
  const index = await storeJson(revision, indexPath);
  assert.equal(index?.schema_version, 1);
  assert.equal(index.mode, 'deployment');
  assert.equal(index.target_sha, headSha, 'deployment index targets a different head');
  assert.equal(index.environment_id, environment);
  assert.equal(index.record, recordPath);
  assert.equal(index.source?.run_id, Number(indexMatch[1]));
  assert.equal(index.source?.run_attempt, Number(indexMatch[2]));
  assert.equal(index.source?.repository, REPOSITORY);
  const record = await storeJson(revision, recordPath);
  const owner = await import(pathToFileURL(
    path.join(ROOT, 'scripts/deployment-attestation-ingest.mjs')).href);
  const stored = owner.validateStoredRecord(record);
  assert.equal(stored.item.environment_id, environment);
  assert.equal(stored.item.source_sha, headSha,
    'stored deployment record belongs to a different source SHA');
  assert.equal(stored.item.status, 'Attested');
  assert.equal(stored.item.issue_deployment?.issue_number, issueNumber,
    'stored deployment record belongs to a different Issue');
  assert.equal(stored.record_path, recordPath);
  assert.equal(index.source?.head_sha, stored.source.head_sha);
  const run = await runAttempt(index.source.run_id, index.source.run_attempt);
  assert.equal(run?.path, '.github/workflows/deploy-identity.yml',
    'deployment record was not produced by Deploy / Identity');
  assert.equal(run.conclusion, 'success', 'deployment Run did not succeed');
  assert.ok(Number.isFinite(Date.parse(run.created_at)));
  const jobs = await runJobs(index.source.run_id, index.source.run_attempt);
  const attest = jobs.filter((job) => job?.name === 'attest' &&
    job.status === 'completed' && job.conclusion === 'success');
  assert.ok(attest.length >= 1, 'deployment Run has no successful attest job');
  const probe = attest[0].steps.filter((step) =>
    step?.name === 'Collect bounded remote-staging observations through existing tunnel' &&
    step.status === 'completed' && step.conclusion === 'success');
  assert.equal(probe.length, 1,
    'deployment Run lacks the authenticated remote-staging probe step');
  return { index, record, stored, run };
}

/** The owner-dispatched admission job must have failed on its exact attempt. */
async function assertAdmissionDenied(runId, attempt, expectedPath) {
  const run = await runAttempt(runId, attempt);
  assert.equal(run?.path, expectedPath ||
    '.github/workflows/deploy-issue-environment.yml');
  assert.equal(run.event, 'workflow_dispatch');
  assert.equal(run.conclusion, 'failure',
    'the denied admission Run did not fail');
  const jobs = await runJobs(runId, attempt);
  const admission = jobs.filter((job) => job?.name === 'admission');
  assert.equal(admission.length, 1,
    'the denied Run has no unique admission job');
  assert.equal(admission[0].conclusion, 'failure',
    'the admission job did not fail closed');
  return run;
}

/** An acceptance record at the pinned store revision, re-bound to its Run. */
async function assertAcceptanceRecord({ revision, recordPath, issueNumber,
  criterion, targetSha, result }) {
  const record = await storeJson(revision, recordPath);
  assert.equal(record?.kind, 'acceptance_case_result');
  assert.equal(record.schema_version, 1);
  assert.equal(record.issue, issueNumber, 'acceptance record belongs to another Issue');
  assert.equal(record.criterion, criterion);
  assert.equal(record.target_sha, targetSha,
    'acceptance record targets a different SHA');
  assert.equal(record.result, result);
  assert.match(record.case_tree_sha, SHA);
  assert.match(record.case_revision, SHA);
  assert.ok(Number.isFinite(Date.parse(record.finished_at)));
  const run = await runAttempt(record.run_id, record.run_attempt);
  assert.equal(run?.path, '.github/workflows/acceptance-cases.yml',
    'acceptance record was not produced by Acceptance / Cases');
  assert.equal(run.event, 'push',
    'the post-merge acceptance Run was not the automatic main push run');
  assert.equal(run.head_branch, 'main');
  assert.equal(run.head_sha, targetSha,
    'acceptance Run did not execute on the recorded target SHA');
  return { record, run };
}

function runReadback(fn) {
  try {
    const evidence = [];
    const summary = fn({ evidence });
    if (summary && typeof summary.then === 'function') {
      return summary.then(
        (value) => finishPass(evidence, value),
        (error) => finishError(evidence, error));
    }
    return finishPass(evidence, summary);
  } catch (error) {
    return finishError([], error);
  }
}

function finishPass(evidence, summary) {
  process.stdout.write(JSON.stringify({ status: 'pass', summary, evidence }) + '\n');
}

function finishError(evidence, error) {
  const message = String(error && error.message ? error.message : error);
  if (error && error.transient) {
    process.stdout.write(JSON.stringify({
      status: 'pending',
      summary: 'Public readback is temporarily unavailable: ' + message.slice(-4000),
      evidence,
    }) + '\n');
    return undefined;
  }
  process.stdout.write(JSON.stringify({
    status: 'fail',
    summary: message.slice(-4400),
    evidence: evidence.length ? evidence : [{
      type: 'runtime',
      value: 'the named exact-SHA public records did not establish the criterion',
    }],
  }) + '\n');
  process.exitCode = 1;
  return undefined;
}

function emitPending(summary) {
  process.stdout.write(JSON.stringify({ status: 'pending', summary, evidence: [] }) + '\n');
}

module.exports = {
  REPOSITORY, STORE_BRANCH, ACTIONS_APP_ID, SHA, EXECUTION,
  TransientReadbackError,
  api, storeJson, releaseArchive,
  checkRuns, allCheckRuns, requiredCheck, requiredStatus, statusEntry, failedCheck,
  pull, pullCommits, commit, issue, runAttempt, runJobs,
  assertAncestor, assertSquashMerged, assertDeploymentRecord,
  assertAdmissionDenied, assertAcceptanceRecord,
  runReadback, emitPending,
};
