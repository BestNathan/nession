'use strict';
// Credential-free public readback for the #5312 Repository Metrics Cases.
//
// Post-merge Case verifiers run against the exact target SHA with no GitHub
// token. They may read only public GitHub REST/raw content and the public
// Pages deployment. Every fact is re-bound to GitHub-owned run/attempt, Job,
// step, Artifact, commit and public bytes; a transient network or API failure
// propagates as TransientReadbackError so the caller emits Pending rather than
// a fabricated Pass/Fail.
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { TransientReadbackError } = require('./single-trunk-readback.cjs');

const REPOSITORY = 'BestNathan/nession';
const API = 'https://api.github.com/repos/' + REPOSITORY;
const RAW = 'https://raw.githubusercontent.com/' + REPOSITORY + '/';
const PAGES = 'https://bestnathan.github.io/nession/';
const METRICS_WORKFLOW = '.github/workflows/metrics-repository.yml';
const REPLAY_WORKFLOW = '.github/workflows/metrics-replay-request.yml';
const REPLAY_NAME = 'Metrics / Replay Request';
const METRICS_NAME = 'Metrics / Repository Health';
const SHA = /^[a-f0-9]{40}$/;
const PROJECTION_FILES = Object.freeze([
  'metrics.json',
  'repo-metrics-dark.svg',
  'repo-metrics-light.svg',
]);
const HEALTH_KEYS = Object.freeze([
  'rust-test-unit',
  'rust-test-integration',
  'rust-coverage',
  'web-test-unit',
  'web-test-integration',
  'web-coverage',
  'e2e-playwright',
]);
const SOURCE_LABELS = Object.freeze({
  'rust-test-unit': 'Rust unit',
  'rust-test-integration': 'Rust integration',
  'rust-coverage': 'Rust coverage',
  'web-test-unit': 'Web unit',
  'web-test-integration': 'Web integration',
  'web-coverage': 'Web coverage',
  'e2e-playwright': 'Full E2E',
});
const ROOT = path.resolve(__dirname, '../../..');

const positive = (value) => Number.isSafeInteger(value) && value > 0;
let collectOwner;

async function loadCollectOwner() {
  if (!collectOwner) {
    collectOwner = import(pathToFileURL(
      path.join(ROOT, 'scripts/collect-repo-health.mjs')).href);
  }
  return collectOwner;
}

