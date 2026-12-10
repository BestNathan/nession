'use strict';
// #5169 SC-03 deployed Case.
//
// Rollback proof shape: after a forward role-selective update, the current
// Server component returns to one of the Server's own previously verified
// deployment identities (source, config, artifact and image digest) for the
// same fenced Issue allocation. The target identity is read from authenticated
// history; it is never inferred from the retained Agent's source SHA, which
// only happens to match in some rollback sequences. The Agent pod and component
// identity stay unchanged across the previous and current Issue deployment
// records while the Server pod is replaced.
//
// The read-only observer cannot authenticate a failed candidate's retraction,
// live Session reconnection or request-level traffic. Those facts are proven
// here with the real product binaries built from the exact target SHA: a
// candidate whose front door never answers must abort with
// `aborted_writer_active` while the active writer keeps serving, and a later
// revision must claim the writer and keep the same durable Session usable.
const assert = require('node:assert/strict');
const {
  componentHistory, componentMap, deploymentSnapshot, deploymentStorage, identityEvidence,
  issueDeployment, pending, recordComponents, rolloutSamples, rolloutWorkload, runAsync,
} = require('../../../shared/deployment-selectivity-cases.cjs');
const {
  assertRollbackFacts, runRollbackRehearsal,
} = require('../../../shared/server-handoff-rehearsal.cjs');

function sameIdentity(entry, identity) {
  return entry.source_sha === identity.source_sha &&
    entry.build_config_digest === identity.build_config_digest &&
    entry.artifact_id === identity.artifact_id &&
    entry.artifact_digest === identity.artifact_digest &&
    entry.image_digest === identity.image_digest;
}

