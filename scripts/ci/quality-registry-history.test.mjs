import assert from 'node:assert/strict';
import test from 'node:test';
import {digest} from '../../gates/lib/impact.mjs';
import {collectAutomaticRegistryHistory} from '../evidence/quality-registry-history.mjs';

const sha = text => text.repeat(40);
const repositoryName = 'BestNathan/nession';
const merge = sha('a'), control = sha('b'), policyRevision = sha('c'), stage = sha('d');
const enrollmentCommit = sha('e'), activationCommit = sha('f'), enrollmentPrevious = sha('1');
const healthSource = sha('2');
const manifest = digest({gate: 'fixture'});
const stagedPolicy = {revision: policyRevision, manifest};
const squashManifest = digest({gate: 'squash'});
const squashPolicy = {revision: merge, manifest: squashManifest};
const workflow = '.github/workflows/ci-quality-policy-registry.yml';
const steps = ['Authenticate exact enrollment or ordinary Main health',
  'Mint scoped Registry writer for the authenticated record',
  'Publish and read back the automatic Registry record', 'Preserve the automatic Registry receipt'];
const repositoryObject = {full_name: repositoryName, id: 9, owner: {id: 1}};
const jobTimes = {started_at: '2026-12-11T10:00:00Z', completed_at: '2026-12-11T10:10:00Z'};
const job = (id, runId, head) => ({id, name: 'automatic', run_id: runId, run_attempt: 1, head_sha: head,
  status: 'completed', conclusion: 'success', ...jobTimes,
  steps: steps.map((name, index) => ({name, number: index + 1, status: 'completed', conclusion: 'success'}))});
const artifact = (id, runId, head) => ({id, name: 'quality-registry-automatic-' + runId + '-1', expired: false,
  size_in_bytes: 128, workflow_run: {id: runId, head_sha: head}, created_at: '2026-12-11T10:02:00Z',
  digest: 'sha256:' + 'a'.repeat(64)});
const okRun = (id, head) => Object.assign({id, run_attempt: 1, repository: {id: 9}, head_repository: {id: 9},
  path: workflow, head_branch: 'main', head_sha: head, status: 'completed', conclusion: 'success'},
  id === 800 ? {event: 'workflow_dispatch', actor: {id: 1}, triggering_actor: {id: 1}} : {event: 'workflow_run'});
const file = record => ({type: 'file', encoding: 'base64', size: Buffer.byteLength(JSON.stringify(record)),
  content: Buffer.from(JSON.stringify(record)).toString('base64')});
const health = {run: 900, attempt: 1, job: 9001, artifact: 9002, artifactDigest: 'sha256:' + '9'.repeat(64),
  planDigest: '8'.repeat(64), selected: 7, executed: 7};

