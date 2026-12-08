'use strict';
const assert = require('node:assert/strict');
const { run, targetSha } = require('../../../shared/mcp-cases.cjs');

const SHA = /^[a-f0-9]{40}$/;
const EXECUTION = /^[a-f0-9]{64}$/;
const DIGEST = /^sha256:[a-f0-9]{64}$/;
const ALLOCATION = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;
const COMMENT = /^github:comment:([1-9][0-9]{0,15})$/;
const ROLES = ['agent', 'server', 'ui'];
const ISSUE = 5028;
const ENVIRONMENT = 'staging-01';
const REPOSITORY = 'BestNathan/nession';
const ISSUE_URL = 'https://github.com/' + REPOSITORY + '/issues/' + ISSUE;

const raw = process.env.NESSION_DEPLOYMENT_SNAPSHOT;
const identity = raw ? JSON.parse(raw) : null;
if (!identity?.issue_deployment || !identity.previous_issue_deployment || !identity.issue_feedback) {
  process.stdout.write(JSON.stringify({
    status: 'pending',
    summary: 'Awaiting trusted staging-01 Issue deployment history and authenticated completion feedback',
    evidence: [],
  }) + '\n');
} else {
  run(({ evidence }) => verify(targetSha(), identity, evidence));
}

function verifyProbe(receipt) {
  assert.equal(receipt.kind, 'nession_issue_deployment_evidence');
  assert.equal(receipt.repository, REPOSITORY);
  assert.equal(receipt.environment_id, ENVIRONMENT);
  assert.equal(receipt.issue_number, ISSUE);
  assert.match(receipt.allocation_id, ALLOCATION);
  assert.match(receipt.source_sha, SHA);
  assert.match(receipt.gitops_revision, SHA);
  assert.match(receipt.execution_id, EXECUTION);
  assert.ok(Number.isSafeInteger(receipt.run_id) && receipt.run_id > 0);
  assert.ok(Number.isSafeInteger(receipt.run_attempt) && receipt.run_attempt > 0);
  assert.match(receipt.request_id, COMMENT);
  assert.ok(Number.isFinite(Date.parse(receipt.observed_at)));
  assert.equal(receipt.result, 'success');
  assert.equal(receipt.startup, 'success');
  assert.equal(receipt.health, 'success');
  assert.deepEqual(receipt.workloads.map(probe => probe.role).sort(), ROLES);
  for (const probe of receipt.workloads) {
    assert.equal(probe.started, true);
    assert.equal(probe.ready, true);
    assert.equal(probe.available, true);
    assert.match(probe.digest, DIGEST);
  }
}

function identityLink(receipt) {
  return 'https://github.com/' + REPOSITORY + '/actions/runs/' + receipt.run_id + '/attempts/' + receipt.run_attempt;
}

function verify(sha, snapshot, evidence) {
  const { issue_deployment: current, previous_issue_deployment: previous, issue_feedback: feedback } = snapshot;
  verifyProbe(current);
  verifyProbe(previous);
  assert.equal(snapshot.environment_id, ENVIRONMENT);
  assert.equal(snapshot.deployed_source_sha, sha);
  assert.equal(current.source_sha, sha);
  assert.equal(current.execution_id, snapshot.attestation_execution_id);
  assert.equal(current.gitops_revision, snapshot.gitops_revision);
  assert.equal(snapshot.issue_source_outside_build_main, true);
  assert.ok(snapshot.remote_samples >= 2);
  assert.equal(snapshot.producer.source_sha, sha);
  assert.match(snapshot.producer.artifact_digest, DIGEST);
  assert.deepEqual(Object.keys(snapshot.image_digests).sort(), ROLES);

  assert.equal(previous.allocation_id, current.allocation_id);
  assert.notEqual(previous.request_id, current.request_id);
  assert.notEqual(previous.source_sha, current.source_sha);
  assert.notEqual(previous.execution_id, current.execution_id);
  assert.ok(Date.parse(previous.observed_at) < Date.parse(current.observed_at));

  assert.deepEqual(snapshot.observed_workloads.map(workload => workload.role).sort(), ROLES);
  for (const probe of current.workloads) {
    const workload = snapshot.observed_workloads.find(candidate => candidate.role === probe.role);
    const pinnedDigest = snapshot.image_digests[probe.role];
    assert.match(pinnedDigest, DIGEST);
    assert.equal(workload.uid, probe.uid);
    assert.equal(workload.generation, probe.generation);
    assert.equal(workload.observed_generation, probe.generation);
    assert.equal(workload.digest, probe.digest);
    assert.equal(workload.ready, true);
    evidence.push({ type: 'runtime',
      value: probe.role + ' passed startup and readiness with registry index ' + pinnedDigest +
        ' and runtime digest ' + probe.digest });
  }

  assert.equal(feedback.issue_number, ISSUE);
  assert.equal(feedback.execution_id, current.execution_id);
  assert.equal(feedback.gitops_revision, current.gitops_revision);
  assert.match(feedback.store_revision, SHA);
  assert.ok(Number.isSafeInteger(feedback.comment_id) && feedback.comment_id > 0);
  for (const receipt of [previous, current]) {
    const [, request] = COMMENT.exec(receipt.request_id);
    evidence.push({ type: 'runtime',
      value: ISSUE_URL + '#issuecomment-' + request + ' requested ' + receipt.source_sha +
        ' at GitOps ' + receipt.gitops_revision + ' / ' + identityLink(receipt) });
  }
  evidence.push({ type: 'runtime',
    value: ISSUE_URL + '#issuecomment-' + feedback.comment_id + ' reports attestation ' +
      current.execution_id + ' from Store ' + feedback.store_revision + ' for allocation ' + current.allocation_id });
  return 'Authenticated Issue snapshot redeployed a distinct source SHA in the same staging-01 allocation';
}