async function readText(url, headers = {}, allowMissing = false) {
  let response;
  try {
    response = await fetch(url, {
      headers: {
        'User-Agent': 'nession-5312-metrics-readback',
        'Cache-Control': 'no-cache',
        ...headers,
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
  return response.text();
}

async function api(resource, options = {}) {
  const body = await readText(API + '/' + resource,
    { Accept: 'application/vnd.github+json' }, !!options.allowMissing);
  return body === null ? null : JSON.parse(body);
}

async function raw(revision, file, options = {}) {
  assert.ok(revision === 'metrics' || SHA.test(String(revision)),
    'public metrics ref must be the metrics branch or an exact commit SHA');
  assert.ok(['metrics.json', 'repo-metrics-dark.svg', 'repo-metrics-light.svg'].includes(file),
    'unexpected public metrics file ' + file);
  return readText(RAW + revision + '/' + file, {}, !!options.allowMissing);
}

async function pagesText(relative, options = {}) {
  assert.ok(relative === '' || relative === 'data/site.json' ||
    /^assets\/[A-Za-z0-9_.-]{1,120}\.js$/.test(relative),
  'unexpected public Pages path ' + relative);
  return readText(PAGES + relative,
    { Accept: relative.endsWith('.json') ? 'application/json' : '*/*' },
    !!options.allowMissing);
}

async function readMetricsSnapshot(ref, options = {}) {
  const body = await raw(ref, 'metrics.json', options);
  if (body === null) return null;
  const snapshot = JSON.parse(body);
  await validateMetricsSnapshot(snapshot, 'metrics.json@' + ref);
  return snapshot;
}

async function validateMetricsSnapshot(snapshot, label = 'metrics snapshot') {
  assert.ok(snapshot && typeof snapshot === 'object' && !Array.isArray(snapshot),
    label + ' is not an object');
  assert.deepEqual(Object.keys(snapshot).sort(), [
    'branch', 'commit_sha', 'efficiency', 'generated_at', 'health',
    'repository', 'repository_name', 'schema_version',
  ].sort(), label + ' has unexpected archive/cursor fields');
  assert.ok([3, 4].includes(snapshot.schema_version),
    label + ' is not schema 3 or 4');
  assert.equal(snapshot.repository_name, REPOSITORY, label + ' repository mismatch');
  assert.equal(snapshot.branch, 'main', label + ' branch mismatch');
  assert.match(String(snapshot.commit_sha), SHA, label + ' commit_sha invalid');
  assert.ok(Number.isFinite(Date.parse(snapshot.generated_at)),
    label + ' generated_at invalid');
  assert.ok(snapshot.health && typeof snapshot.health === 'object' &&
    !Array.isArray(snapshot.health), label + ' health is missing');
  assert.deepEqual(Object.keys(snapshot.health).sort(), HEALTH_KEYS.slice().sort(),
    label + ' health keys mismatch');
  const owner = await loadCollectOwner();
  for (const key of HEALTH_KEYS) {
    const slot = snapshot.health[key];
    assert.ok(slot && typeof slot === 'object' && !Array.isArray(slot),
      label + ' ' + key + ' slot invalid');
    const expectedSlotKeys = snapshot.schema_version === 4
      ? ['age', 'applicability', 'availability', 'discovery', 'latest_attempt', 'revision', 'sample', 'status']
      : ['discovery', 'latest_attempt', 'sample', 'status'];
    assert.deepEqual(Object.keys(slot).sort(), expectedSlotKeys,
      label + ' ' + key + ' must retain only latest measurement/attempt metadata');
    assert.ok(['fresh', 'stale', 'unavailable'].includes(slot.status),
      label + ' ' + key + ' status invalid');
    assert.ok(['complete', 'incomplete'].includes(slot.discovery),
      label + ' ' + key + ' discovery invalid');
    if (slot.status === 'unavailable') {
      assert.equal(slot.sample, null,
        label + ' ' + key + ' unavailable status must not retain a sample');
    } else {
      assert.ok(slot.sample && typeof slot.sample === 'object' &&
        !Array.isArray(slot.sample), label + ' ' + key + ' sample missing');
      assert.ok(await owner.validSample(slot.sample, key),
        label + ' ' + key + ' sample is not a valid complete measurement');
      assert.ok(positive(slot.sample.workflow_id) && positive(slot.sample.job_id),
        label + ' ' + key + ' sample lacks workflow/job identity');
      if (Object.hasOwn(slot.sample, 'artifact_id')) {
        assert.ok(positive(slot.sample.artifact_id),
          label + ' ' + key + ' sample artifact_id invalid');
      }
      const expected = slot.sample.source_sha === snapshot.commit_sha
        ? 'fresh' : 'stale';
      assert.equal(slot.status, expected,
        label + ' ' + key + ' status disagrees with source SHA');
    }
    if (slot.latest_attempt !== null) {
      const attempt = slot.latest_attempt;
      assert.ok(attempt && typeof attempt === 'object' && !Array.isArray(attempt),
        label + ' ' + key + ' latest_attempt invalid');
      assert.deepEqual(Object.keys(attempt).sort(), [
        'job_id', 'measured_at', 'outcome', 'run_attempt', 'run_id',
        'source_sha', 'workflow_id',
      ], label + ' ' + key + ' latest_attempt shape mismatch');
      assert.match(String(attempt.source_sha), SHA,
        label + ' ' + key + ' latest_attempt source_sha invalid');
      assert.ok(positive(attempt.workflow_id) && positive(attempt.job_id) &&
        positive(attempt.run_id) && positive(attempt.run_attempt),
      label + ' ' + key + ' latest_attempt ids invalid');
      assert.ok(Number.isFinite(Date.parse(attempt.measured_at)),
        label + ' ' + key + ' latest_attempt date invalid');
      assert.ok(['success', 'failure', 'cancelled', 'timed_out', 'skipped',
        'neutral', 'action_required', 'startup_failure'].includes(attempt.outcome),
      label + ' ' + key + ' latest_attempt outcome invalid');
    }
  }
}

async function isAncestor(ancestorSha, headSha) {
  assert.match(String(ancestorSha), SHA, 'ancestor SHA must be exact');
  assert.match(String(headSha), SHA, 'head SHA must be exact');
  const comparison = await api('compare/' + ancestorSha + '...' + headSha + '?per_page=1');
  return ['ahead', 'identical'].includes(comparison?.status);
}

async function metricsProjectionCommits(limit = 100) {
  const commits = await api('commits?sha=metrics&path=metrics.json&per_page=' +
    Math.min(Math.max(limit, 1), 100));
  assert.ok(Array.isArray(commits) && commits.length > 0,
    'the public metrics branch has no metrics.json commits');
  return commits;
}

async function latestProjectionCommit() {
  const commits = await metricsProjectionCommits(1);
  const full = await api('commits/' + commits[0].sha);
  const files = (full.files || []).map((file) => file.filename).sort();
  assert.deepEqual(files, PROJECTION_FILES.slice().sort(),
    'latest metrics projection commit changed unexpected archive/cursor paths');
  assert.equal((full.parents || []).length, 1,
    'latest metrics projection commit is not a single linear commit');
  return full;
}

async function projectionForRun(run) {
  const commits = await metricsProjectionCommits(100);
  const runStart = Date.parse(run.created_at) - 60000;
  const runEnd = Date.parse(run.updated_at) + 60000;
  for (const entry of commits) {
    const stamp = Date.parse(entry?.commit?.committer?.date ||
      entry?.commit?.author?.date);
    if (!Number.isFinite(stamp) || stamp < runStart || stamp > runEnd) continue;
    const snapshot = await readMetricsSnapshot(entry.sha);
    if (snapshot.commit_sha !== run.head_sha) continue;
    const generated = Date.parse(snapshot.generated_at);
    if (generated < Date.parse(run.created_at) - 60000 ||
        generated > Date.parse(run.updated_at) + 60000) continue;
    const full = await api('commits/' + entry.sha);
    const files = (full.files || []).map((file) => file.filename).sort();
    assert.deepEqual(files, PROJECTION_FILES.slice().sort(),
      'metrics projection commit changed unexpected archive/cursor paths');
    assert.equal((full.parents || []).length, 1,
      'metrics projection commit is not a single linear commit');
    const parentSha = full.parents[0].sha;
    const before = await readMetricsSnapshot(parentSha);
    assert.ok(Date.parse(before.generated_at) <= Date.parse(snapshot.generated_at),
      'projection generated_at regressed from its parent');
    assert.equal(snapshot.repository_name, REPOSITORY);
    return {
      commit: full,
      commit_sha: full.sha,
      snapshot,
      before,
      parent_sha: parentSha,
    };
  }
  return null;
}

function requiredJob(jobs, name) {
  const matches = jobs.filter((job) => job?.name === name);
  assert.equal(matches.length, 1, 'expected one ' + name + ' job');
  return matches[0];
}

function requiredStep(job, name) {
  const steps = (job.steps || []).filter((step) => step?.name === name);
  assert.equal(steps.length, 1,
    'job ' + job.name + ' is missing unique step ' + name);
  assert.equal(steps[0].status, 'completed',
    'step ' + name + ' did not complete');
  assert.equal(steps[0].conclusion, 'success',
    'step ' + name + ' did not succeed (' + steps[0].conclusion + ')');
  return steps[0];
}

async function inspectMetricsRun(run, expectedEvent) {
  assert.ok(run && positive(run.id), 'metrics run id is missing');
  const attempt = positive(run.run_attempt) ? run.run_attempt : 1;
  const detail = await api('actions/runs/' + run.id + '/attempts/' + attempt);
  assert.equal(detail?.path, METRICS_WORKFLOW,
    'run is not Metrics / Repository Health');
  assert.equal(detail.event, expectedEvent,
    'metrics run event mismatch (expected ' + expectedEvent + ')');
  assert.equal(detail.head_branch, 'main', 'metrics run is not on main');
  assert.equal(detail.repository?.full_name, REPOSITORY,
    'metrics run repository mismatch');
  assert.equal(detail.head_repository?.full_name, REPOSITORY,
    'metrics run head repository mismatch');
  assert.equal(detail.status, 'completed', 'metrics run has not completed');
  assert.equal(detail.conclusion, 'success',
    'metrics run did not succeed (' + detail.conclusion + ')');
  assert.match(String(detail.head_sha), SHA, 'metrics run head_sha invalid');
  assert.ok(positive(detail.run_attempt), 'metrics run attempt invalid');
  assert.ok(Number.isFinite(Date.parse(detail.created_at)) &&
    Number.isFinite(Date.parse(detail.updated_at)),
  'metrics run timestamps invalid');

  const jobBody = await api('actions/runs/' + detail.id + '/attempts/' +
    detail.run_attempt + '/jobs?per_page=100');
  assert.ok(Array.isArray(jobBody?.jobs), 'metrics run job inventory invalid');
  const authorize = requiredJob(jobBody.jobs, 'authorize-replay');
  const collect = requiredJob(jobBody.jobs, 'collect');
  const publish = requiredJob(jobBody.jobs, 'publish');
  for (const job of [authorize, collect, publish]) {
    assert.equal(job.status, 'completed', job.name + ' did not complete');
    assert.equal(job.conclusion, 'success',
      job.name + ' did not succeed (' + job.conclusion + ')');
    assert.equal(job.run_id, detail.id, job.name + ' belongs to another run');
    assert.equal(job.run_attempt, detail.run_attempt,
      job.name + ' belongs to another attempt');
    assert.equal(job.head_sha, detail.head_sha,
      job.name + ' belongs to another head SHA');
  }
  requiredStep(authorize, 'Authenticate owner/main replay request using GitHub REST');
  for (const step of [
    'Discover latest canonical Gate measurements',
    'Generate repository metrics',
    'Preserve data-only repository metrics candidate',
  ]) requiredStep(collect, step);
  for (const step of [
    'Validate and stage latest repository projection',
    'Publish durable metrics branch',
    'Verify immutable Git bytes before uploading Run Store receipts',
    'Preserve Run Store post-commit receipts',
  ]) requiredStep(publish, step);

  const artifactBody = await api('actions/runs/' + detail.id +
    '/artifacts?per_page=100');
  assert.ok(Array.isArray(artifactBody?.artifacts) &&
    artifactBody.artifacts.length <= 100, 'metrics artifact inventory invalid');
  const receiptName = 'run-store-receipt-' + detail.id + '-' +
    detail.run_attempt + '-repository';
  const receipts = artifactBody.artifacts.filter((artifact) =>
    artifact?.name === receiptName);
  assert.equal(receipts.length, 1,
    'metrics run lacks unique ' + receiptName + ' artifact');
  const receipt = receipts[0];
  assert.ok(positive(receipt.id), 'receipt artifact id invalid');
  assert.equal(receipt.expired, false, 'receipt artifact already expired');
  assert.match(String(receipt.digest), /^sha256:[a-f0-9]{64}$/,
    'receipt artifact digest invalid');
  assert.ok(Number.isFinite(Date.parse(receipt.created_at)) &&
    Number.isFinite(Date.parse(receipt.expires_at)),
  'receipt artifact timestamps invalid');
  assert.equal(receipt.workflow_run?.id, detail.id,
    'receipt artifact belongs to another run');
  assert.equal(receipt.workflow_run?.head_sha, detail.head_sha,
    'receipt artifact belongs to another head SHA');
  return { run: detail, receipt, jobs: { authorize, collect, publish } };
}

async function listWorkflowRuns(workflowPath, query) {
  const workflowId = String(workflowPath).replace(/^\.github\/workflows\//, '');
  assert.match(workflowId, /^[A-Za-z0-9_.-]+\.ya?ml$/,
    'workflow file name invalid');
  const body = await api('actions/workflows/' + workflowId + '/runs?per_page=50' +
    (query ? '&' + query : ''));
  assert.ok(Array.isArray(body?.workflow_runs) &&
    body.workflow_runs.length <= 50, 'workflow run inventory invalid');
  return body.workflow_runs;
}

async function findReplayRequest(sourceRun) {
  const requests = await listWorkflowRuns(REPLAY_WORKFLOW,
    'event=workflow_dispatch');
  const runCreated = Date.parse(sourceRun.created_at);
  const matching = requests.filter((request) =>
    request?.path === REPLAY_WORKFLOW &&
    request.event === 'workflow_dispatch' &&
    request.head_branch === 'main' &&
    request.head_sha === sourceRun.head_sha &&
    request.conclusion === 'success' &&
    Number.isFinite(Date.parse(request.created_at)) &&
    Date.parse(request.created_at) <= runCreated &&
    runCreated - Date.parse(request.created_at) <= 15 * 60000);
  matching.sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at));
  for (const candidate of matching) {
    const attempt = positive(candidate.run_attempt) ? candidate.run_attempt : 1;
    const source = await api('actions/runs/' + candidate.id + '/attempts/' + attempt);
    if (source?.path !== REPLAY_WORKFLOW ||
        source.event !== 'workflow_dispatch' ||
        source.head_branch !== 'main' ||
        source.head_sha !== sourceRun.head_sha ||
        source.status !== 'completed' ||
        source.conclusion !== 'success' ||
        source.name !== REPLAY_NAME ||
        source.repository?.full_name !== REPOSITORY ||
        source.head_repository?.full_name !== REPOSITORY) continue;
    assert.equal(String(source.actor?.login || '').toLowerCase(), 'bestnathan',
      'owner replay request was not authored by the repository owner');
    assert.equal(String(source.triggering_actor?.login || '').toLowerCase(),
      'bestnathan', 'owner replay request was not triggered by the repository owner');
    const workflow = await api('actions/workflows/' + source.workflow_id);
    assert.equal(workflow?.path, REPLAY_WORKFLOW,
      'replay request workflow identity mismatch');
    assert.equal(workflow?.name, REPLAY_NAME,
      'replay request workflow name mismatch');
    return source;
  }
  return null;
}

async function assertPublicSvg(ref, snapshot, label) {
  const updated = new Date(snapshot.generated_at).toISOString().replace('.000Z', 'Z');
  const result = [];
  for (const theme of ['dark', 'light']) {
    const svg = await raw(ref, 'repo-metrics-' + theme + '.svg');
    assert.ok(svg.startsWith('<?xml'), 'public ' + theme + ' SVG is not XML');
    assert.ok(svg.includes('main · ' + snapshot.commit_sha + ' · updated ' + updated),
      'public ' + theme + ' SVG header does not match snapshot SHA/generated_at');
    assert.ok(svg.includes('>SOURCES<'),
      'public ' + theme + ' SVG has no source section');
    const links = [...svg.matchAll(
      /<a href="https:\/\/github\.com\/BestNathan\/nession\/actions\/runs\/([1-9][0-9]*)"/g,
    )].map((match) => Number(match[1]));
    const sampleRuns = HEALTH_KEYS.filter((key) => snapshot.health[key].sample)
      .map((key) => snapshot.health[key].sample.run_id);
    assert.ok(sampleRuns.length > 0,
      'public ' + theme + ' SVG has no measured sample source links');
    for (const runId of new Set(sampleRuns)) {
      assert.ok(links.includes(runId),
        'public ' + theme + ' SVG lacks source link to run ' + runId);
    }
    for (const key of HEALTH_KEYS) {
      const slot = snapshot.health[key];
      if (slot.sample) {
        let suffix;
        if (snapshot.schema_version === 4) {
          const app = slot.applicability && slot.applicability.state;
          const stateLabel = app && app !== 'current' ? app : (slot.status === 'fresh' ? '' : slot.status);
          const overdue = slot.age && slot.age.overdue === true ? ' · overdue' : '';
          suffix = (stateLabel ? ' · ' + stateLabel : '') + overdue;
        } else {
          suffix = slot.status === 'fresh' ? '' : ' · ' + slot.status;
        }
        assert.ok(svg.includes(SOURCE_LABELS[key] + ': ' + slot.sample.run_id + suffix),
          'public ' + theme + ' SVG mislabels ' + key + ' source');
      } else {
        assert.ok(svg.includes(SOURCE_LABELS[key] + ': N/A · unavailable'),
          'public ' + theme + ' SVG must show ' + key + ' as unavailable/N/A');
      }
    }
    result.push({ theme, links: [...new Set(links)].length });
  }
  return { label, themes: result };
}

module.exports = {
  REPOSITORY, API, RAW, PAGES, METRICS_WORKFLOW, REPLAY_WORKFLOW,
  REPLAY_NAME, METRICS_NAME, SHA, PROJECTION_FILES, HEALTH_KEYS,
  SOURCE_LABELS, ROOT,
  api, raw, pagesText, readMetricsSnapshot, validateMetricsSnapshot,
  isAncestor, metricsProjectionCommits, latestProjectionCommit,
  projectionForRun, inspectMetricsRun, listWorkflowRuns,
  findReplayRequest, assertPublicSvg,
};
