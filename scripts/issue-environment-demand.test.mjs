import assert from 'node:assert/strict';
import test from 'node:test';
import { planIssueDeploymentDemand } from './issue-environment-demand.mjs';
import { enforceIssueDeploymentHold } from './issue-environment-source.mjs';
import { findActiveSnapshot } from './issue-environment-snapshot.mjs';

const implementingSha = 'a'.repeat(40);
const descendant = 'b'.repeat(40);
const revision = 'c'.repeat(40);
const digest = 'd'.repeat(64);
const body = [
  '## Success Criteria', '- [ ] SC-01 Observe real application output',
  '## Acceptance Plan', '```yaml', 'acceptance:', '  SC-01:', '    when: deployed',
  '    environment: staging', '    method: case', '```', '## Acceptance Report',
  '| Criterion | Result | Evidence |', '|---|---|---|', '| SC-01 | Pending | - |',
].join('\n');
const issue = {number: 4, labels: ['requirement'], state: 'open', body};
const snapshot = {source_sha: implementingSha, artifact_id: 5,
  artifact_digest: 'sha256:' + digest, build_config_digest: 'sha256:' + digest};
const currentDeployment = {environment_id: 'staging', source_sha: descendant, gitops_revision: revision,
  attested: true, attestation_execution_id: digest};
const base = {issue, environment: 'staging', implementingSha, hold: false,
  deployment: null, snapshot: null, currentGitopsRevision: revision, inFlight: [],
  buildIdentity: {source_sha: implementingSha, build_config_digest: 'sha256:' + digest}};
const auth = {
  authorizeTarget: async () => true, authorizeApplicationRoute: async () => true,
  verifyMainAncestry: async (ancestor, target) => ancestor === implementingSha && target === descendant,
  verifyCaseSource: async () => ({contract_sha256: digest, case_trees: {'SC-01': 'e'.repeat(40)}}),
};
const plan = (input = {}, adapters = {}) => planIssueDeploymentDemand({...base, ...input}, {...auth, ...adapters});

test('non-deployed Issues never request work unless independently authorized', async () => {
  const sourceOnly = {...issue, body: body.replace('when: deployed\n    environment: staging', 'when: pr')};
  const independent = {issue: sourceOnly, explicitRequest: {kind: 'authorized-preview'}};
  assert.equal((await plan({issue: sourceOnly})).kind, 'none');
  assert.equal((await plan(independent)).kind, 'snapshot');
  assert.equal((await plan(independent, {authorizeTarget: async () => false})).kind, 'pending');
  assert.equal((await plan({environment: 'production'})).kind, 'pending');
  assert.equal((await plan({hold: true})).kind, 'pending');
  assert.equal((await plan({}, {authorizeApplicationRoute: async () => false})).kind, 'pending');
  assert.equal((await plan({issue: {...issue, labels: ['requirement', 'status:on-hold']}})).kind, 'pending');
});

test('shared snapshot, environment deployment and Case each use their own in-flight key', async () => {
  for (const [input, kind] of [[{}, 'snapshot'], [{snapshot}, 'deploy'],
    [{deployment: currentDeployment}, 'case']]) {
    const first = await plan(input);
    assert.equal(first.kind, kind);
    assert.equal((await plan({...input, inFlight: [{status: 'in_progress', key: first.key}]})).kind, 'wait');
    assert.equal((await plan({...input, inFlight: [{status: 'awaiting_projection', key: first.key}]})).kind, 'wait');
    assert.equal((await plan({...input, inFlight: [{status: 'completed', key: first.key}]})).kind, kind);
  }
});

test('old, foreign, unauthorized or tree-mismatched deployments cannot trigger Case reuse', async () => {
  const observed = {deployment: currentDeployment};
  assert.equal((await plan({snapshot: {...snapshot, build_config_digest: 'sha256:' + 'f'.repeat(64)}})).kind, 'pending');
  assert.equal((await plan(observed)).inputs.target_sha, descendant);
  assert.equal((await plan(observed, {verifyMainAncestry: async () => false})).kind, 'pending');
  assert.equal((await plan(observed, {verifyCaseSource: async () => null})).kind, 'pending');
  for (const change of [{attested: false}, {environment_id: 'staging-01'}, {gitops_revision: implementingSha},
    {attestation_execution_id: null}]) {
    assert.equal((await plan({deployment: {...currentDeployment, ...change}})).kind, 'pending');
  }
  const slotIssue = {...issue, body: body.replace('environment: staging', 'environment: staging-01')};
  const allocation = {environment_id: 'staging-01', owner_issue: issue.number, state: 'allocated',
    allocation_id: '11111111-1111-4111-8111-111111111111'};
  const slot = {environment: 'staging-01', issue: slotIssue, allocation};
  assert.equal((await plan(slot)).kind, 'snapshot');
  assert.equal((await plan({...slot, allocation: {...allocation, owner_issue: 5}})).kind, 'pending');
  assert.equal((await plan({...slot, deployment: {...currentDeployment, environment_id: 'staging-01',
    owner_issue: 4, allocation_id: '11111111-1111-4111-8111-111111111112'}})).kind, 'pending');
});

test('existing authenticated snapshot requests share active same-source Runs', async () => {
  const verified = {id: 4, status: 'in_progress', event: 'workflow_dispatch', run_attempt: 1,
    actor: {id: 41898282}, triggering_actor: {id: 41898282},
    head_branch: 'main', path: '.github/workflows/release-snapshot.yml',
    repository: {full_name: 'BestNathan/nession'}, head_repository: {full_name: 'BestNathan/nession'},
    display_title: 'Snapshot ' + implementingSha + ' issue-comment:522'};
  const read = async path => {
    assert.match(path, /^\/repos\/BestNathan\/nession\/actions\/workflows\/release-snapshot.yml\/runs\?/);
    const runs = path.endsWith('status=in_progress') ? [
      {...verified, id: 1, display_title: 'Snapshot ' + descendant},
      {...verified, id: 2, head_repository: {full_name: 'foreign/repo'}},
      {...verified, id: 3, run_attempt: 2},
      verified,
    ] : [];
    return {total_count: runs.length, workflow_runs: runs};
  };
  assert.deepEqual(await findActiveSnapshot(implementingSha, read), verified);
  assert.equal(await findActiveSnapshot('f'.repeat(40), read), null);
  await assert.rejects(() => findActiveSnapshot(implementingSha, async () =>
    ({total_count: 3, workflow_runs: []})), /incomplete in-flight snapshot inventory/);
});

test('existing authenticated deployment ingress enforces holds and preserves readback and cleanup', () => {
  const held = {issue: {...issue, labels: [{name: 'requirement'}, {name: 'status:on-hold'}]}};
  assert.throws(() => enforceIssueDeploymentHold(held, 'deploy'), /Issue deployment is held/);
  assert.equal(enforceIssueDeploymentHold(held, 'status'), held);
  assert.equal(enforceIssueDeploymentHold(held, 'release'), held);
});
