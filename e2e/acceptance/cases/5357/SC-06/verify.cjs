'use strict';
// #5357 SC-06 post-merge Case: verify real trusted main publication + readback
// of schema-4 metrics.json, light/dark SVGs, and anonymous public Pages
// data/site.json with valid rust-test-integration, labeled observed aggregates,
// applicability/age/availability, and source provenance.
const assert = require('node:assert/strict');
const { targetSha } = require('../../../shared/mcp-cases.cjs');
const {
  METRICS_WORKFLOW,
  assertPublicSvg,
  inspectMetricsRun,
  isAncestor,
  listWorkflowRuns,
  pagesText,
  projectionForRun,
} = require('../../../shared/repository-metrics-readback.cjs');
const { TransientReadbackError } = require('../../../shared/single-trunk-readback.cjs');

function emit(status, summary, evidence) {
  process.stdout.write(JSON.stringify({ status, summary, evidence }) + '\n');
}

async function main() {
  const target = targetSha();
  const evidence = [];

  const runs = await listWorkflowRuns(METRICS_WORKFLOW, 'branch=main&status=completed');
  let published = null;
  for (const run of runs) {
    if (run.conclusion !== 'success' || !['schedule', 'workflow_run'].includes(run.event)) continue;
    if (!(await isAncestor(target, run.head_sha))) continue;
    const inspected = await inspectMetricsRun(run, run.event);
    const proj = await projectionForRun(inspected.run);
    if (!proj) continue;
    if (proj.snapshot.schema_version !== 4) continue;
    published = { inspected, proj };
    break;
  }

  if (!published) {
    emit('pending', `no trusted schema-4 Metrics / Repository Health publication at or after ${target.slice(0, 12)} yet`, evidence);
    return;
  }

  const { inspected, proj } = published;
  const { snapshot } = proj;
  assert.equal(snapshot.schema_version, 4);
  assert.ok(snapshot.repository?.tests?.observed?.all, 'schema-4 observed.all missing');
  assert.ok(snapshot.repository?.tests?.observed?.unit, 'schema-4 observed.unit missing');
  assert.equal(snapshot.repository?.tests?.inventory?.status, 'unavailable');

  evidence.push({
    type: 'runtime',
    value: `trusted main Metrics run ${inspected.run.id}/${inspected.run.run_attempt} (${inspected.run.event}, head ${inspected.run.head_sha}) published schema-4 projection ${proj.commit_sha} with receipt artifact ${inspected.receipt.id} (${inspected.receipt.digest})`,
  });

  const ri = snapshot.health['rust-test-integration'];
  if (!ri?.sample || ri.sample.completeness !== 'complete') {
    emit('pending', `published schema-4 snapshot ${proj.commit_sha.slice(0, 12)} does not yet contain a complete rust-test-integration sample`, evidence);
    return;
  }

  const svgResult = await assertPublicSvg(proj.commit_sha, snapshot, 'SC-06');
  evidence.push({
    type: 'runtime',
    value: `public schema-4 SVGs at ${proj.commit_sha} verified (${JSON.stringify(svgResult.themes)}); observed unit=${snapshot.repository.tests.observed.unit.total} (mixed=${snapshot.repository.tests.observed.unit.mixed_revision}), all=${snapshot.repository.tests.observed.all.status}, rust-test-integration=${ri.sample.value.total} (run ${ri.sample.run_id})`,
  });

  const siteRaw = await pagesText('data/site.json');
  const site = JSON.parse(siteRaw);
  if (site?.source?.metrics_sha !== proj.commit_sha && !(await isAncestor(proj.commit_sha, site?.source?.metrics_sha || ''))) {
    emit('pending', `public Pages data/site.json (${String(site?.source?.metrics_sha || 'none').slice(0, 12)}) has not yet deployed metrics commit ${proj.commit_sha.slice(0, 12)}`, evidence);
    return;
  }
  assert.ok(site.repository?.observed?.unit, 'public Pages site.json missing repository.observed.unit');
  assert.equal(site.repository?.health?.['rust-test-integration']?.run_id, ri.sample.run_id,
    'public Pages rust-test-integration run_id disagrees with published metrics.json');

  evidence.push({
    type: 'runtime',
    value: `public Pages data/site.json (metrics_sha ${site.source.metrics_sha}, main_sha ${site.source.main_sha}) matches schema-4 observed aggregates and rust-test-integration run ${ri.sample.run_id}`,
  });

  emit('pass', `verified trusted main schema-4 publication (${proj.commit_sha.slice(0, 12)}), SVGs, and public Pages readback`, evidence);
}

main().catch((error) => {
  const message = String(error && error.message ? error.message : error);
  if (error instanceof TransientReadbackError || error?.transient) {
    emit('pending', `Public readback temporarily unavailable: ${message.slice(-4000)}`, []);
    return;
  }
  emit('fail', message.slice(-4400), [{ type: 'runtime', value: message.slice(-1000) }]);
  process.exitCode = 1;
});