function verifyBinding(snapshot) {
  const components = componentMap(snapshot);
  const server = components.get('server');
  const agent = components.get('agent');
  if (server.retained !== false || agent.retained !== true) {
    return { gated: 'The binding is role-selective but not a Server update with a retained Agent',
      evidence: identityEvidence(components) };
  }
  if (!snapshot.issue_deployment) {
    return { gated: 'Authenticated Server/Agent component identity is present; the current '
      + 'Issue deployment record is required for rollback continuity',
    evidence: identityEvidence(components) };
  }
  const currentRecord = snapshot.issue_deployment;
  const current = issueDeployment(currentRecord, 'current');

  // A rollback returns the Server to an identity it already authenticated
  // before, for this same fenced allocation. The target comes from the
  // Server's own history, never from the retained Agent's source SHA.
  const history = componentHistory(snapshot, 'server');
  const identity = {
    source_sha: server.source_sha,
    build_config_digest: server.build_config_digest,
    artifact_id: server.artifact_id,
    artifact_digest: server.build.artifact_digest,
    image_digest: snapshot.image_digests.server,
  };
  const rolledBackTo = history.find((entry) => sameIdentity(entry, identity));
  if (!rolledBackTo) {
    return { gated: 'The current Server identity is not a previously authenticated identity of '
      + 'this Issue allocation; the binding is a forward update, not a rollback',
    evidence: identityEvidence(components) };
  }
  assert.notEqual(rolledBackTo.request_id, currentRecord.request_id,
    'the matching Server identity was not recorded by an earlier request');
  assert.ok(Date.parse(rolledBackTo.observed_at) < Date.parse(currentRecord.observed_at),
    'the matching Server identity was not observed before the rollback');
  assert.notEqual(rolledBackTo.execution_id, currentRecord.execution_id,
    'the matching Server identity is not a distinct authenticated execution');

  const currentServer = current.get('server');
  const previousRecord = snapshot.previous_issue_deployment;
  if (previousRecord) {
    // When an earlier distinct deployment record exists, the retained Agent
    // must keep the identity it authenticated there.
    const previous = issueDeployment(previousRecord, 'previous');
    const previousComponents = recordComponents(previousRecord, 'previous');
    if (previousComponents) {
      const previousAgent = previousComponents.get('agent');
      assert.ok(previousAgent, 'previous deployment does not record the retained Agent component');
      assert.equal(previousAgent.retained, true, 'previous deployment did not retain the Agent');
      assert.equal(agent.source_sha, previousAgent.source_sha,
        'retained Agent source changed from the previous deployment');
      assert.equal(agent.build_config_digest, previousAgent.build_config_digest,
        'retained Agent config changed from the previous deployment');
      assert.equal(agent.artifact_id, previousAgent.artifact_id,
        'retained Agent artifact changed from the previous deployment');
    }
    assert.equal(current.get('agent').digest, previous.get('agent').digest,
      'Agent runtime digest changed during rollback instead of being retained');
  }

  // Measured rollback evidence: the shared claim and the sampled Deployment
  // and pod series. Failed readiness and reconnection are only meaningful if
  // they are actually observed.
  const storage = deploymentStorage(snapshot);
  const samples = rolloutSamples(snapshot);
  const missing = [];
  if (samples.length < 2) missing.push('fewer than two measured rollback samples');
  const targetDigest = currentServer.digest;
  const observedServer = (snapshot.observed_workloads ?? []).find((entry) => entry.role === 'server');
  assert.ok(observedServer, 'the binding does not observe the Server workload');
  assert.equal(observedServer.digest, targetDigest,
    'attested Server workload digest disagrees with the rollback record');

  // Retained Agent/UI pods must stay the same Running/Ready instances with the
  // authenticated runtime digest for the whole rollback series.
  const retainedPods = {};
  for (const roleName of ['agent', 'ui']) {
    const expectedDigest = current.get(roleName).digest;
    let expectedUids = null;
    for (const sample of samples) {
      const workload = rolloutWorkload(sample, roleName);
      assert.ok(workload.pods.length > 0, roleName + ' rollback sample has no running pod');
      const uids = workload.pods.map((pod) => pod.uid).sort().join(',');
      if (expectedUids === null) expectedUids = uids;
      assert.equal(uids, expectedUids, roleName + ' pod identity changed during the rollback');
      for (const pod of workload.pods) {
        assert.equal(pod.ready, true, roleName + ' pod was not continuously ready during the rollback');
        assert.equal(pod.phase, 'Running', roleName + ' pod did not stay Running');
        assert.equal(pod.deleted_at, null, roleName + ' pod was terminated during the rollback');
        assert.equal(pod.digest, expectedDigest,
          roleName + ' runtime digest changed during the rollback');
      }
    }
    retainedPods[roleName] = expectedUids;
  }

  const serverSamples = samples.map((sample) => ({
    at: sample.at, workload: rolloutWorkload(sample, 'server'),
  }));
  // Samples taken before the rollback revision reconciles still describe the
  // forward Deployment; the RollingUpdate contract is asserted on the target
  // generation carried by the final sample.
  const finalServerGeneration = serverSamples.at(-1).workload.generation;
  for (const { workload } of serverSamples) {
    assert.ok(workload.pods.length <= 2, 'rollback Server surged beyond one replacement pod');
    if (workload.generation !== finalServerGeneration) continue;
    assert.equal(workload.strategy.type, 'RollingUpdate',
      'rollback Server Deployment strategy is not RollingUpdate');
    assert.equal(workload.strategy.max_surge, '1', 'rollback Server maxSurge is not 1');
    assert.equal(workload.strategy.max_unavailable, '0', 'rollback Server maxUnavailable is not 0');
  }
  // Failed readiness: when the failed candidate pod is still observable in the
  // rollback window it must be not Ready while the rollback target keeps
  // serving. If the candidate was already retracted before the first sample,
  // the observation is missing: report the prerequisite instead of inferring
  // the retraction or failing a rollback that preserved service.
  const failedReadiness = serverSamples.find(({ workload }) =>
    workload.pods.some((pod) => pod.digest !== null && pod.digest !== targetDigest &&
      pod.ready === false) &&
    workload.pods.some((pod) => pod.digest === targetDigest && pod.ready === true));
  const failedPod = failedReadiness?.workload.pods
    .find((pod) => pod.digest !== null && pod.digest !== targetDigest && pod.ready === false);
  // Usable service is preserved: a Ready Server pod serves in every sample.
  // Before the rollback target is ready the incumbent continues to serve; the
  // target itself must become Ready and converge (asserted below).
  for (const { workload } of serverSamples) {
    assert.ok(workload.pods.some((pod) => pod.ready === true),
      'no ready Server pod served during the rollback');
  }
  const lastServer = serverSamples.at(-1).workload;
  assert.equal(lastServer.pods.length, 1, 'rollback did not converge to a single Server pod');
  assert.equal(lastServer.pods[0].digest, targetDigest,
    'the converged rollback Server pod is not the target digest');
  assert.equal(lastServer.pods[0].ready, true, 'the converged rollback Server pod is not ready');

  const evidence = [
    ...identityEvidence(components),
    { type: 'provenance', value: 'Server rolled back to its own authenticated identity source='
      + rolledBackTo.source_sha + ' artifact=' + rolledBackTo.artifact_id
      + ' build=' + rolledBackTo.artifact_digest + ' image=' + rolledBackTo.image_digest
      + ' observed ' + rolledBackTo.observed_at + ' by request ' + rolledBackTo.request_id },
    { type: 'storage', value: 'shared claim ' + storage.claim + ' uid ' + storage.claim_uid
      + ' volume ' + storage.volume_name + ' uid ' + storage.volume_uid + ' Bound ReadWriteMany' },
    { type: 'runtime', value: 'rollback Server RollingUpdate maxSurge=1 maxUnavailable=0 across '
      + serverSamples.length + ' measured samples; converged to pod ' + lastServer.pods[0].uid },
    { type: 'runtime', value: 'retained Agent pods ' + retainedPods.agent + ' and UI pods '
      + retainedPods.ui + ' stayed Running/Ready with unchanged digests through rollback' },
  ];
  return { components, evidence, missing, failedReadiness, failedPod, targetDigest, rolledBackTo };
}

