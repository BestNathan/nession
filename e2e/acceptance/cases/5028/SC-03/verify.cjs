'use strict';
const assert = require('node:assert/strict');
const { run, targetSha } = require('../../../shared/mcp-cases.cjs');

const base = 'https://github.com/BestNathan/nession';
const snapshot = JSON.parse(process.env.NESSION_DEPLOYMENT_SNAPSHOT ?? 'null');
const release = snapshot?.issue_reallocation;
const current = snapshot?.issue_deployment;

if (!release || !current) {
  process.stdout.write(JSON.stringify({
    status: 'pending',
    summary: 'Awaiting authenticated Issue close, cleanup, credential revocation, retained Store evidence and slot reuse',
    evidence: [],
  }) + '\n');
} else {
  run(({ evidence }) => {
    assert.equal(snapshot.environment_id, 'staging-01');
    assert.equal(snapshot.deployed_source_sha, targetSha());
    assert.equal(current.source_sha, targetSha());
    assert.equal(current.execution_id, snapshot.attestation_execution_id);
    assert.equal(current.result, 'success');
    assert.equal(current.startup, 'success');
    assert.equal(current.health, 'success');
    assert.equal(current.issue_number, release.reallocated_issue);
    assert.equal(current.allocation_id, release.replacement_allocation);
    assert.notEqual(release.closed_issue, current.issue_number);
    assert.notEqual(release.released_allocation, current.allocation_id);
    assert.notEqual(release.retained_execution_id, current.execution_id);
    assert.equal(current.gitops_revision, release.archive_revision);
    assert.equal(release.archive_path, 'environments/issue-environment-releases/' + release.released_allocation + '.json');
    for (const key of ['workloads_removed', 'data_reset', 'access_revoked', 'evidence_retained']) assert.equal(release[key], true);
    for (const value of [
      base + '/issues/' + release.closed_issue + ' closed at ' + release.closed_at,
      base + '/actions/runs/' + release.release_run_id + '/attempts/1 authenticated exact cleanup and credential Job/Pod readback',
      base + '/blob/' + release.archive_revision + '/' + release.archive_path +
        ' preserves execution ' + release.retained_execution_id,
      base + '/actions/runs/' + current.run_id + '/attempts/' + current.run_attempt +
        ' proves successful staging-01 reuse with allocation ' + current.allocation_id,
    ]) evidence.push({ type: 'runtime', value });
    return 'The closed Issue was released after verified cleanup, and a different Issue successfully reused staging-01';
  });
}
