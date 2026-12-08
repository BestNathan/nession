import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { artifactName, buildIdentity, snapshotTag } from './ci/snapshot-provenance.mjs';
import {
  enrichReceipt, recordPath, sourceRunIdentity,
} from './deployment-attestation-ingest.mjs';
import { declaredImage, environmentOverlayPaths, requiredRolesForEnvironment } from './deployment-identity-policy.mjs';
import { SHARED_RWX_STAGING_01 } from './development-environment-topology.mjs';
import { evaluateIssueEnvironmentAdmission } from './issue-environment-admission.mjs';

const repository = 'BestNathan/nession';
const issueNumber = 5028;
const environment = 'staging-01';
const allocationId = '75d514b2-0a0d-4f08-b494-485bf71e858e';
const revision = 'd'.repeat(40);
const protectedSha = 'e'.repeat(40);
const repositoryUrl = 'https://api.github.com/repos/' + repository;
const runId = 123;
const runAttempt = 2;

function repoFixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'issue-environment-admission-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const git = (...args) => execFileSync('git', ['-C', root, ...args], { encoding: 'utf8' }).trim();
  git('init', '-b', 'main');
  git('config', 'user.name', 'Admission Fixture');
  git('config', 'user.email', 'fixture@example.invalid');
  git('config', 'commit.gpgsign', 'false');
  const write = (name, text = 'fixture\n') => {
    const file = path.join(root, name);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, text);
  };
  const commit = message => {
    git('add', '.');
    git('commit', '--allow-empty', '-qm', message);
    return git('rev-parse', 'HEAD');
  };
  write('crates/nession-agent/src/lib.rs');
  write('docs/architecture/admission.md');
  const base = commit('base');
  return { root, git, write, commit, base };
}

function request(repo, head, body = 'Implements #5028') {
  return {
    repository, sourceRoot: repo.root,
    pullRequest: {
      number: 9000, state: 'open', title: 'Issue environment proof', body,
      base: { repo: { full_name: repository }, sha: repo.base }, head: { sha: head },
    },
    readIssue: async ({ issueNumber: number }) => ({
      repository_url: repositoryUrl, number, state: 'open', labels: [{ name: 'requirement' }],
    }),
    readTrustedDeployments: async () => [],
  };
}