function world(mode = 'two-parent') {
  const squash = mode !== 'two-parent';
  const freshSource = mode === 'squash';
  const healthHead = freshSource ? healthSource : merge;
  const activationRecord = {schemaVersion: 1, operation: 'activate-automatic', previous: stage, pr: 5315, merge,
    policy: squash ? squashPolicy : stagedPolicy,
    ...(squash && {qualifiedPolicy: stagedPolicy, ...(freshSource && {healthSource})}),
    health: {...health, source: healthHead}};
  const stagedRecord = {schemaVersion: 1, operation: 'stage-automatic', classification: 'receipt-order', pr: 5315,
    control, policy: stagedPolicy, expectedActive: {revision: control, manifest: digest({gate: 'active'})}};
  const receipt = {
    'quality-registry-automatic-800-1': {operation: 'enroll-automatic', commit: enrollmentCommit,
      previous: enrollmentPrevious, policy: {revision: control, manifest: digest({gate: 'active'})}},
    'quality-registry-automatic-901-1': {...activationRecord, commit: activationCommit, previous: stage},
  };
  const reads = {
    'pulls/5315': {number: 5315, merged: true, merge_commit_sha: merge,
      base: {repo: {full_name: repositoryName}, ref: 'main', sha: control},
      head: {repo: {full_name: repositoryName}, sha: policyRevision}},
    'branches/quality-policy-state': {name: 'quality-policy-state', protected: true, commit: {sha: activationCommit}},
    ['compare/' + activationCommit + '...quality-policy-state?per_page=1']: {merge_base_commit: {sha: activationCommit}},
    ['git/commits/' + policyRevision]: {sha: policyRevision, tree: {sha: sha('3')}},
    ['git/commits/' + merge]: {sha: merge, parents: (squash ? [{sha: control}] : [{sha: control}, {sha: policyRevision}]),
      tree: {sha: sha('3')}},
    ['git/commits/' + stage]: {sha: stage, committer: {date: '2026-12-11T08:00:00Z'}},
    ['compare/' + enrollmentCommit + '...' + stage + '?per_page=1']: {merge_base_commit: {sha: enrollmentCommit}},
    ['contents/quality-policy.json?ref=' + stage]: file(stagedRecord),
    ['contents/quality-policy.json?ref=' + activationCommit]: file(activationRecord),
    ['git/commits/' + enrollmentCommit]: {sha: enrollmentCommit, parents: [{sha: enrollmentPrevious}]},
    ['git/commits/' + activationCommit]: {sha: activationCommit, parents: [{sha: stage}]},
  };
  for (const [runId, head] of [[800, sha('5')], [901, healthHead]]) {
    reads['actions/runs/' + runId + '/attempts/1'] = okRun(runId, head);
    reads['actions/runs/' + runId + '/attempts/1/jobs?per_page=100'] = {total_count: 1, jobs: [job(runId * 10, runId, head)]};
    reads['actions/runs/' + runId + '/artifacts?per_page=100'] = {total_count: 1,
      artifacts: [artifact(runId * 10 + 1, runId, head)]};
  }
  const prefix = '/repos/' + repositoryName;
  const get = route => {
    if (route === prefix) return repositoryObject;
    assert.ok(route.startsWith(prefix + '/'), 'foreign read ' + route);
    const key = route.slice(prefix.length + 1);
    assert.ok(Object.hasOwn(reads, key), 'unexpected read ' + key);
    return reads[key];
  };
  const readArtifact = (item, name) => {
    assert.equal(name, 'quality-automatic.json');
    return receipt[item.name];
  };
  const readHealth = async locator => {
    assert.equal(locator.head, healthHead, 'health source is not the activation head');
    assert.deepEqual(locator.publication.active, squash ? squashPolicy : stagedPolicy);
    assert.equal(locator.publication.commit, stage);
    assert.equal(locator.publication.control, healthHead);
    return health;
  };
  const binding = {observation: {merge, prNumber: 5315, control, policy: stagedPolicy, stage, qualityRun: '900',
    enrollment: {runId: 800, head: sha('5'), event: 'workflow_dispatch', operation: 'enroll-automatic',
      commit: enrollmentCommit, previous: enrollmentPrevious},
    activation: {runId: 901, head: healthHead, event: 'workflow_run',
      operation: 'activate-automatic', commit: activationCommit, previous: stage}}};
  return {binding, get, readArtifact, readHealth};
}

test('a two-parent automatic activation keeps the historic receipt contract', async () => {
  const fixture = world('two-parent');
  const result = await collectAutomaticRegistryHistory({repository: repositoryName, sha: merge, get: fixture.get,
    binding: fixture.binding}, {readHealth: fixture.readHealth, readArtifact: fixture.readArtifact});
  assert.equal(result.head_sha, merge);
  assert.deepEqual(result.activation.policy, stagedPolicy);
  assert.deepEqual(result.ordinary_main_health, health);
});

test('a squash activation binds the merge-resident policy and its later health source', async () => {
  const fixture = world('squash');
  const result = await collectAutomaticRegistryHistory({repository: repositoryName, sha: merge, get: fixture.get,
    binding: fixture.binding}, {readHealth: fixture.readHealth, readArtifact: fixture.readArtifact});
  assert.equal(result.head_sha, merge);
  assert.equal(result.activation.policy.revision, merge);
  assert.deepEqual(result.activation.qualifiedPolicy, stagedPolicy);
  assert.equal(result.activation.healthSource, healthSource);
});

test('a squash activation may take its health from the merge push run itself', async () => {
  const fixture = world('squash-merge-health');
  const result = await collectAutomaticRegistryHistory({repository: repositoryName, sha: merge, get: fixture.get,
    binding: fixture.binding}, {readHealth: fixture.readHealth, readArtifact: fixture.readArtifact});
  assert.equal(result.head_sha, merge);
  assert.equal(result.activation.policy.revision, merge);
  assert.deepEqual(result.activation.qualifiedPolicy, stagedPolicy);
  assert.equal(result.activation.healthSource, undefined);
  assert.equal(result.activation.health.source, merge);
});

test('a squash activation fails closed when the health receipt differs from its record', async () => {
  const fixture = world('squash');
  await assert.rejects(collectAutomaticRegistryHistory({repository: repositoryName, sha: merge, get: fixture.get,
    binding: fixture.binding}, {readHealth: async () => ({...health, run: 999}), readArtifact: fixture.readArtifact}),
  /strictly deep-equal/);
});
