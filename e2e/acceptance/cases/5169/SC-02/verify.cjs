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
  CORE_ROLES, componentMap, deploymentSnapshot, deploymentStorage, identityEvidence,
  issueDeployment, pending, rolloutSamples, rolloutWorkload, run,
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
  assert.equal(snapshot.producer?.source_sha, server.source_sha,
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
  // `uid` here is the Deployment object UID, which persists across pod
  // replacements; retained-pod continuity is proven from the sampled pod
  // series below. The authenticated retained component identity must not move.
  assert.equal(currentAgent.digest, previousAgent.digest,
    'Agent runtime digest changed instead of being retained');
  const currentServer = current.get('server');
  const previousServer = previous.get('server');
  assert.notEqual(currentServer.digest, previousServer.digest,
    'Server runtime digest did not change');
  assert.ok(Number(snapshot.remote_samples) >= 2,
    'fewer than two authenticated remote observation samples');
  assert.deepEqual([...current.keys()].sort(), [...CORE_ROLES].sort(),
    'current deployment does not cover the registered workloads');

  // Measured live evidence: the registered shared claim and the sampled
  // Deployment/pod series from the trusted read-only observer. Transient
  // states (old/new overlap, a cold-pull not-ready pod) are proof only when
  // actually sampled; a missing sample is a named Pending prerequisite, not a
  // Fail and never an assumed guarantee.
  const storage = deploymentStorage(snapshot);
  const samples = rolloutSamples(snapshot);
  const missing = [];
  if (samples.length < 2) missing.push('fewer than two measured rollout samples');
  const targetDigest = currentServer.digest;
  const previousDigest = previousServer.digest;
  assert.notEqual(targetDigest, previousDigest,
    'the Server runtime digest did not change from the previous deployment');
  const observedServer = (snapshot.observed_workloads ?? []).find((entry) => entry.role === 'server');
  assert.ok(observedServer, 'the binding does not observe the Server workload');
  assert.equal(observedServer.digest, targetDigest,
    'attested Server workload digest disagrees with the Issue deployment record');

  // Retained Agent/UI: the same pods must stay Running and Ready with the
  // attested runtime digest across the whole series.
  const retainedPods = {};
  for (const roleName of ['agent', 'ui']) {
    const expectedDigest = current.get(roleName).digest;
    let expectedUids = null;
    for (const sample of samples) {
      const workload = rolloutWorkload(sample, roleName);
      assert.ok(workload.pods.length > 0,
        roleName + ' rollout sample has no running pod');
      const uids = workload.pods.map((pod) => pod.uid).sort().join(',');
      if (expectedUids === null) expectedUids = uids;
      assert.equal(uids, expectedUids,
        roleName + ' pod identity changed during the rollout');
      for (const pod of workload.pods) {
        assert.equal(pod.ready, true, roleName + ' pod was not continuously ready');
        assert.equal(pod.phase, 'Running', roleName + ' pod did not stay Running');
        assert.equal(pod.deleted_at, null, roleName + ' pod was terminated');
        assert.equal(pod.digest, expectedDigest,
          roleName + ' runtime digest changed during the rollout');
      }
    }
    retainedPods[roleName] = expectedUids;
  }

  // The updated Server must carry the GitOps RollingUpdate contract in every
  // sample. A missing old/new or not-ready observation is a measurement gap.
  const serverSamples = samples.map((sample) => ({
    at: sample.at, workload: rolloutWorkload(sample, 'server'),
  }));
  // The trusted observer may sample once before ArgoCD reconciles the new
  // revision; that earlier Deployment generation is the state being replaced,
  // not the measured rollout. The GitOps RollingUpdate contract is asserted
  // on the target generation, which the final sample must carry.
  const finalServerGeneration = serverSamples.at(-1).workload.generation;
  for (const { workload } of serverSamples) {
    assert.ok(workload.pods.length <= 2, 'Server surged beyond one replacement pod');
    if (workload.generation !== finalServerGeneration) continue;
    assert.equal(workload.strategy.type, 'RollingUpdate',
      'Server Deployment strategy is not RollingUpdate');
    assert.equal(workload.strategy.max_surge, '1', 'Server maxSurge is not 1');
    assert.equal(workload.strategy.max_unavailable, '0', 'Server maxUnavailable is not 0');
  }
  if (!serverSamples.some(({ workload }) => workload.pods.length >= 2)) {
    missing.push('no sample observed the old and new Server pods together');
  }
  if (!serverSamples.some(({ workload }) =>
    workload.pods.some((pod) => pod.digest === previousDigest && pod.ready === true))) {
    missing.push('no sample observed the previous authenticated Server pod serving');
  }
  if (!serverSamples.some(({ workload }) =>
    workload.pods.some((pod) => pod.digest === previousDigest && pod.ready === true) &&
    workload.pods.some((pod) => (pod.digest === null || pod.digest === targetDigest) &&
      pod.ready === false))) {
    missing.push('no sample observed the previous Server serving while the target pod was not '
      + 'ready (warm image pull)');
  }
  if (!serverSamples.some(({ workload }) =>
    workload.pods.some((pod) => pod.digest === targetDigest && pod.ready === true))) {
    missing.push('no sample observed the target Server pod becoming ready');
  }
  const lastServer = serverSamples.at(-1).workload;
  assert.equal(lastServer.pods.length, 1, 'Server did not converge to a single pod');
  assert.equal(lastServer.pods[0].digest, targetDigest,
    'the converged Server pod is not the target digest');
  assert.equal(lastServer.pods[0].ready, true, 'the converged Server pod is not ready');
  // Measured availability is reported, never assumed to be zero downtime.
  const zeroReady = serverSamples.filter(({ workload }) =>
    workload.pods.length > 0 && !workload.pods.some((pod) => pod.ready === true));
  const measuredAvailability = zeroReady.length === 0
    ? 'no zero-ready Server sample'
    : zeroReady.length + ' zero-ready Server sample(s) at ' + zeroReady.map((entry) => entry.at).join(', ');

  const previousServingPod = samples.flatMap((sample) => rolloutWorkload(sample, 'server').pods)
    .find((pod) => pod.digest === previousDigest && pod.ready === true);
  const convergedPod = lastServer.pods[0];
  const evidence = [
    ...identityEvidence(components),
    { type: 'runtime', value: 'Server pod ' + (previousServingPod?.uid ?? 'unknown') + ' digest '
      + previousDigest + ' served in the measured series; converged to pod ' + convergedPod.uid
      + ' digest ' + targetDigest },
    { type: 'runtime', value: 'retained Agent pods ' + retainedPods.agent + ' digest '
      + currentAgent.digest + ' remained across primary sources ' + previousRecord.source_sha
      + ' -> ' + currentRecord.source_sha },
    { type: 'storage', value: 'shared claim ' + storage.claim + ' uid ' + storage.claim_uid
      + ' volume ' + storage.volume_name + ' uid ' + storage.volume_uid + ' Bound ReadWriteMany' },
    { type: 'runtime', value: 'Server Deployment RollingUpdate maxSurge=1 maxUnavailable=0 across '
      + serverSamples.length + ' measured samples; ' + measuredAvailability },
    { type: 'runtime', value: 'retained Agent pods ' + retainedPods.agent + ' and UI pods '
      + retainedPods.ui + ' stayed Running/Ready with unchanged digests' },
  ];
  if (missing.length > 0) {
    evidence.push({ type: 'runtime', value: 'measurement prerequisite: ' + missing.join('; ') });
    return pending('Exact role-selective identity, retained Agent/UI instance continuity, the '
      + 'registered shared claim and the RollingUpdate contract are proven, but the measured '
      + 'cold-pull evidence is incomplete: ' + missing.join('; ') + '. Re-run the real staging '
      + 'update on a cold node so the Deployment samples the cold-pull overlap.', evidence);
  }
  return pending('Exact role-selective identity, measured RollingUpdate overlap, cold-pull readiness, '
    + 'retained Agent/UI instance continuity and the registered shared claim are proven; request-level '
    + 'continuous HTTP/WS/MCP probes and Agent/Session read-write operations on the live lane are not '
    + 'authenticated by the read-only deployment observer', evidence);
});