function deployment(head, { run_id = runId, run_attempt = runAttempt, env = environment, legacy = false } = {}) {
  const roles = requiredRolesForEnvironment(env);
  const config = buildIdentity(head, '96', '14');
  const registry = 'ghcr.io/bestnathan/nession';
  const digest = 'sha256:' + '3'.repeat(64);
  const pinned = 'sha256:' + '4'.repeat(64);
  const shared = !legacy && env === SHARED_RWX_STAGING_01.environment_id ? SHARED_RWX_STAGING_01 : null;
  const namespace = shared?.namespace ?? 'nession-' + env;
  const suffix = shared?.name_suffix ?? '-' + env;
  const receipt = {
    schema_version: legacy ? 1 : 2, kind: 'nession_deployment_attestation', status: 'Attested',
    environment_id: env, namespace, cluster_context: 'ci', gitops_revision: revision,
    source_sha: head, observed_at: '2026-12-08T00:01:02.000Z',
    ...(!legacy ? {
      role_contract: { schema_version: 1, roles, overlays: shared ? [shared.overlay_path] : environmentOverlayPaths(env) },
      build: {
        schema_version: 1, kind: 'nession_snapshot_build_source', repository, source_sha: head,
        build_config_digest: config.build_config_digest, head_sha: protectedSha,
        event: 'workflow_dispatch', head_branch: 'main', path: '.github/workflows/release-snapshot.yml',
        run_id: 77, run_attempt: 1, workflow_id: 33, artifact_id: 89, artifact_name: artifactName(config),
        artifact_digest: digest, provenance_sha256: 'a'.repeat(64),
      },
    } : {}),
    images: roles.map(role => ({
      role, declared_repository: registry, repository: registry,
      tag: snapshotTag(role, config), digest, ...(!legacy ? { pinned_digest: pinned } : {}),
    })),
    workloads: roles.map(role => ({
      role, name: 'nession-' + role + suffix, namespace, uid: 'fixture-' + role,
      generation: 1, observed_generation: 1, ready: true,
      image: declaredImage({ repository: registry, tag: snapshotTag(role, config), digest: legacy ? undefined : pinned }),
      image_id: registry + '@' + digest, declared_repository: registry, repository: registry, digest,
    })),
  };
  const run = {
    name: `Deploy / Identity (${env})`, id: run_id, run_attempt, workflow_id: 66,
    path: '.github/workflows/deploy-identity.yml', event: 'workflow_dispatch',
    head_branch: 'main', head_sha: protectedSha, status: 'completed', conclusion: 'success',
    repository: { full_name: repository }, head_repository: { full_name: repository },
  };
  const source = sourceRunIdentity({ workflow_run: run });
  const record_path = recordPath(receipt, source);
  const record = enrichReceipt(receipt, {
    source, workflowUrl: `https://github.com/${repository}/actions/runs/${run_id}`, recordPath: record_path,
  });
  const ownership = {
    repository, issue_number: issueNumber, allocation_id: allocationId,
    environment_id: env, source_sha: head, gitops_revision: revision, state: 'allocated',
    desired: {
      source_sha: head,
      manifest_artifact_id: record.build?.artifact_id,
      manifest_artifact_digest: record.build?.artifact_digest,
      build_config_digest: record.build?.build_config_digest,
      image_digests: Object.fromEntries(record.images.map(image => [image.role, image.pinned_digest])),
    },
  };
  const observation = {
    ...ownership, execution_id: record.execution_id, run_id, run_attempt,
    result: 'success', startup: 'success', health: 'success',
    workloads: record.workloads.map(workload => ({
      role: workload.role, uid: workload.uid, generation: workload.generation, digest: workload.digest,
      started: true, ready: true, available: true,
    })),
  };
  return { record_path, record, run, ownership, observation };
}

test('ordinary Markdown and isolated analytics tooling qualify from the protected diff', async t => {
  const repo = repoFixture(t);
  repo.write('docs/architecture/admission.md', 'updated\n');
  repo.write('scripts/repository-analytics/snapshot.test.mjs');
  const head = repo.commit('documents and isolated tooling');
  const input = request(repo, head, '');
  input.readIssue = async () => assert.fail('an exempt diff needs no association');
  input.readTrustedDeployments = async () => assert.fail('an exempt diff needs no deployment');
  assert.equal((await evaluateIssueEnvironmentAdmission(input)).status, 'not_required');
});

test('empty, unknown, mixed, renamed, and malformed changes require proof', async t => {
  const fixtures = {
    empty() {},
    unknown: repo => repo.write('unknown/root/config.json'),
    design: repo => repo.write('docs/design/assets.md'),
    tooling: repo => repo.write('scripts/unknown-tool.mjs'),
    workflow: repo => repo.write('.github/workflows/deploy-manual.yml'),
    analyticsWorkflow: repo => repo.write('.github/workflows/metrics-repository-analytics.yml'),
    mixed: repo => {
      repo.write('docs/architecture/admission.md', 'updated\n');
      repo.write('web/src/App.tsx');
    },
    renamed: repo => repo.git('mv', 'crates/nession-agent/src/lib.rs', 'docs/architecture/renamed.md'),
    malformed: repo => repo.write('docs/architecture/invalid\npath.md'),
    symlink: repo => fs.symlinkSync('../../crates/nession-agent/src/lib.rs',
      path.join(repo.root, 'docs/architecture/link.md')),
  };
  for (const [name, change] of Object.entries(fixtures)) {
    const repo = repoFixture(t);
    change(repo);
    const head = repo.commit(name);
    const decision = await evaluateIssueEnvironmentAdmission(request(repo, head));
    assert.equal(decision.status, 'pending', name);
    assert.equal(decision.reason, 'deployment_proof_missing', name);
  }
  const repo = repoFixture(t);
  assert.equal((await evaluateIssueEnvironmentAdmission(request(repo, protectedSha))).status, 'pending',
    'an unavailable source tree cannot produce a skip');
});

