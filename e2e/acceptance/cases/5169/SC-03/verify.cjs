'use strict';
// #5169 SC-03 deployed Case (preparation).
//
// Rollback proof shape: after a forward role-selective update, the current
// Server component returns to the source the retained Agent kept all along,
// with a distinct authenticated artifact, while the Agent pod/digest is
// unchanged across the previous and current Issue deployment records.
//
// SC-03 also requires failed-readiness retraction, builder ownership and
// reconnection evidence. Those facts are not part of the authenticated
// deployment observation yet, so even a complete rollback identity reports
// Pending with concrete evidence instead of claiming the whole criterion.
const assert = require('node:assert/strict');
const {
  componentMap, deploymentSnapshot, identityEvidence, issueDeployment, pending, run,
} = require('../../../shared/deployment-selectivity-cases.cjs');

run(() => {
  const snapshot = deploymentSnapshot();
  if (!snapshot) return pending('No authenticated deployment binding was supplied');
  if (!Array.isArray(snapshot.components)) {
    return pending('The current deployment binding is a uniform build; '
      + 'a role-selective Server component binding is required');
  }
  const components = componentMap(snapshot);
  const server = components.get('server');
  const agent = components.get('agent');
  if (server.retained !== false || agent.retained !== true) {
    return pending('The binding is role-selective but not a Server update with a retained Agent',
      identityEvidence(components));
  }
  if (!snapshot.issue_deployment || !snapshot.previous_issue_deployment) {
    return pending('Authenticated Server/Agent component identity is present; the current '
      + 'and previous Issue deployment records are required for rollback continuity',
    identityEvidence(components));
  }
  const currentRecord = snapshot.issue_deployment;
  const previousRecord = snapshot.previous_issue_deployment;
  const current = issueDeployment(currentRecord, 'current');
  const previous = issueDeployment(previousRecord, 'previous');
  assert.notEqual(previousRecord.request_id, currentRecord.request_id,
    'previous deployment is not a distinct request');
  assert.notEqual(previousRecord.source_sha, currentRecord.source_sha,
    'previous deployment did not run a different primary source');
  if (server.source_sha !== agent.source_sha) {
    return pending('The authenticated pair is a forward upgrade, not a rollback to the '
      + 'retained Agent release', identityEvidence(components));
  }
  assert.notEqual(previous.source_sha, agent.source_sha,
    'previous deployment already ran the retained release');
  const currentAgent = current.get('agent');
  const previousAgent = previous.get('agent');
  assert.equal(currentAgent.uid, previousAgent.uid,
    'Agent pod was replaced during rollback instead of retained');
  assert.equal(currentAgent.digest, previousAgent.digest,
    'Agent runtime digest changed during rollback instead of being retained');
  const currentServer = current.get('server');
  const previousServer = previous.get('server');
  assert.notEqual(currentServer.uid, previousServer.uid,
    'Server pod was not replaced by the rollback');
  assert.notEqual(currentServer.digest, previousServer.digest,
    'Server runtime digest did not change on rollback');
  assert.ok(Number(snapshot.remote_samples) >= 2,
    'fewer than two authenticated remote observation samples');
  const evidence = [
    ...identityEvidence(components),
    { type: 'runtime', value: 'Server pod ' + currentServer.uid + ' digest ' + currentServer.digest
      + ' rolled back from pod ' + previousServer.uid + ' digest ' + previousServer.digest
      + ' to retained release ' + agent.source_sha },
    { type: 'runtime', value: 'Agent pod ' + currentAgent.uid + ' digest ' + currentAgent.digest
      + ' remained through the rollback' },
  ];
  return pending('Authenticated rollback identity and retained-Agent continuity are proven; '
    + 'failed-readiness retraction, builder ownership and reconnection evidence are not yet '
    + 'part of the authenticated deployment observation', evidence);
});
