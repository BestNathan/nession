'use strict';
// #5357 SC-06 post-merge Case: verify real trusted main publication + readback
// of schema-4 metrics.json, light/dark SVGs, and anonymous public Pages
// data/site.json with valid rust-test-integration, labeled observed aggregates,
// applicability/age/availability, and source provenance.
const assert = require('node:assert/strict');
const {
  METRICS_WORKFLOW,
  SHA,
  assertPublicSvg,
  inspectMetricsRun,
  isAncestor,
  listWorkflowRuns,
  pagesText,
  projectionForRun,
} = require('../../../shared/repository-metrics-readback.cjs');
const { TransientReadbackError } = require('../../../shared/single-trunk-readback.cjs');

function pending(summary, evidence = {}) {
  console.log(JSON.stringify({ status: 'Pending', summary, evidence }));
}

async function main() {
  const targetSha = process.env.ACCEPTANCE_TARGET_SHA || '';
  assert.match(targetSha, SHA, 'ACCEPTANCE_TARGET_SHA must be a 40-char commit SHA');

  const runs = await listWorkflowRuns(METRICS_WORKFLOW, 'branch=main&status=completed');
  let published = null;
  for (const run of runs) {
    if (run.conclusion !== 'success' || !['schedule', 'workflow_run'].includes(run.event)) continue;
    if (!(await isAncestor(targetSha, run.head_sha))) continue;
    const inspected = await inspectMetricsRun(run, run.event);
    const proj = await projectionForRun(inspected.run);
    if (!proj) continue;
    if (proj.snapshot.schema_version !== 4) continue;
    published = { inspected, proj };
    break;
  }

  if (!published) {
    pending(`no trusted schema-4 Metrics / Repository Health publication at or after ${targetSha.slice(0, 12)} yet`, {
      target_sha: targetSha,
    });
    return;
  }

  const { inspected, proj } = published;
  const { snapshot } = proj;
  assert.equal(snapshot.schema_version, 4);
  assert.ok(snapshot.repository?.tests?.observed?.all, 'schema-4 observed.all missing');
  assert.ok(snapshot.repository?.tests?.observed?.unit, 'schema-4 observed.unit missing');
  assert.equal(snapshot.repository?.tests?.inventory?.status, 'unavailable');

  const ri = snapshot.health['rust-test-integration'];
  if (!ri?.sample || ri.sample.completeness !== 'complete') {
    pending(`published schema-4 snapshot ${proj.commit_sha.slice(0, 12)} does not yet contain a complete rust-test-integration sample`, {
      metrics_commit: proj.commit_sha,
      metrics_run_id: inspected.run.id,
    });
    return;
  }

  const svgResult = await assertPublicSvg(proj.commit_sha, snapshot, 'SC-06');

  const siteRaw = await pagesText('data/site.json');
  const site = JSON.parse(siteRaw);
  if (site?.source?.metrics_sha !== proj.commit_sha && !(await isAncestor(proj.commit_sha, site?.source?.metrics_sha || ''))) {
    pending(`public Pages data/site.json (${String(site?.source?.metrics_sha || 'none').slice(0, 12)}) has not yet deployed metrics commit ${proj.commit_sha.slice(0, 12)}`, {
      metrics_commit: proj.commit_sha,
      pages_metrics_sha: site?.source?.metrics_sha || null,
    });
    return;
  }
  assert.ok(site.repository?.observed?.unit, 'public Pages site.json missing repository.observed.unit');
  assert.ok(site.repository?.health?.['rust-test-integration']?.run_id === ri.sample.run_id,
    'public Pages rust-test-integration run_id disagrees with published metrics.json');

  console.log(JSON.stringify({
    status: 'Pass',
    summary: `verified trusted main schema-4 publication (${proj.commit_sha.slice(0, 12)}), SVGs, and public Pages readback`,
    evidence: {
      target_sha: targetSha,
      metrics_run_id: inspected.run.id,
      metrics_commit: proj.commit_sha,
      receipt_artifact_id: inspected.receipt.id,
      rust_integration_run_id: ri.sample.run_id,
      rust_integration_total: ri.sample.value.total,
      observed_unit_total: snapshot.repository.tests.observed.unit.total,
      observed_all_status: snapshot.repository.tests.observed.all.status,
      pages_metrics_sha: site.source.metrics_sha,
      svg: svgResult,
    },
  }));
}

main().catch((error) => {
  if (error instanceof TransientReadbackError) {
    pending(error.message);
    return;
  }
  console.error(error?.stack || String(error));
  process.exit(1);
});
