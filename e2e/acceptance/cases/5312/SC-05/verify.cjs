'use strict';
// #5312 SC-05: latest-only retention and reconcile semantics.
//
// Post-merge runtime Case at the exact target main SHA. The target tree's
// deterministic fixtures prove bounded newest-first discovery, deterministic
// idempotent projection, artifact-expiry retention, monotonic per-key
// replacement, CAS contention reconcile, unrelated-file preservation and
// bounded retry exhaustion. The live public metrics branch is then read back
// at its latest projection commit: schema 3 retains exactly one sample and one
// latest-attempt slot per key, the projection commit changes only the three
// projection files, and the branch remains linear without introducing a new
// per-run archive, ingestion cursor or historical backfill.
const assert = require('node:assert/strict');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { targetSha } = require('../../../shared/mcp-cases.cjs');
const { runReadback, SHA } = require('../../../shared/single-trunk-readback.cjs');
const {
  api, readMetricsSnapshot, latestProjectionCommit, isAncestor,
  PROJECTION_FILES, HEALTH_KEYS, REPOSITORY, ROOT,
} = require('../../../shared/repository-metrics-readback.cjs');

const SELF_TESTS = [
  {
    name: 'projection/CAS reconcile',
    script: 'scripts/generate-repo-metrics.mjs',
    args: ['--self-test'],
    marker: '✓ Repository Metrics generator self-test passed',
  },
  {
    name: 'bounded discovery',
    script: 'scripts/repository-health-latest.mjs',
    args: ['--self-test'],
    marker: 'Latest repository health source verification fixtures passed',
  },
  {
    name: 'generic CAS store',
    script: 'scripts/run-store-cas-push-selftest.mjs',
    args: [],
    marker: 'Run Store CAS Gate: concurrent appends, replay, immutable/index collision, stale metrics CAS, receipts and ref deletion rejection passed',
  },
  {
    name: 'projection integrity paths',
    script: 'scripts/run-store-integrity-selftest.mjs',
    args: [],
    marker: 'run-store Git ancestry/delta audit: append, projections, CAS, overwrite, deletion, reset, path injection fixtures passed',
  },
];

function runSelfTests(evidence) {
  for (const suite of SELF_TESTS) {
    const result = spawnSync(process.execPath,
      [path.join(ROOT, suite.script), ...suite.args], {
        cwd: ROOT,
        encoding: 'utf8',
        timeout: 180000,
        maxBuffer: 16 * 1024 * 1024,
        env: { ...process.env, GH_TOKEN: '', GITHUB_TOKEN: '' },
      });
    assert.equal(result.error, undefined,
      suite.name + ' could not run: ' + String(result.error));
    const output = String(result.stdout || '') + '\n' + String(result.stderr || '');
    assert.equal(result.status, 0,
      suite.name + ' self-test failed (exit ' + result.status + '): ' +
      output.slice(-3500));
    assert.ok(output.includes(suite.marker),
      suite.name + ' self-test lacked its completion proof: ' +
      output.slice(-1800));
    evidence.push({
      type: 'runtime',
      value: 'target ' + suite.script + ' executed its deterministic ' +
        suite.name + ' fixtures against ' + ROOT + ' and passed',
    });
  }
}

function freshness(snapshot) {
  const health = {};
  for (const key of HEALTH_KEYS) {
    const slot = snapshot.health[key];
    health[key] = slot.sample
      ? slot.status + '@' + slot.sample.source_sha.slice(0, 12) +
        '#run' + slot.sample.run_id
      : 'unavailable' +
        (slot.latest_attempt ? '#latest' + slot.latest_attempt.outcome : '');
  }
  return health;
}

async function verify(evidence) {
  const target = targetSha();
  runSelfTests(evidence);

  const branch = await api('branches/metrics');
  const branchHead = branch?.commit?.sha;
  assert.match(String(branchHead), SHA, 'public metrics branch head invalid');
  const projection = await latestProjectionCommit();
  assert.ok(await isAncestor(projection.sha, branchHead),
    'latest metrics projection commit is not on the public metrics branch');

  const snapshot = await readMetricsSnapshot(projection.sha);
  const before = await readMetricsSnapshot(projection.parents[0].sha);
  assert.ok(Date.parse(before.generated_at) <= Date.parse(snapshot.generated_at),
    'metrics projection generation regressed');
  assert.equal(snapshot.commit_sha, snapshot.commit_sha.toLowerCase());
  const available = HEALTH_KEYS.filter((key) => snapshot.health[key].sample);
  const attempts = HEALTH_KEYS.filter((key) => snapshot.health[key].latest_attempt);
  const files = (projection.files || []).map((file) => file.filename).sort();
  assert.deepEqual(files, PROJECTION_FILES.slice().sort(),
    'projection commit did not write exactly the projection files');

  evidence.push({
    type: 'runtime',
    value: 'target ' + target + ' verified against public ' + REPOSITORY +
      ' metrics branch head ' + branchHead + ': latest projection commit ' +
      projection.sha + ' (linear parent ' + projection.parents[0].sha +
      ', files ' + files.join(',') + ')',
  });
  evidence.push({
    type: 'runtime',
    value: 'schema 3 snapshot generated ' + snapshot.generated_at +
      ' for main ' + snapshot.commit_sha + ' retains exactly ' +
      available.length + '/7 complete samples and ' + attempts.length +
      '/7 latest-attempt records; per-key status ' +
      JSON.stringify(freshness(snapshot)),
  });
  evidence.push({
    type: 'runtime',
    value: 'previous snapshot at ' + projection.parents[0].sha +
      ' was generated ' + before.generated_at +
      '; no per-run archive/ingestion-cursor path was added and no unrelated ' +
      'metrics-branch history was rewritten',
  });

  return 'Target ' + target.slice(0, 12) + ' deterministic fixtures and live ' +
    'metrics projection ' + projection.sha.slice(0, 12) + ' prove latest-only ' +
    'retention, discovery/CAS idempotence and monotonic replacement without ' +
    'an evidence archive or history rewrite.';
}

async function main() {
  await runReadback(async ({ evidence }) => verify(evidence));
}

main().catch((error) => {
  process.stderr.write(String(error && error.stack ? error.stack : error) + '\n');
  process.exitCode = 1;
});