test('a merge-base diff omits base branch changes made after the PR fork', async t => {
  const repo = repoFixture(t);
  repo.git('checkout', '-qb', 'topic');
  repo.write('docs/architecture/admission.md', 'updated\n');
  const head = repo.commit('docs only');
  repo.git('checkout', '-q', 'main');
  repo.write('crates/nession-agent/src/lib.rs', 'base branch product change\n');
  const input = request(repo, head);
  input.pullRequest.base.sha = repo.commit('advance base');
  assert.equal((await evaluateIssueEnvironmentAdmission(input)).status, 'not_required');
});

test('only a verified, unambiguous owning Issue authorizes the lookup', async t => {
  const repo = repoFixture(t);
  repo.write('web/src/App.tsx');
  const head = repo.commit('product change');
  const input = request(repo, head);
  input.readTrustedDeployments = async () => assert.fail('Issue must be verified first');
  for (const body of ['Depends on #5028', 'Implements #5028 and #5029', 'Implements other/repo#5028']) {
    input.pullRequest.body = body;
    assert.equal((await evaluateIssueEnvironmentAdmission(input)).reason, 'issue_association_unverified');
  }
  input.pullRequest.body = 'Implements #5028';
  for (const replacement of [
    { repository_url: 'https://api.github.com/repos/other/repo' },
    { number: 5029 }, { pull_request: {} }, { labels: [] },
  ]) {
    input.readIssue = async () => ({
      number: issueNumber, repository_url: repositoryUrl, labels: ['bug'], ...replacement,
    });
    assert.equal((await evaluateIssueEnvironmentAdmission(input)).reason, 'issue_association_unverified');
  }
});

test('historical proof for the exact Issue and head survives release without authorizing its replacement', async t => {
  const repo = repoFixture(t);
  repo.write('web/src/App.tsx');
  const head = repo.commit('product change');
  const input = request(repo, head);
  const historical = deployment(head);
  input.readIssue = async () => ({
    repository_url: repositoryUrl, number: issueNumber, state: 'closed', labels: ['requirement'],
  });
  input.readTrustedDeployments = async search => {
    assert.deepEqual(search, { repository, issueNumber, headSha: head });
    return [historical];
  };
  const decision = await evaluateIssueEnvironmentAdmission(input);
  assert.equal(decision.status, 'pass');
  assert.equal(decision.evidence.execution_id, historical.record.execution_id);
  assert.equal(decision.evidence.record_path, historical.record_path);
  assert.equal(decision.evidence.allocation_id, allocationId);
  const sameTarget = { environment_id: environment, allocation_id: allocationId };
  assert.equal((await evaluateIssueEnvironmentAdmission({ ...input, targetAssignment: sameTarget })).status, 'pass');
  for (const targetAssignment of [
    { ...sameTarget, allocation_id: '76887042-dad4-4cfa-b505-8e0b746a4aac' },
    { ...sameTarget, environment_id: 'staging-02' },
  ]) {
    assert.equal((await evaluateIssueEnvironmentAdmission({ ...input, targetAssignment })).status, 'fail');
  }
  input.pullRequest.body = 'Implements #5029';
  input.readIssue = request(repo, head).readIssue;
  input.readTrustedDeployments = async () => [historical];
  assert.equal((await evaluateIssueEnvironmentAdmission(input)).status, 'fail');
  input.pullRequest.body = 'Implements #5028';
  repo.write('web/src/App.tsx', 'changed head\n');
  input.pullRequest.head.sha = repo.commit('new product head');
  assert.equal((await evaluateIssueEnvironmentAdmission(input)).status, 'fail');
});

