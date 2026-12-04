#!/usr/bin/env node
// Generic trusted-main acceptance evidence for the Repository Analytics
// publication lane.
//
// Collection is source/type oriented: an exact target SHA selects candidate
// trusted-main Run/Attempts, never an Issue number. The collectors re-read the
// GitHub Run/Job/Artifact identities, the Run Store Git objects through the
// GitHub Git Data API, and (for Pages) the anonymous HTTPS publication, and
// emit read-only receipts. They never project an SC verdict and never trust
// Issue prose, build output, or a workflow name alone.

import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {pathToFileURL} from 'node:url';
import {DAILY_PATH, SHA as COMMIT_SHA, validateStoredRecord}
  from './repository-analytics/record.mjs';
import {canonicalJson, payloadDigest} from './repository-analytics/snapshot.mjs';
import {dayWindow} from './repository-analytics/history.mjs';
import {SEMANTIC_IDENTITY} from './repository-analytics/semantic.mjs';
import {validateAnalyticsIndex, shardPath, splitAnalytics}
  from '../pages/scripts/analytics-shards.mjs';
import {verifyPublishedAnalytics}
  from '../pages/scripts/verify-published-analytics.mjs';
import {verifyPublishedArtifact}
  from '../pages/scripts/verify-published-artifact.mjs';
import {buildEvidence} from './evidence/contract.mjs';

export const REPOSITORY = 'BestNathan/nession';
export const ANALYTICS_WORKFLOW = Object.freeze({
  name: 'Metrics / Repository Analytics',
  path: '.github/workflows/metrics-repository-analytics.yml',
});
export const REPLAY_WORKFLOW = Object.freeze({
  name: 'Metrics / Replay Request',
  path: '.github/workflows/metrics-replay-request.yml',
});
export const PAGES_WORKFLOW = Object.freeze({
  name: 'Deploy / Public Pages',
  path: '.github/workflows/deploy-pages.yml',
});
export const PUBLIC_PAGES_BASE = 'https://bestnathan.github.io/nession';
const PUBLIC_SITE = PUBLIC_PAGES_BASE + '/data/site.json';
const DIGEST = /^[a-f0-9]{64}$/;
const POSITIVE = /^[1-9][0-9]*$/;
const ISO = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,6})?Z$/;
const READBACK_CLAIM =
  'Git byte binding only; requires separately authenticated artifact and anchor';