function rehearsalEvidence(facts) {
  const transitions = facts.journal.map((entry) => entry.state + ':' + entry.label).join(' -> ');
  return [
    { type: 'runtime', value: 'real-binary failed-readiness candidate at the exact target SHA: '
      + 'controller exit ' + facts.failed_readiness.controller_exit + ' outcome '
      + facts.failed_readiness.controller_outcome + '; the active writer stayed '
      + facts.failed_readiness.active_writer_after_failure + ' and published no request; the '
      + 'Session stayed readable' },
    { type: 'runtime', value: 'real-binary rollback handoff: controller exit '
      + facts.rollback.controller_exit + ' outcome '
      + (facts.rollback.controller_record?.outcome ?? 'unknown') + '; journal ' + transitions
      + ' ended active:' + facts.final_journal?.label },
    { type: 'runtime', value: 'measured interruption across the handoff: frontend HTTP '
      + facts.http.successes + '/' + facts.http.total + ' succeeded, MCP '
      + facts.mcp.successes + '/' + facts.mcp.total + ' succeeded, longest observed failure '
      + 'window ' + Math.max(facts.http.failure_window_ms, facts.mcp.failure_window_ms)
      + 'ms; successful samples resumed after recovery' },
    { type: 'session', value: 'the Agent reconnected and Session ' + facts.rollback.session_instance_id
      + ' kept its durable instance and round-tripped ' + facts.rollback.session_marker
      + ' through the rollback with exactly one listed Session' },
  ];
}

runAsync(async () => {
  const snapshot = deploymentSnapshot();
  if (!snapshot) return pending('No authenticated deployment binding was supplied');
  if (!Array.isArray(snapshot.components)) {
    return pending('The current deployment binding is a uniform build; '
      + 'a role-selective Server component binding is required');
  }
  const binding = verifyBinding(snapshot);
  if (binding.gated) return pending(binding.gated, binding.evidence);

  const facts = await runRollbackRehearsal();
  assertRollbackFacts(facts);
  const behavior = rehearsalEvidence(facts);
  const evidence = [...binding.evidence, ...behavior];
  if (binding.missing.length > 0) {
    evidence.push({ type: 'runtime', value: 'measurement prerequisite: ' + binding.missing.join('; ') });
    return pending('Authenticated rollback to the Server\'s own previous verified deployment '
      + 'identity, retained Agent/UI instance continuity, the shared claim and the real-binary '
      + 'failed-readiness/rollback rehearsal are proven, but the measured rollback series is '
      + 'incomplete: ' + binding.missing.join('; ') + '.', evidence);
  }
  if (!binding.failedReadiness) {
    evidence.push({ type: 'runtime', value: 'measurement prerequisite: the failed-readiness '
      + 'candidate pod was retracted before the rollback sample series began' });
    return pending('Authenticated rollback to the Server\'s own previous verified deployment identity, '
      + 'measured serving-target continuity, shared claim and retained Agent/UI instance continuity are '
      + 'proven; the failed-readiness candidate pod was already retracted before sampling, so the '
      + 'failed-readiness retraction itself is not proven on the lane (the real-binary rehearsal did '
      + 'prove it). Re-run the rehearsal so the rollback samples the failed candidate while the '
      + 'incumbent keeps serving.', evidence);
  }
  evidence.push({ type: 'runtime', value: 'failed-readiness pod ' + binding.failedPod.uid + ' digest '
    + binding.failedPod.digest + ' reason ' + (binding.failedPod.reason ?? 'none') + ' observed at '
    + binding.failedReadiness.at + ' while rollback target ' + binding.targetDigest + ' stayed Ready' });
  return {
    status: 'pass',
    summary: 'Server rolled back to its own previously authenticated deployment identity on '
      + 'staging-01 (source ' + binding.rolledBackTo.source_sha + ', artifact '
      + binding.rolledBackTo.artifact_id + '), with the shared Bound ReadWriteMany claim and the '
      + 'retained Agent/UI pods unchanged; the lane sampled the failed-readiness candidate while '
      + 'the target kept serving, and the exact target SHA rehearsal proved the controller '
      + 'retracts (aborted_writer_active), the later revision takes the writer, and the same '
      + 'durable Session reconnects and round-trips input with a measured interruption of '
      + Math.max(facts.http.failure_window_ms, facts.mcp.failure_window_ms) + 'ms',
    evidence,
  };
});