test('legacy, malformed, failed, mismatched, and untrusted receipts cannot admit product code', async t => {
  const repo = repoFixture(t);
  repo.write('web/src/App.tsx');
  const head = repo.commit('product change');
  const input = request(repo, head);
  const valid = deployment(head);
  const rejected = [deployment(head, { legacy: true }), deployment(head, { env: 'staging' }), null];
  const modifications = [
    entry => { delete entry.ownership; },
    entry => { delete entry.observation; },
    entry => { entry.ownership.repository = 'another/repository'; },
    entry => { entry.ownership.issue_number = 5029; },
    entry => { entry.ownership.allocation_id = 'different'; },
    entry => { entry.ownership.environment_id = 'staging'; },
    entry => { entry.ownership.gitops_revision = protectedSha; },
    entry => { entry.ownership.source_sha = protectedSha; },
    entry => { entry.ownership.state = 'releasing'; },
    entry => { entry.ownership.desired.manifest_artifact_id += 1; },
    entry => { entry.ownership.desired.image_digests.agent = 'sha256:' + 'b'.repeat(64); },
    entry => { entry.observation.workloads[0].started = false; },
    entry => { entry.observation.workloads[0].uid = 'unrelated-workload'; },
    entry => { entry.observation.workloads[0].available = false; },
    entry => { entry.observation.workloads.push(entry.observation.workloads[0]); },
    entry => { entry.observation.gitops_revision = protectedSha; },
    entry => { entry.observation.execution_id = 'b'.repeat(64); },
    entry => { entry.observation.run_id += 1; },
    entry => { entry.observation.run_attempt += 1; },
    entry => { entry.observation.result = 'failure'; },
    entry => { entry.observation.startup = 'skipped'; },
    entry => { delete entry.observation.health; },
    entry => { entry.run.conclusion = 'failure'; },
    entry => { entry.run.run_attempt -= 1; },
    entry => { entry.run.head_repository.full_name = 'another/repository'; },
    entry => { entry.record.workloads[0].ready = false; },
    entry => { entry.record_path = '../untrusted.json'; },
  ];
  for (const change of modifications) {
    const entry = structuredClone(valid);
    change(entry);
    rejected.push(entry);
  }
  for (const [index, entry] of rejected.entries()) {
    input.readTrustedDeployments = async () => [entry];
    assert.equal((await evaluateIssueEnvironmentAdmission(input)).status, 'fail', `fixture ${index}`);
  }
  input.readTrustedDeployments = async () => [];
  input.records = [valid];
  input.pullRequest.deployment = valid;
  assert.equal((await evaluateIssueEnvironmentAdmission(input)).status, 'pending');
  delete input.readTrustedDeployments;
  assert.equal((await evaluateIssueEnvironmentAdmission(input)).status, 'fail');
  input.readTrustedDeployments = async () => { throw new Error('store unavailable'); };
  assert.equal((await evaluateIssueEnvironmentAdmission(input)).status, 'fail');
});

test('selects the newest matching successful execution independent of Store listing order', async t => {
  const repo = repoFixture(t);
  repo.write('web/src/App.tsx');
  const head = repo.commit('product change');
  const input = request(repo, head);
  const first = deployment(head);
  const second = deployment(head, { run_id: runId + 1 });
  const forged = structuredClone(first);
  forged.observation.health = 'failure';
  for (const candidates of [[first, second, forged], [forged, second, first]]) {
    input.readTrustedDeployments = async () => candidates;
    const decision = await evaluateIssueEnvironmentAdmission(input);
    assert.equal(decision.status, 'pass');
    assert.equal(decision.evidence.execution_id, second.record.execution_id);
  }
});
