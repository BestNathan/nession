'use strict';
// #5169 SC-02 deployed Case (preparation).
//
// Canonical proof shape: a role-selective Server update on the isolated
// staging-01 lane. The authenticated binding must show Server updated to the
// target source/artifact, Agent retained on its prior source/artifact, the
// Server pod replaced and the Agent pod/digest unchanged between the previous
// and current Issue deployment records.
//
// The live half of SC-02 (continuous HTTP/WS/MCP probes and Agent session
// read/write evidence) is not yet part of the authenticated deployment
// observation, so a complete identity/continuity proof still reports Pending
// with concrete evidence instead of claiming the whole criterion.
const assert = require('node:assert/strict');
const {
  CORE_ROLES, componentMap, deploymentSnapshot, identityEvidence, issueDeployment, pending, run,
} = require('../../../shared/deployment-selectivity-cases.cjs');

const SHA = /^[a-f0-9]{40}$/;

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
  assert.match(String(snapshot.deployed_source_sha ?? ''), SHA,
    'deployed source SHA is invalid');
  assert.equal(server.source_sha, snapshot.deployed_source_sha,
    'Server component is not the deployed source');
  assert.equal(snapshot.source_sha, server.source_sha,
    'binding primary source is not the Server component');
  assert.equal(snapshot.producer?.artifact_id, server.artifact_id,
    'binding producer is not the Server component artifact');
  assert.notEqual(agent.source_sha, server.source_sha,
    'Agent did not retain a distinct source identity');
  assert.notEqual(agent.artifact_id, server.artifact_id,
    'Agent did not retain a distinct artifact identity');
  if (!snapshot.issue_deployment || !snapshot.previous_issue_deployment) {
    return pending('Authenticated Server/Agent component identity is present; the current '
      + 'and previous Issue deployment records are required for pod continuity',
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
  const currentAgent = current.get('agent');
  const previousAgent = previous.get('agent');
  assert.equal(currentAgent.uid, previousAgent.uid,
    'Agent pod was replaced instead of retained');
  assert.equal(currentAgent.digest, previousAgent.digest,
    'Agent runtime digest changed instead of being retained');
  const currentServer = current.get('server');
  const previousServer = previous.get('server');
  assert.notEqual(currentServer.uid, previousServer.uid,
    'Server pod was not replaced');
  assert.notEqual(currentServer.digest, previousServer.digest,
    'Server runtime digest did not change');
  assert.ok(Number(snapshot.remote_samples) >= 2,
    'fewer than two authenticated remote observation samples');
  assert.deepEqual([...current.keys()].sort(), [...CORE_ROLES].sort(),
    'current deployment does not cover the registered workloads');
  const evidence = [
    ...identityEvidence(components),
    { type: 'runtime', value: 'Server pod ' + currentServer.uid + ' digest ' + currentServer.digest
      + ' replaced pod ' + previousServer.uid + ' digest ' + previousServer.digest },
    { type: 'runtime', value: 'Agent pod ' + currentAgent.uid + ' digest ' + currentAgent.digest
      + ' remained across primary sources ' + previousRecord.source_sha + ' -> ' + currentRecord.source_sha },
  ];
  return pending('Authenticated role-selective identity, Server pod replacement and retained-Agent '
    + 'continuity are proven; continuous HTTP/WS/MCP probes and Agent session read/write evidence '
    + 'are not yet part of the authenticated deployment observation', evidence);
});