const READBACK_KEYS = Object.freeze([
  'schema_version', 'kind', 'store', 'commit_sha', 'ingester_run_id',
  'source_run_id', 'checked_records', 'changed_records', 'claim',
]);
const ANALYTICS_STEPS = Object.freeze({
  collect: Object.freeze([
    'Authenticate owner/main replay request using GitHub REST',
    'Prepare missing closed days from pinned Git objects',
    'Upload validated data-only candidates',
  ]),
  publish: Object.freeze([
    'Validate and stage immutable daily records before minting credentials',
    'Publish only validated immutable daily records',
    'Verify exact persisted record bytes',
  ]),
});
const PAGES_STEPS = Object.freeze({
  build: Object.freeze([
    'Checkout pinned metrics snapshot',
    'Build sanitized static Pages artifact',
    'Capture exact static public evidence digest and coverage',
  ]),
  publish: Object.freeze([
    'Deploy GitHub Pages',
    'Verify public site URL and exact deployed main SHA',
  ]),
});
const MAX_LOG_BYTES = 4 * 1024 * 1024;
const MAX_PUBLIC_SITE_BYTES = 2 * 1024 * 1024;
const MAX_COMMIT_FILES = 32;
const MAX_TREE_ENTRIES = 200000;
const RECEIPT_ARTIFACT = /^run-store-receipt-([1-9][0-9]*)-([1-9][0-9]*)-repository-analytics$/;
const ANALYTICS_MARKER = 'Public repository analytics verified: ';
const CLOSURE_LINE = /Compiled Pages closure: ([1-9][0-9]*) files · digest `([a-f0-9]{64})`/g;
const MANIFEST_LINE = /Artifact manifest SHA-256: `([a-f0-9]{64})` \(trusted build output\)/g;
const ANSI = /\x1b\[[0-9;]*[A-Za-z]/g;

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const gitBlobOid = (bytes) => createHash('sha1')
  .update('blob ' + bytes.length + '\0').update(bytes).digest('hex');
const positive = (value) => Number.isSafeInteger(value) && value > 0;
const fail = (reason) => {
  throw Error('repository analytics acceptance evidence: ' + reason);
};
const isoNow = (now) => (typeof now === 'function' ? now() : new Date()).toISOString();
const workflowPath = (value) => String(value ?? '').replace(/@refs\/[^\s]+$/, '');

function logLines(log) {
  if (typeof log !== 'string') fail('workflow job log is not text');
  if (Buffer.byteLength(log, 'utf8') > MAX_LOG_BYTES) fail('workflow job log exceeds byte budget');
  return log.split(/\r?\n/).map((line) => line.replace(ANSI, ''));
}

function parseReadbackStatements(log) {
  const statements = [];
  for (const line of logLines(log)) {
    const marker = line.indexOf('{"schema_version":1,"kind":"run_store_receipt_readback"');
    if (marker < 0) continue;
    let value;
    try {
      value = JSON.parse(line.slice(marker).trim());
    } catch {
      fail('unparseable Run Store readback statement');
    }
    if (!value || typeof value !== 'object' || Array.isArray(value) ||
        Object.keys(value).length !== READBACK_KEYS.length ||
        !READBACK_KEYS.every((key) => Object.hasOwn(value, key)))
      fail('invalid Run Store readback statement fields');
    if (value.schema_version !== 1 || value.kind !== 'run_store_receipt_readback' ||
        value.store !== 'metrics' || value.claim !== READBACK_CLAIM)
      fail('untrusted Run Store readback statement identity');
    if (!COMMIT_SHA.test(value.commit_sha ?? '')) fail('invalid Run Store commit SHA');
    if (!POSITIVE.test(value.ingester_run_id ?? '')) fail('invalid Run Store ingester run id');
    if (!POSITIVE.test(value.source_run_id ?? '')) fail('invalid Run Store source run id');
    if (!Number.isSafeInteger(value.checked_records) || value.checked_records < 1 ||
        value.checked_records > 1024) fail('invalid checked record count');
    if (!Number.isSafeInteger(value.changed_records) || value.changed_records < 1 ||
        value.changed_records > value.checked_records)
      fail('invalid changed record count');
    statements.push({
      schema_version: 1,
      kind: value.kind,
      store: value.store,
      commit_sha: value.commit_sha,
      ingester_run_id: value.ingester_run_id,
      source_run_id: value.source_run_id,
      checked_records: value.checked_records,
      changed_records: value.changed_records,
      claim: value.claim,
    });
  }
  return statements;
}

async function readRun(get, repository, id) {
  if (!positive(id)) fail('invalid workflow Run id');
  const run = await get('/repos/' + repository + '/actions/runs/' + id);
  if (!run || run.id !== id) fail('workflow Run identity changed');
  if (run.repository?.full_name !== repository ||
      run.head_repository?.full_name !== repository)
    fail('workflow Run repository identity mismatch');
  return run;
}

function requireCompletedMainRun(run, label) {
  if (run.status !== 'completed' || run.conclusion !== 'success')
    fail(label + ' did not complete successfully');
  if (run.head_branch !== 'main') fail(label + ' is not a main-branch Run');
  if (!COMMIT_SHA.test(run.head_sha ?? '')) fail(label + ' has no exact head SHA');
  if (!positive(run.run_attempt)) fail(label + ' has no positive attempt');
  if (!ISO.test(run.created_at ?? '') || !ISO.test(run.updated_at ?? ''))
    fail(label + ' has no bounded timestamps');
}

function ownedJob(jobs, name, run, sha) {
  const matches = jobs.filter((job) => job?.name === name &&
    job.run_id === run.id && job.run_attempt === run.run_attempt &&
    job.head_sha === sha);
  if (matches.length !== 1) fail('missing or ambiguous ' + name + ' job');
  const job = matches[0];
  if (!positive(job.id) || job.status !== 'completed' || job.conclusion !== 'success')
    fail(name + ' job did not complete successfully');
  if (!Array.isArray(job.steps)) fail(name + ' job has no step inventory');
  return job;
}

function requireSteps(job, names) {
  for (const name of names) {
    const step = job.steps.find((entry) => entry?.name === name);
    if (!step || step.status !== 'completed' || step.conclusion !== 'success')
      fail(job.name + ' step did not complete successfully: ' + name);
  }
}

async function readAttemptJobs(get, repository, run) {
  const payload = await get('/repos/' + repository + '/actions/runs/' + run.id +
    '/attempts/' + run.run_attempt + '/jobs?per_page=100');
  if (!Array.isArray(payload?.jobs) || payload.jobs.length > 100)
    fail('unbounded or missing workflow job inventory');
  if (payload.total_count !== undefined && payload.total_count !== payload.jobs.length)
    fail('incomplete workflow job inventory');
  return payload.jobs;
}

async function readBlob(get, repository, oid) {
  if (!COMMIT_SHA.test(oid ?? '')) fail('invalid Git blob id');
  const blob = await get('/repos/' + repository + '/git/blobs/' + oid);
  if (blob?.sha !== oid || blob?.encoding !== 'base64' || typeof blob?.content !== 'string')
    fail('untrusted Git blob response');
  const bytes = Buffer.from(blob.content, 'base64');
  if (!bytes.length || bytes.length > 1024 * 1024) fail('invalid Git blob size');
  if (gitBlobOid(bytes) !== oid) fail('Git blob bytes do not match their object id');
  return bytes;
}

async function readTreeEntries(get, repository, treeSha) {
  if (!COMMIT_SHA.test(treeSha ?? '')) fail('invalid Git tree id');
  const payload = await get('/repos/' + repository + '/git/trees/' + treeSha + '?recursive=1');
  if (payload?.sha !== treeSha) fail('Git tree identity changed');
  if (!Array.isArray(payload.tree) || payload.tree.length > MAX_TREE_ENTRIES)
    fail('unbounded Git tree inventory');
  if (payload.truncated === true) fail('Git tree listing was truncated');
  return payload.tree;
}

// Hash of every non-daily Store path at one commit. The publish lane only
// stages repository/daily records; an equal digest on the parent proves the
// existing health/Agent Store data was not modified by the publication commit.
// Aggregate tree objects that transitively contain the daily subtree change
// whenever a record is added, so exclude `repository` and `repository/daily`
// themselves while still hashing every non-daily descendant entry individually.
function nonDailyTreeDigest(entries) {
  const daily = (path) => path === 'repository' || path === 'repository/daily' ||
    path.startsWith('repository/daily/');
  const rows = entries
    .filter((entry) => typeof entry.path === 'string' && !daily(entry.path))
    .map((entry) => [entry.path, entry.mode ?? null, entry.type ?? null,
      entry.sha ?? null, entry.size ?? null])
    .sort((left, right) => left[0] < right[0] ? -1 : left[0] > right[0] ? 1 : 0);
  return sha256(Buffer.from(JSON.stringify(rows), 'utf8'));
}

async function verifyStoreCommit({repository, statement, get, run}) {
  const commitSha = statement.commit_sha;
  const commit = await get('/repos/' + repository + '/commits/' + commitSha);
  if (commit?.sha !== commitSha) fail('Run Store commit identity changed');
  if (!Array.isArray(commit.parents) || commit.parents.length !== 1)
    fail('Run Store publication commit must have exactly one parent');
  const parentSha = commit.parents[0]?.sha;
  if (!COMMIT_SHA.test(parentSha ?? '')) fail('invalid Run Store parent commit');
  const treeSha = commit.commit?.tree?.sha;
  if (!COMMIT_SHA.test(treeSha ?? '')) fail('invalid Run Store tree');
  if (!Array.isArray(commit.files) || commit.files.length < 1 ||
      commit.files.length > MAX_COMMIT_FILES)
    fail('unbounded Run Store commit file inventory');
  if (commit.files.length !== statement.changed_records)
    fail('Run Store commit files differ from the readback changed count');
  const parent = await get('/repos/' + repository + '/commits/' + parentSha);
  if (parent?.sha !== parentSha) fail('Run Store parent identity changed');
  const parentTreeSha = parent.commit?.tree?.sha;
  if (!COMMIT_SHA.test(parentTreeSha ?? '')) fail('invalid Run Store parent tree');
  const [tree, parentTree] = await Promise.all([
    readTreeEntries(get, repository, treeSha),
    readTreeEntries(get, repository, parentTreeSha),
  ]);
  const nonDaily = nonDailyTreeDigest(tree);
  if (nonDaily !== nonDailyTreeDigest(parentTree))
    fail('Run Store publication changed non-daily health/Agent data');
  const records = [];
  const seen = new Set();
  for (const file of commit.files) {
    if (file?.status !== 'added')
      fail('Run Store publication rewrote an existing path');
    const match = DAILY_PATH.exec(String(file.filename ?? ''));
    if (!match) fail('Run Store publication changed a non-daily path');
    if (!COMMIT_SHA.test(file.sha ?? '')) fail('invalid Run Store record blob id');
    const bytes = await readBlob(get, repository, file.sha);
    const projected = validateStoredRecord(bytes, file.filename);
    if (projected.status !== 'partial')
      fail('Run Store record carries no measurement');
    const date = [match[1], match[2], match[3]].join('-');
    if (projected.date !== date) fail('Run Store record date/path mismatch');
    const record = JSON.parse(bytes.toString('utf8'));
    const cutoff = Date.parse(record.payload.cutoff);
    if (!Number.isFinite(cutoff) || cutoff > Date.parse(run.created_at))
      fail('Run Store record day was not closed at publication time');
    const key = projected.date + '|' + match[4];
    if (seen.has(key)) fail('duplicate Run Store record in one publication');
    seen.add(key);
    records.push({
      date: projected.date,
      series: match[4],
      path: file.filename,
      blob_sha: file.sha,
      bytes: bytes.length,
      sha256: sha256(bytes),
      payload_sha256: record.sha256,
      commit: projected.commit,
      status: projected.status,
      physical: projected.physical,
      files: projected.files,
      additions: projected.additions,
      deletions: projected.deletions,
      churn: projected.churn,
    });
  }
  return {
    commit_sha: commitSha,
    parent_sha: parentSha,
    tree_sha: treeSha,
    checked_records: statement.checked_records,
    changed_records: statement.changed_records,
    non_daily_tree_sha256: nonDaily,
    non_daily_unchanged: true,
    records,
  };
}

async function verifyReceiptArtifact(get, repository, run, targetSha) {
  const listing = await get('/repos/' + repository + '/actions/runs/' + run.id +
    '/artifacts?per_page=100');
  if (!Array.isArray(listing?.artifacts) || listing.artifacts.length > 100 ||
      listing.total_count !== listing.artifacts.length)
    fail('incomplete workflow artifact inventory');
  const name = 'run-store-receipt-' + run.id + '-' + run.run_attempt +
    '-repository-analytics';
  const matches = listing.artifacts.filter((artifact) => artifact?.name === name);
  if (matches.length !== 1) fail('missing or ambiguous Run Store receipt artifact');
  const artifact = matches[0];
  if (artifact.expired !== false || !positive(artifact.size_in_bytes) ||
      !/^sha256:[a-f0-9]{64}$/.test(artifact.digest ?? ''))
    fail('untrusted Run Store receipt artifact');
  if (artifact.workflow_run?.id !== run.id ||
      artifact.workflow_run?.head_sha !== targetSha)
    fail('Run Store receipt artifact Run identity mismatch');
  const parsed = RECEIPT_ARTIFACT.exec(name);
  if (!parsed || Number(parsed[1]) !== run.id ||
      Number(parsed[2]) !== run.run_attempt)
    fail('Run Store receipt artifact name mismatch');
  return {
    name,
    id: artifact.id,
    size_in_bytes: artifact.size_in_bytes,
    digest: artifact.digest,
    expired: false,
  };
}

async function attestAnalyticsRun({repository, targetSha, candidate, get, getText, now}) {
  const run = await readRun(get, repository, candidate.id);
  requireCompletedMainRun(run, 'analytics Run');
  if (run.name !== ANALYTICS_WORKFLOW.name ||
      workflowPath(run.path) !== ANALYTICS_WORKFLOW.path)
    fail('analytics Run workflow identity mismatch');
  if (run.head_sha !== targetSha) fail('analytics Run is not at the exact target');
  if (!['workflow_run', 'schedule'].includes(run.event))
    fail('analytics Run event is not the scheduled/replay lane');
  const jobs = await readAttemptJobs(get, repository, run);
  const collect = ownedJob(jobs, 'collect', run, targetSha);
  const publish = ownedJob(jobs, 'publish', run, targetSha);
  requireSteps(collect, ANALYTICS_STEPS.collect);
  requireSteps(publish, ANALYTICS_STEPS.publish);
  const mint = publish.steps.find((step) =>
    step?.name === 'Mint scoped App token for orphan Run Store updates');
  if (!mint || !['success', 'skipped'].includes(mint.conclusion))
    fail('analytics writer token step is not an attested App/legacy decision');
  const writerMode = mint.conclusion === 'success' ? 'app' : 'legacy';
  const log = await getText('/repos/' + repository + '/actions/jobs/' +
    publish.id + '/logs', MAX_LOG_BYTES);
  const statements = parseReadbackStatements(log);
  if (statements.length < 1 || statements.length > 4)
    fail('missing or excessive Run Store readback statements');
  const sourceIds = new Set(statements.map((statement) => statement.source_run_id));
  if (sourceIds.size !== 1) fail('one analytics publication names several source runs');
  for (const statement of statements)
    if (statement.ingester_run_id !== String(run.id))
      fail('Run Store readback ingester Run differs from the authenticated Run');
  const receiptArtifact = await verifyReceiptArtifact(get, repository, run, targetSha);
  const sourceId = Number([...sourceIds][0]);
  const source = await readRun(get, repository, sourceId);
  requireCompletedMainRun(source, 'analytics source Run');
  if (source.id === run.id) {
    if (run.event !== 'schedule')
      fail('self-sourced analytics Run is not the scheduled lane');
  } else {
    if (run.event !== 'workflow_run') fail('replay-sourced analytics Run is not workflow_run');
    if (source.name !== REPLAY_WORKFLOW.name ||
        workflowPath(source.path) !== REPLAY_WORKFLOW.path ||
        source.event !== 'workflow_dispatch')
      fail('analytics source Run is not the trusted owner replay lane');
  }
  if (source.head_sha !== targetSha)
    fail('analytics source Run is not at the exact target');
  const storeCommits = [];
  for (const statement of statements)
    storeCommits.push(await verifyStoreCommit({repository, statement, get, run}));
  const records = storeCommits.flatMap((commit) => commit.records);
  if (!records.length) fail('Run Store publication has no verified record');
  return {
    schema_version: 1,
    kind: 'repository_analytics_publication',
    store: 'metrics',
    target_sha: targetSha,
    series: [...new Set(records.map((record) => record.series))],
    run: {
      id: run.id,
      run_attempt: run.run_attempt,
      name: ANALYTICS_WORKFLOW.name,
      path: ANALYTICS_WORKFLOW.path,
      event: run.event,
      head_branch: run.head_branch,
      head_sha: run.head_sha,
      status: run.status,
      conclusion: run.conclusion,
      created_at: run.created_at,
      updated_at: run.updated_at,
    },
    jobs: {
      collect: {id: collect.id, name: collect.name},
      publish: {id: publish.id, name: publish.name},
    },
    writer_mode: writerMode,
    source: {
      id: source.id,
      run_attempt: source.run_attempt,
      name: source.name,
      path: workflowPath(source.path),
      event: source.event,
      head_branch: source.head_branch,
      head_sha: source.head_sha,
      status: source.status,
      conclusion: source.conclusion,
      updated_at: source.updated_at,
    },
    receipt_artifact: receiptArtifact,
    readbacks: statements,
    store_commits: storeCommits,
    records,
    published_at: run.updated_at,
    verified_at: isoNow(now),
  };
}

export async function collectRepositoryAnalyticsPublication({
  repository = REPOSITORY,
  targetSha,
  runs,
  get,
  getText,
  now,
} = {}) {
  if (repository !== REPOSITORY || !COMMIT_SHA.test(String(targetSha ?? '')) ||
      !Array.isArray(runs) || typeof get !== 'function' ||
      typeof getText !== 'function')
    fail('invalid analytics collection request');
  const candidates = runs
    .filter((run) => run?.name === ANALYTICS_WORKFLOW.name &&
      workflowPath(run.path) === ANALYTICS_WORKFLOW.path &&
      run.head_sha === targetSha && run.head_branch === 'main' &&
      ['workflow_run', 'schedule'].includes(run.event) &&
      run.status === 'completed' && run.conclusion === 'success' &&
      positive(run.id) && positive(run.run_attempt))
    .sort((left, right) => right.id - left.id)
    .slice(0, 3);
  const errors = [];
  for (const candidate of candidates) {
    try {
      const receipt = await attestAnalyticsRun(
        {repository, targetSha, candidate, get, getText, now});
      if (receipt) return {receipt, errors};
    } catch (error) {
      errors.push('analytics run ' + candidate.id + ': ' + error.message);
    }
  }
  return {receipt: null, errors};
}

function parsePagesMarker(log) {
  const lines = logLines(log).filter((line) => line.includes(ANALYTICS_MARKER));
  if (lines.length !== 1)
    fail('missing or ambiguous public repository analytics marker');
  const text = lines[0].slice(lines[0].indexOf(ANALYTICS_MARKER) +
    ANALYTICS_MARKER.length).trim();
  let marker;
  try {
    marker = JSON.parse(text);
  } catch {
    fail('unparseable public repository analytics marker');
  }
  const keys = ['status', 'metrics_sha', 'months', 'days', 'latest',
    'source_commit', 'site_sha256'];
  if (!marker || typeof marker !== 'object' || Array.isArray(marker) ||
      Object.keys(marker).length !== keys.length ||
      !keys.every((key) => Object.hasOwn(marker, key)))
    fail('invalid public repository analytics marker fields');
  if (marker.status !== 'partial') fail('published analytics is not measured');
  if (!COMMIT_SHA.test(marker.metrics_sha ?? ''))
    fail('published analytics names no exact metrics revision');
  if (!COMMIT_SHA.test(marker.source_commit ?? ''))
    fail('published analytics latest day has no exact source commit');
  if (!DIGEST.test(marker.site_sha256 ?? ''))
    fail('published analytics names no exact site digest');
  if (!Number.isSafeInteger(marker.months) || marker.months < 1 || marker.months > 4)
    fail('published analytics month count is out of bounds');
  if (!Number.isSafeInteger(marker.days) || marker.days < 1 || marker.days > 90)
    fail('published analytics day count is out of bounds');
  if (typeof marker.latest !== 'string' || dayWindow(marker.latest).date !== marker.latest)
    fail('published analytics latest date is invalid');
  return marker;
}

function singleLogMatch(log, pattern, label) {
  const matches = [...logLines(log).join('\n').matchAll(pattern)];
  if (matches.length !== 1) fail('missing or ambiguous ' + label + ' receipt line');
  return matches[0];
}

async function readPublicSite(fetchImpl, targetSha) {
  const url = PUBLIC_SITE + '?revision=' + targetSha;
  const response = await fetchImpl(url, {
    method: 'GET',
    redirect: 'error',
    cache: 'no-store',
    credentials: 'omit',
    headers: {'Cache-Control': 'no-cache', 'Accept': 'application/json'},
    signal: AbortSignal.timeout(15000),
  });
  if (!response?.ok) fail('anonymous Pages site.json is unavailable');
  if (response.url !== url) fail('anonymous Pages site.json URL changed');
  if (!response.body) fail('anonymous Pages site.json has no body');
  const chunks = [];
  let total = 0;
  for await (const chunk of response.body) {
    const bytes = Buffer.from(chunk);
    total += bytes.length;
    if (total > MAX_PUBLIC_SITE_BYTES)
      fail('anonymous Pages site.json exceeds the byte budget');
    chunks.push(bytes);
  }
  return Buffer.concat(chunks);
}

async function attestPagesRun({repository, targetSha, candidate, get, getText,
  fetchImpl, now, readback}) {
  const run = await readRun(get, repository, candidate.id);
  requireCompletedMainRun(run, 'Pages Run');
  if (run.name !== PAGES_WORKFLOW.name ||
      workflowPath(run.path) !== PAGES_WORKFLOW.path)
    fail('Pages Run workflow identity mismatch');
  if (run.head_sha !== targetSha) fail('Pages Run is not at the exact target');
  if (!['push', 'workflow_dispatch'].includes(run.event))
    fail('Pages Run is not a trusted main publication event');
  const jobs = await readAttemptJobs(get, repository, run);
  const build = ownedJob(jobs, 'Build independent Pages', run, targetSha);
  const publish = ownedJob(jobs, 'Publish independent Pages', run, targetSha);
  requireSteps(build, PAGES_STEPS.build);
  requireSteps(publish, PAGES_STEPS.publish);
  const log = await getText('/repos/' + repository + '/actions/jobs/' +
    publish.id + '/logs', MAX_LOG_BYTES);
  const marker = parsePagesMarker(log);
  const closureMatch = singleLogMatch(log, CLOSURE_LINE, 'compiled Pages closure');
  const manifestMatch = singleLogMatch(log, MANIFEST_LINE, 'artifact manifest');
  const closureFiles = Number(closureMatch[1]);
  const closureSha = closureMatch[2];
  const manifestSha = manifestMatch[1];
  const attempts = readback?.attempts ?? 3;
  const delayMs = readback?.delayMs ?? 2000;
  const sleep = readback?.sleep ?? ((ms) => new Promise((done) => setTimeout(done, ms)));
  const siteBytes = await readPublicSite(fetchImpl, targetSha);
  if (sha256(siteBytes) !== marker.site_sha256)
    fail('anonymous Pages site.json digest differs from the publisher receipt');
  let site;
  try {
    site = JSON.parse(siteBytes.toString('utf8'));
  } catch {
    fail('anonymous Pages site.json is not JSON');
  }
  if (site?.schema_version !== 1 || site.source?.repository !== repository ||
      site.source?.main_sha !== targetSha ||
      site.source?.metrics_sha !== marker.metrics_sha)
    fail('anonymous Pages site.json source identity mismatch');
  const index = site.repository?.analytics_index;
  if (index === undefined) fail('anonymous Pages site.json has no analytics index');
  validateAnalyticsIndex(index, marker.metrics_sha);
  const analytics = await verifyPublishedAnalytics({
    siteBytes,
    expectedSiteSha: marker.site_sha256,
    base: PUBLIC_PAGES_BASE,
    revision: targetSha,
    fetchImpl,
    attempts,
    delayMs,
    sleep,
  });
  if (analytics.status !== marker.status ||
      analytics.metrics_sha !== marker.metrics_sha ||
      analytics.months !== marker.months || analytics.days !== marker.days ||
      analytics.latest !== marker.latest ||
      analytics.source_commit !== marker.source_commit ||
      analytics.site_sha256 !== marker.site_sha256)
    fail('anonymous analytics shard readback differs from the publisher receipt');
  const artifact = await verifyPublishedArtifact({
    base: PUBLIC_PAGES_BASE,
    expectedManifestSha: manifestSha,
    revision: targetSha,
    fetchImpl,
    attempts,
    delayMs,
    sleep,
  });
  if (artifact.files !== closureFiles || artifact.closure_sha256 !== closureSha ||
      artifact.manifest_sha256 !== manifestSha)
    fail('compiled Pages closure readback differs from the publisher receipt');
  const metricsCommit = await get('/repos/' + repository + '/commits/' + marker.metrics_sha);
  if (metricsCommit?.sha !== marker.metrics_sha)
    fail('pinned metrics revision identity changed');
  const parents = Array.isArray(metricsCommit.parents)
    ? metricsCommit.parents.map((parent) => parent?.sha) : [];
  if (parents.length < 1 || parents.length > 2 ||
      parents.some((sha) => !COMMIT_SHA.test(sha ?? '')))
    fail('pinned metrics revision has no bounded parent identity');
  const treeSha = metricsCommit.commit?.tree?.sha;
  const tree = await readTreeEntries(get, repository, treeSha);
  const daily = new Map();
  for (const entry of tree) {
    if (entry?.type !== 'blob') continue;
    const match = DAILY_PATH.exec(String(entry.path ?? ''));
    if (!match || match[4] !== 'semantic-history-preview-v2') continue;
    const date = [match[1], match[2], match[3]].join('-');
    if (daily.has(date)) fail('pinned metrics revision has duplicate daily records');
    daily.set(date, entry);
  }
  if (!daily.size) fail('pinned metrics revision has no semantic daily records');
  const latestEntry = daily.get(marker.latest);
  if (!latestEntry || !COMMIT_SHA.test(latestEntry.sha ?? ''))
    fail('published latest day is absent from the pinned metrics revision');
  const latestBytes = await readBlob(get, repository, latestEntry.sha);
  const latest = validateStoredRecord(latestBytes, latestEntry.path);
  if (latest.date !== marker.latest || latest.commit !== marker.source_commit ||
      latest.status !== 'partial')
    fail('pinned latest record does not match the published projection');
  for (const day of index.summary.days)
    if (!daily.has(day.date))
      fail('published history day is absent from the pinned metrics revision');
  const newest = [...daily.keys()].sort().at(-1);
  if (newest !== marker.latest)
    fail('published latest day is not the newest pinned metrics record');
  return {
    schema_version: 1,
    kind: 'repository_analytics_pages_publication',
    target_sha: targetSha,
    url: PUBLIC_PAGES_BASE + '/',
    run: {
      id: run.id,
      run_attempt: run.run_attempt,
      name: PAGES_WORKFLOW.name,
      path: PAGES_WORKFLOW.path,
      event: run.event,
      head_branch: run.head_branch,
      head_sha: run.head_sha,
      status: run.status,
      conclusion: run.conclusion,
      created_at: run.created_at,
      updated_at: run.updated_at,
    },
    jobs: {
      build: {id: build.id, name: build.name},
      publish: {id: publish.id, name: publish.name},
    },
    publication: {
      marker,
      site: {
        url: PUBLIC_SITE + '?revision=' + targetSha,
        sha256: marker.site_sha256,
        source: {
          repository: site.source.repository,
          main_sha: site.source.main_sha,
          metrics_sha: site.source.metrics_sha,
        },
        months: index.months.map((month) => ({...month})),
      },
      analytics: {
        status: analytics.status,
        series: index.summary.series,
        metrics_sha: marker.metrics_sha,
        months: analytics.months,
        days: analytics.days,
        latest: analytics.latest,
        source_commit: analytics.source_commit,
      },
      closure: {
        files: artifact.files,
        digest: artifact.closure_sha256,
        manifest_sha256: artifact.manifest_sha256,
      },
    },
    metrics_source: {
      commit: marker.metrics_sha,
      parents,
      tree_sha: treeSha,
      semantic_day_count: daily.size,
    },
    metrics_latest_record: {
      path: latestEntry.path,
      blob_sha: latestEntry.sha,
      bytes: latestBytes.length,
      sha256: sha256(latestBytes),
      commit: latest.commit,
      date: latest.date,
      status: latest.status,
    },
    published_at: run.updated_at,
    verified_at: isoNow(now),
  };
}

export async function collectRepositoryAnalyticsPagesPublication({
  repository = REPOSITORY,
  targetSha,
  runs,
  get,
  getText,
  fetchImpl = fetch,
  now,
  readback = {},
} = {}) {
  if (repository !== REPOSITORY || !COMMIT_SHA.test(String(targetSha ?? '')) ||
      !Array.isArray(runs) || typeof get !== 'function' ||
      typeof getText !== 'function' || typeof fetchImpl !== 'function')
    fail('invalid Pages analytics collection request');
  const candidates = runs
    .filter((run) => run?.name === PAGES_WORKFLOW.name &&
      workflowPath(run.path) === PAGES_WORKFLOW.path &&
      run.head_sha === targetSha && run.head_branch === 'main' &&
      ['push', 'workflow_dispatch'].includes(run.event) &&
      run.status === 'completed' && run.conclusion === 'success' &&
      positive(run.id) && positive(run.run_attempt))
    .sort((left, right) => right.id - left.id)
    .slice(0, 3);
  const errors = [];
  for (const candidate of candidates) {
    try {
      const receipt = await attestPagesRun({
        repository, targetSha, candidate, get, getText, fetchImpl, now, readback,
      });
      if (receipt) return {receipt, errors};
    } catch (error) {
      errors.push('Pages run ' + candidate.id + ': ' + error.message);
    }
  }
  return {receipt: null, errors};
}

function observationEvidence(query, reader, receipt, producer) {
  const targetSha = String(query.target_sha ?? '').toLowerCase();
  return buildEvidence({
    kind: 'source.observation',
    subject: {
      repository: query.repository,
      sha: targetSha,
      kind: 'workflow_run',
      id: String(receipt.run.id) + ':' + String(receipt.run.run_attempt),
    },
    producer,
    source: {
      kind: 'github.api',
      locator: {
        repository: query.repository,
        endpoint: '/repos/' + query.repository + '/actions/runs/' + receipt.run.id,
      },
    },
    relation: {kind: 'exact_target', target_sha: targetSha},
    observed_at: isoNow(reader?.now),
    authoritative: true,
    query,
    payload: {
      observation_type: receipt.kind,
      status: 'published',
      target_sha: targetSha,
      receipt,
    },
  });
}

export function repositoryAnalyticsPublicationEvidence(query, reader, receipt) {
  if (receipt?.kind !== 'repository_analytics_publication')
    fail('not a repository analytics publication receipt');
  return observationEvidence(query, reader, receipt, 'metrics-repository-analytics');
}

export function repositoryAnalyticsPagesEvidence(query, reader, receipt) {
  if (receipt?.kind !== 'repository_analytics_pages_publication')
    fail('not a repository analytics Pages publication receipt');
  return observationEvidence(query, reader, receipt, 'deploy-pages-analytics');
}

// ---------------------------------------------------------------------------
// Deterministic positive/negative fixtures. The mocked Git objects and logs
// reproduce the producer contracts above; every negative mutates exactly one
// authenticated fact.
// ---------------------------------------------------------------------------

function recordFixture(date) {
  const counts = {physical: 1, code: 1, comment_only: 0, blank: 0, unknown: 0, inline_comment: 0};
  const zero = {physical: 0, code: 0, comment_only: 0, blank: 0, unknown: 0, inline_comment: 0};
  const group = {language: 'Rust', content_kind: 'source', origin: 'authored',
    module: 'crates/nession-agent', purpose: 'product'};
  const payload = {
    schema_version: 1,
    series: 'semantic-history-preview-v2',
    date,
    timezone: 'Asia/Shanghai',
    cutoff: new Date(dayWindow(date).end).toISOString(),
    provenance: 'reconstructed',
    reconstruction_algorithm: 'first-parent-committer-prefix-v1',
    source: {commit: 'a'.repeat(40), tree: 'a'.repeat(40), baseline: null},
    stock: {
      tracked_entries: 1, regular_files: 1, blob_bytes: 2, directories: 0,
      physical_lines: 1, blank_lines: 0,
      by_kind: {text: 1, binary: 0, unknown: 0, symlink: 0, gitlink: 0, lfs_pointer: 0},
      by_extension: [{category: 'extension', extension: '.rs', entries: 1,
        text_files: 1, blob_bytes: 2, physical_lines: 1, blank_lines: 0}],
      semantic: {
        version: 'semantic-preview-v2', total: counts,
        groups: [{...group, ...counts}],
        file_groups: [{...group, text_files: 1}],
        diagnostics: {parser_unavailable: 0, parse_error: 0, unclassified_lines: 0},
      },
    },
    delta: null,
    flow: {
      commits: 1, additions: 1, deletions: 0, binary_or_nontext_changes: 0,
      rename_records: 0, changed_file_records: 1, churn: 1, net: 1,
      semantics: 'git-first-parent-physical-numstat-v1',
      semantic: {
        semantics: 'git-first-parent-semantic-line-map-v1',
        additions: counts, deletions: zero,
        groups: [{...group, additions: counts, deletions: zero}],
        nontext_changes: 0, reclassified_lines: 0,
      },
    },
    quality: {status: 'partial', inventory: 'measured', language: 'partial',
      purpose: 'partial', reason: 'semantic_coverage_and_flow_incomplete'},
    semantic_identity: SEMANTIC_IDENTITY,
  };
  return Buffer.from(canonicalJson({payload, sha256: payloadDigest(payload)}) + '\n');
}

async function selfTest() {
  const target = 'd'.repeat(40);
  const storeCommit = 'e'.repeat(40);
  const parentCommit = 'f'.repeat(40);
  const recordBytes = recordFixture('2026-12-01');
  const recordPath = 'repository/daily/2026/12/01/semantic-history-preview-v2.json';
  const recordBlob = gitBlobOid(recordBytes);
  const nonDaily = [
    {path: 'health/observations.json', mode: '100644', type: 'blob', sha: '1'.repeat(40), size: 3},
    {path: 'agent/telemetry.json', mode: '100644', type: 'blob', sha: '2'.repeat(40), size: 4},
  ];
  const parentTree = [...nonDaily, {
    path: 'repository/daily/2026/11/30/semantic-history-preview-v2.json',
    mode: '100644', type: 'blob', sha: '3'.repeat(40), size: 5,
  }];
  const commitTree = [...nonDaily, {
    path: recordPath, mode: '100644', type: 'blob', sha: recordBlob,
    size: recordBytes.length,
  }];
  const commitUrl = '/repos/' + REPOSITORY + '/commits/' + storeCommit;
  const parentUrl = '/repos/' + REPOSITORY + '/commits/' + parentCommit;
  const run = {
    id: 101, run_attempt: 1, name: ANALYTICS_WORKFLOW.name,
    path: ANALYTICS_WORKFLOW.path, event: 'workflow_run', head_branch: 'main',
    head_sha: target, status: 'completed', conclusion: 'success',
    created_at: '2026-12-03T15:16:14Z', updated_at: '2026-12-03T15:18:45Z',
    repository: {full_name: REPOSITORY}, head_repository: {full_name: REPOSITORY},
  };
  const sourceRun = {
    id: 202, run_attempt: 1, name: REPLAY_WORKFLOW.name,
    path: REPLAY_WORKFLOW.path, event: 'workflow_dispatch', head_branch: 'main',
    head_sha: target, status: 'completed', conclusion: 'success',
    created_at: '2026-12-03T15:15:00Z', updated_at: '2026-12-03T15:16:10Z',
    repository: {full_name: REPOSITORY}, head_repository: {full_name: REPOSITORY},
  };
  const steps = (names, extra = []) => [...names, ...extra].map((name) => ({
    name, status: 'completed', conclusion: 'success',
  }));
  const jobsPayload = {total_count: 2, jobs: [
    {id: 901, run_id: 101, run_attempt: 1, head_sha: target, name: 'collect',
      status: 'completed', conclusion: 'success', steps: steps(ANALYTICS_STEPS.collect)},
    {id: 902, run_id: 101, run_attempt: 1, head_sha: target, name: 'publish',
      status: 'completed', conclusion: 'success',
      steps: steps(ANALYTICS_STEPS.publish,
        ['Mint scoped App token for orphan Run Store updates'])},
  ]};
  const artifactName = 'run-store-receipt-101-1-repository-analytics';
  const artifactsPayload = {total_count: 1, artifacts: [{
    id: 301, name: artifactName, size_in_bytes: 955, expired: false,
    digest: 'sha256:' + '4'.repeat(64),
    workflow_run: {id: 101, head_sha: target},
  }]};
  const readback = {
    schema_version: 1, kind: 'run_store_receipt_readback', store: 'metrics',
    commit_sha: storeCommit, ingester_run_id: '101', source_run_id: '202',
    checked_records: 1, changed_records: 1, claim: READBACK_CLAIM,
  };
  const log = '2026-12-03T15:18:39.0000000Z ' + JSON.stringify(readback) + '\n';
  const treeSha = 'a'.repeat(40);
  const parentTreeSha = 'c'.repeat(40);
  const routes = new Map([
    ['/repos/' + REPOSITORY + '/actions/runs/101', run],
    ['/repos/' + REPOSITORY + '/actions/runs/202', sourceRun],
    ['/repos/' + REPOSITORY + '/actions/runs/101/attempts/1/jobs?per_page=100', jobsPayload],
    ['/repos/' + REPOSITORY + '/actions/runs/101/artifacts?per_page=100', artifactsPayload],
    [commitUrl, {sha: storeCommit, parents: [{sha: parentCommit}],
      commit: {tree: {sha: treeSha}},
      files: [{filename: recordPath, status: 'added', sha: recordBlob}]}],
    [parentUrl, {sha: parentCommit, parents: [{sha: 'b'.repeat(40)}],
      commit: {tree: {sha: parentTreeSha}}}],
    ['/repos/' + REPOSITORY + '/git/blobs/' + recordBlob,
      {sha: recordBlob, encoding: 'base64', content: recordBytes.toString('base64'),
        size: recordBytes.length}],
    ['/repos/' + REPOSITORY + '/git/trees/' + treeSha + '?recursive=1',
      {sha: treeSha, truncated: false, tree: commitTree}],
    ['/repos/' + REPOSITORY + '/git/trees/' + parentTreeSha + '?recursive=1',
      {sha: parentTreeSha, truncated: false, tree: parentTree}],
  ]);
  const get = async (apiPath) => {
    if (!routes.has(apiPath)) throw Error('unexpected API path ' + apiPath);
    return routes.get(apiPath);
  };
  const readJobLog = async (apiPath, maxBytes) => {
    assert.equal(apiPath, '/repos/' + REPOSITORY + '/actions/jobs/902/logs');
    assert.equal(maxBytes, MAX_LOG_BYTES);
    return log;
  };
  const collected = await collectRepositoryAnalyticsPublication({
    targetSha: target, runs: [run], get, getText: readJobLog,
    now: () => new Date('2026-12-03T16:00:00Z'),
  });
  assert.ok(collected.receipt, JSON.stringify(collected.errors));
  assert.equal(collected.receipt.records.length, 1);
  assert.equal(collected.receipt.records[0].path, recordPath);
  assert.equal(collected.receipt.records[0].commit, 'a'.repeat(40));
  assert.equal(collected.receipt.store_commits[0].non_daily_unchanged, true);
  assert.equal(collected.receipt.writer_mode, 'app');
  assert.equal(collected.receipt.published_at, '2026-12-03T15:18:45Z');
  const query = {repository: REPOSITORY, target_sha: target, stage: 'post-merge'};
  const fact = repositoryAnalyticsPublicationEvidence(
    query, {now: () => new Date('2026-12-03T16:00:00Z')}, collected.receipt);
  assert.equal(fact.kind, 'source.observation');
  assert.equal(fact.payload.observation_type, 'repository_analytics_publication');
  assert.equal(fact.relation.kind, 'exact_target');

  const expectAnalyticsFailure = async (mutate, pattern) => {
    const scopedRoutes = new Map(routes);
    let scopedLog = log;
    mutate(scopedRoutes, (value) => { scopedLog = value; });
    const result = await collectRepositoryAnalyticsPublication({
      targetSha: target, runs: [run],
      get: async (apiPath) => {
        if (!scopedRoutes.has(apiPath)) throw Error('unexpected API path ' + apiPath);
        return scopedRoutes.get(apiPath);
      },
      getText: async () => scopedLog,
    });
    assert.equal(result.receipt, null);
    assert.ok(result.errors.some((error) => pattern.test(error)),
      'expected ' + pattern + ', got ' + JSON.stringify(result.errors));
  };
  await expectAnalyticsFailure((scoped) => {
    scoped.set(commitUrl, {
      ...scoped.get(commitUrl),
      files: [{filename: 'health/observations.json', status: 'added', sha: recordBlob}],
    });
  }, /non-daily path/);
  await expectAnalyticsFailure((scoped) => {
    scoped.set(commitUrl, {
      ...scoped.get(commitUrl),
      files: [...scoped.get(commitUrl).files, {
        filename: 'repository/daily/2026/12/02/semantic-history-preview-v2.json',
        status: 'added', sha: recordBlob,
      }],
    });
  }, /changed count/);
  await expectAnalyticsFailure((scoped) => {
    scoped.set('/repos/' + REPOSITORY + '/git/blobs/' + recordBlob,
      {...scoped.get('/repos/' + REPOSITORY + '/git/blobs/' + recordBlob),
        content: Buffer.from('{"payload":{}}\n').toString('base64')});
  }, /do not match their object id|record/);
  await expectAnalyticsFailure((scoped) => {
    scoped.set('/repos/' + REPOSITORY + '/git/trees/' + parentTreeSha + '?recursive=1',
      {...scoped.get('/repos/' + REPOSITORY + '/git/trees/' + parentTreeSha + '?recursive=1'),
        tree: [...parentTree.slice(1), {...nonDaily[0], sha: '9'.repeat(40)}]});
  }, /non-daily health\/Agent data/);
  await expectAnalyticsFailure((scoped) => {
    scoped.set('/repos/' + REPOSITORY + '/actions/runs/101/artifacts?per_page=100',
      {total_count: 0, artifacts: []});
  }, /receipt artifact/);
  await expectAnalyticsFailure((scoped) => {
    scoped.set('/repos/' + REPOSITORY + '/actions/runs/202',
      {...sourceRun, name: 'Foreign Workflow'});
  }, /owner replay lane/);
  await expectAnalyticsFailure((_, setLog) => {
    setLog(log.replace('"changed_records":1', '"changed_records":2'));
  }, /changed record count/);
  const foreignRun = await collectRepositoryAnalyticsPublication({
    targetSha: target, runs: [{...run, head_sha: 'b'.repeat(40)}],
    get, getText: readJobLog,
  });
  assert.equal(foreignRun.receipt, null);
  assert.deepEqual(foreignRun.errors, []);

  // --- Pages publication with anonymous HTTPS readback -------------------
  const metricsSha = '5'.repeat(40);
  const counts = {physical: 1, code: 1, comment_only: 0, blank: 0, unknown: 0, inline_comment: 0};
  const analytics = {
    schema_version: 1, status: 'partial', metrics_sha: metricsSha,
    series: 'semantic-history-preview-v2',
    days: [{
      date: '2026-12-01', status: 'partial', commit: 'a'.repeat(40),
      physical: 1, files: 1, blank: 0, additions: 1, deletions: 0, churn: 1,
      semantic: {
        total: counts,
        language: [{name: 'Rust', ...counts}],
        purpose: [{name: 'product', ...counts}],
        module: [{name: 'crates/nession-agent', ...counts}],
      },
    }],
  };
  const split = splitAnalytics(analytics, metricsSha);
  const siteBytes = Buffer.from(JSON.stringify({
    schema_version: 1,
    source: {repository: REPOSITORY, main_sha: target, metrics_sha: metricsSha},
    repository: {analytics_index: split.index},
  }) + '\n');
  const siteSha = sha256(siteBytes);
  const shardBytes = new Map();
  for (const [file, bytes] of split.files) shardBytes.set(file, bytes);
  const closureFiles = [
    {path: 'index.html', sha256: sha256(Buffer.from('index')), bytes: 5},
    {path: 'workflows.html', sha256: sha256(Buffer.from('workflows')), bytes: 9},
  ];
  const closureSha = sha256(closureFiles.map((file) =>
    file.path + '\0' + file.sha256).join('\n'));
  const manifestBytes = Buffer.from(JSON.stringify({
    schema_version: 1, entrypoints: ['index.html', 'workflows.html'],
    files: closureFiles, closure_sha256: closureSha,
  }) + '\n');
  const manifestSha = sha256(manifestBytes);
  const pagesRun = {
    id: 303, run_attempt: 1, name: PAGES_WORKFLOW.name,
    path: PAGES_WORKFLOW.path, event: 'workflow_dispatch', head_branch: 'main',
    head_sha: target, status: 'completed', conclusion: 'success',
    created_at: '2026-12-03T15:19:06Z', updated_at: '2026-12-03T15:21:55Z',
    repository: {full_name: REPOSITORY}, head_repository: {full_name: REPOSITORY},
  };
  const pagesJobs = {total_count: 2, jobs: [
    {id: 401, run_id: 303, run_attempt: 1, head_sha: target,
      name: 'Build independent Pages', status: 'completed', conclusion: 'success',
      steps: steps(PAGES_STEPS.build)},
    {id: 402, run_id: 303, run_attempt: 1, head_sha: target,
      name: 'Publish independent Pages', status: 'completed', conclusion: 'success',
      steps: steps(PAGES_STEPS.publish)},
  ]};
  const pagesLog = [
    '2026-12-03T15:21:49.0000000Z ' + ANALYTICS_MARKER + JSON.stringify({
      status: 'partial', metrics_sha: metricsSha, months: 1, days: 1,
      latest: '2026-12-01', source_commit: 'a'.repeat(40), site_sha256: siteSha,
    }),
    '2026-12-03T15:21:50.0000000Z Compiled Pages closure: 2 files · digest `' +
      closureSha + '`',
    '2026-12-03T15:21:50.0000000Z Artifact manifest SHA-256: `' + manifestSha +
      '` (trusted build output)',
    '',
  ].join('\n');
  const metricsTreeSha = '7'.repeat(40);
  const pagesRoutes = new Map([
    ['/repos/' + REPOSITORY + '/actions/runs/303', pagesRun],
    ['/repos/' + REPOSITORY + '/actions/runs/303/attempts/1/jobs?per_page=100', pagesJobs],
    ['/repos/' + REPOSITORY + '/commits/' + metricsSha,
      {sha: metricsSha, parents: [{sha: storeCommit}], commit: {tree: {sha: metricsTreeSha}}}],
    ['/repos/' + REPOSITORY + '/git/trees/' + metricsTreeSha + '?recursive=1',
      {sha: metricsTreeSha, truncated: false, tree: [
        ...nonDaily,
        {path: recordPath, type: 'blob', mode: '100644', sha: recordBlob,
          size: recordBytes.length},
      ]}],
    ['/repos/' + REPOSITORY + '/git/blobs/' + recordBlob,
      {sha: recordBlob, encoding: 'base64', content: recordBytes.toString('base64'),
        size: recordBytes.length}],
  ]);
  const publicRoutes = new Map([
    [PUBLIC_SITE + '?revision=' + target, siteBytes],
    [PUBLIC_PAGES_BASE + '/artifact-manifest.json?revision=' + target, manifestBytes],
    [PUBLIC_PAGES_BASE + '/index.html?revision=' + target, Buffer.from('index')],
    [PUBLIC_PAGES_BASE + '/workflows.html?revision=' + target, Buffer.from('workflows')],
  ]);
  for (const month of split.index.months)
    publicRoutes.set(PUBLIC_PAGES_BASE + '/' + shardPath(month.month) +
      '?revision=' + target, split.files.get(shardPath(month.month)));
  const fetchImpl = async (url) => {
    if (!publicRoutes.has(url)) return {ok: false, status: 404, url};
    const bytes = publicRoutes.get(url);
    return {
      ok: true, status: 200, url,
      arrayBuffer: async () => bytes,
      body: (async function* () { yield bytes; })(),
    };
  };
  const pagesGet = async (apiPath) => {
    if (!pagesRoutes.has(apiPath)) throw Error('unexpected API path ' + apiPath);
    return pagesRoutes.get(apiPath);
  };
  const pagesReadLog = async (apiPath) => {
    assert.equal(apiPath, '/repos/' + REPOSITORY + '/actions/jobs/402/logs');
    return pagesLog;
  };
  const pagesCollected = await collectRepositoryAnalyticsPagesPublication({
    targetSha: target, runs: [pagesRun], get: pagesGet, getText: pagesReadLog,
    fetchImpl, now: () => new Date('2026-12-03T16:10:00Z'),
    readback: {attempts: 1, delayMs: 0, sleep: async () => {}},
  });
  assert.ok(pagesCollected.receipt, JSON.stringify(pagesCollected.errors));
  assert.equal(pagesCollected.receipt.publication.site.sha256, siteSha);
  assert.equal(pagesCollected.receipt.publication.closure.files, 2);
  assert.equal(pagesCollected.receipt.metrics_latest_record.commit, 'a'.repeat(40));
  assert.equal(pagesCollected.receipt.metrics_source.parents[0], storeCommit);
  const pagesFact = repositoryAnalyticsPagesEvidence(
    query, {now: () => new Date('2026-12-03T16:10:00Z')}, pagesCollected.receipt);
  assert.equal(pagesFact.payload.observation_type, 'repository_analytics_pages_publication');

  const expectPagesFailure = async (mutate, pattern) => {
    const scopedRoutes = new Map(pagesRoutes);
    const scopedPublic = new Map(publicRoutes);
    let scopedLog = pagesLog;
    mutate(scopedRoutes, scopedPublic, (value) => { scopedLog = value; });
    const result = await collectRepositoryAnalyticsPagesPublication({
      targetSha: target, runs: [pagesRun],
      get: async (apiPath) => {
        if (!scopedRoutes.has(apiPath)) throw Error('unexpected API path ' + apiPath);
        return scopedRoutes.get(apiPath);
      },
      getText: async () => scopedLog,
      fetchImpl: async (url) => {
        if (!scopedPublic.has(url)) return {ok: false, status: 404, url};
        const bytes = scopedPublic.get(url);
        return {
          ok: true, status: 200, url,
          arrayBuffer: async () => bytes,
          body: (async function* () { yield bytes; })(),
        };
      },
      readback: {attempts: 1, delayMs: 0, sleep: async () => {}},
    });
    assert.equal(result.receipt, null);
    assert.ok(result.errors.some((error) => pattern.test(error)),
      'expected ' + pattern + ', got ' + JSON.stringify(result.errors));
  };
  await expectPagesFailure((_, scopedPublic) => {
    scopedPublic.set(PUBLIC_SITE + '?revision=' + target,
      Buffer.from(JSON.stringify({schema_version: 1, source: {}})));
  }, /digest differs/);
  await expectPagesFailure((_, scopedPublic) => {
    scopedPublic.set(PUBLIC_PAGES_BASE + '/artifact-manifest.json?revision=' + target,
      Buffer.from(JSON.stringify({
        schema_version: 1, entrypoints: ['index.html', 'workflows.html'],
        files: closureFiles, closure_sha256: '9'.repeat(64),
      })));
  }, /closure|manifest/i);
  await expectPagesFailure((scoped) => {
    scoped.set('/repos/' + REPOSITORY + '/git/trees/' + metricsTreeSha + '?recursive=1',
      {sha: metricsTreeSha, truncated: false, tree: [...nonDaily, {
        path: 'repository/daily/2026/11/30/semantic-history-preview-v2.json',
        type: 'blob', mode: '100644', sha: recordBlob, size: recordBytes.length,
      }]});
  }, /absent from the pinned metrics revision/);
  await expectPagesFailure((_, __, setLog) => {
    setLog(pagesLog.replace('"days":1', '"days":2'));
  }, /shard readback differs/);
  const foreignPages = await collectRepositoryAnalyticsPagesPublication({
    targetSha: target, runs: [{...pagesRun, event: 'pull_request'}],
    get: pagesGet, getText: pagesReadLog, fetchImpl,
  });
  assert.equal(foreignPages.receipt, null);
  assert.deepEqual(foreignPages.errors, []);
  return 'repository analytics acceptance evidence self-test passed';
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv[2] === 'self-test') {
    console.log(await selfTest());
  } else {
    console.error('usage: repository-analytics-acceptance-evidence.mjs self-test');
    process.exitCode = 2;
  }
}
