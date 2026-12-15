'use strict';

const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const readback = require('../../../shared/single-trunk-readback.cjs');
const { targetSha } = require('../../../shared/mcp-cases.cjs');

const ENV = 'staging-01';
const ROLES = ['agent', 'server', 'ui'];
const OWNER = 26139217;
const OVERLAY = 'environments/staging-01/shared-rwx/';
const ALLOCATION = 'd33cb977-a4c7-477f-bea9-40f4bd9800b2';
const REPLACEMENT = 'fe788819-77a8-48e7-aae5-863a1622d47c';
const ARCHIVE = '8dc974928b91f4f1335d4b18013ba0570570a3c9';
const ACQUISITION = '3d52011e88c547f618fa8149968e2f15448a295b';
const RELEASE_PATH = 'environments/issue-environment-releases/' + ALLOCATION + '.json';
const REUSE_HEAD = '517e847ffc2679219e21c240efa210fa8571c5f1';
const REUSE = {
  revision: '5bbcf4deab55e53dd2ecebe1effae0899165975b',
  indexPath: 'indexes/by-sha/' + REUSE_HEAD + '/deployment/49487733576-1-staging-01.json',
  recordPath: 'runs/2026-12-15/49487733576-1/deployment/staging-01.json',
  headSha: REUSE_HEAD,
  issueNumber: 4904,
  environment: ENV,
};
const FAILED_JOB = 'f43306f7-ec90-4c0e-b65f-4c083872ea34';
const FAILED_POD = '17e989b7-74f3-41ed-8331-79ebac480747';
const UID = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/;
const DIGEST = /^sha256:[0-9a-f]{64}$/;

// These are the owner-authored native readbacks from the live operation.
// Pin the original comment bytes so a later edit cannot reinterpret it.
const DIAGNOSTICS = [7726376645, '50c28534d3d20ff96f387c25fd4626afc3abc0ad6a201eeea6324a0726cdd509'];
const RECLAMATION = [7726388225, 'ea4d0a475000161e6ef6d87f362135cda2bfeb17827cbb30f7f9686f7720eda3'];
const BACKING = [7727262980, 'cc40c2b66f408d7ee18411b79a116785caa179f8b8bbfbf241c67a8931325fd6'];

function verifyBinding(snapshot, target) {
  assert.match(target, readback.SHA);
  assert.notEqual(target, REUSE_HEAD, 'the historical reuse source cannot supply this Case binding');
  assert.equal(snapshot.environment_id, ENV, 'Case requires a staging-01 deployment');
  assert.equal(snapshot.deployed_source_sha, target, 'deployment is not the exact Case source');
  assert.equal(snapshot.producer?.source_sha, target, 'snapshot producer targets a different source');
  assert.match(snapshot.attestation_execution_id, readback.EXECUTION);
  assert.match(snapshot.gitops_revision, readback.SHA);
  verifyRoles(snapshot.roles, snapshot.observed_workloads, snapshot.image_digests);
}

function verifyRoles(roles, workloads, digests) {
  assert.deepEqual([...roles].sort(), ROLES);
  assert.deepEqual(workloads.map(workload => workload.role).sort(), ROLES);
  assert.equal(new Set(workloads.map(workload => workload.uid)).size, ROLES.length);
  for (const workload of workloads) {
    assert.match(workload.uid, UID);
    assert.equal(workload.ready, true);
    assert.ok(Number.isSafeInteger(workload.generation) && workload.generation > 0);
    assert.equal(workload.observed_generation, workload.generation);
    assert.match(digests[workload.role], DIGEST);
    assert.equal(workload.digest, digests[workload.role]);
  }
}

function ownerComment(comment, [id, hash]) {
  assert.equal(comment.id, id);
  assert.equal(comment.issue_url, 'https://api.github.com/repos/BestNathan/nession/issues/5342');
  assert.equal(comment.user?.id, OWNER);
  assert.equal(comment.author_association, 'OWNER');
  assert.match(comment.created_at, /^2026-12-15T/);
  assert.equal(createHash('sha256').update(comment.body).digest('hex'), hash,
    'owner readback bytes have changed');
  return comment.body;
}

function verifyReclamation(receipt, diagnostics, reclamation, backing) {
  assert.equal(receipt.schema_version, 1);
  assert.equal(receipt.kind, 'nession_issue_environment_release');
  assert.equal(receipt.allocation_id, ALLOCATION);
  assert.equal(receipt.environment_id, ENV);
  assert.equal(receipt.owner_issue, 5317);
  assert.equal(receipt.claim_uid, '1db5c367-f619-4795-b7d8-70230c39c4f7');
  assert.equal(receipt.volume_uid, '5bb28700-da22-4469-90d7-e304acd2e09e');
  for (const flag of ['workloads_removed', 'data_reset', 'access_revoked', 'evidence_retained']) {
    assert.equal(receipt[flag], true, 'release flag missing: ' + flag);
  }
  const pairs = [
    [receipt.cleanup_job_uid, receipt.cleanup_pod_uid],
    [receipt.credential_job_uid, receipt.credential_pod_uid],
    [FAILED_JOB, FAILED_POD],
  ];
  assert.equal(new Set(pairs.flat()).size, 6);
  pairs.flat().forEach(uid => assert.match(uid, UID));
  assert.ok(receipt.superseded_jobs.some(job => job.role === 'cleanup' && job.uid === FAILED_JOB),
    'failed cleanup is not bound to the immutable release');
  assert.match(diagnostics, /failed BackoffLimitExceeded, owned Pod .* exited 1 after the authenticated deadline/);
  assert.ok(diagnostics.includes(FAILED_JOB) && diagnostics.includes(FAILED_POD));
  for (const [job, pod] of pairs) assert.ok(reclamation.includes(job + ' / ' + pod));
  assert.ok(reclamation.includes('all six captured UIDs are absent'));
  assert.ok(reclamation.includes('Argo reports no remaining Job resources at archive revision ' + ARCHIVE));
  assert.ok(reclamation.includes('shared PVC/PV identities remain Bound and byte-match the before-state'));
  assert.ok(backing.includes('shared PVC/PV plus #4505 staging-02 workload identities match'));
}

async function gitopsFile(io, revision, file) {
  const content = await io.api('contents/' + file + '?ref=' + revision);
  assert.equal(content.path, file);
  assert.equal(content.encoding, 'base64');
  return Buffer.from(content.content, 'base64');
}

async function verifyHistoricalWitness(targetRevision, io = readback) {
  const [archivedBytes, archive, acquisition, poolText, acquiredText, overlay, failedJobText, diagnostics, reclamation, backing, reuse] =
    await Promise.all([
      gitopsFile(io, ARCHIVE, RELEASE_PATH),
      io.commit(ARCHIVE),
      io.commit(ACQUISITION),
      gitopsFile(io, ARCHIVE, 'environments/issue-pool.json'),
      gitopsFile(io, ACQUISITION, 'environments/issue-pool.json'),
      gitopsFile(io, ARCHIVE, OVERLAY + 'kustomization.yaml'),
      gitopsFile(io, '7ec46e5fe4057aa52383cc088c7f0503f4251993', OVERLAY + 'issue-environment-cleanup.json'),
      ...[DIAGNOSTICS, RECLAMATION, BACKING].map(([id]) => io.api('issues/comments/' + id)),
      io.assertDeploymentRecord(REUSE),
    ]);
  const receipt = JSON.parse(archivedBytes);
  verifyReclamation(receipt, ownerComment(diagnostics, DIAGNOSTICS),
    ownerComment(reclamation, RECLAMATION), ownerComment(backing, BACKING));
  assert.ok(Date.parse(diagnostics.created_at) < Date.parse(reclamation.created_at) &&
    Date.parse(reclamation.created_at) < Date.parse(acquisition.commit.committer.date),
  'failure diagnostics and UID readback must precede reuse');
  const failedJob = JSON.parse(failedJobText);
  assert.equal(failedJob.metadata.annotations['nession.dev/allocation-id'], ALLOCATION);
  assert.ok(receipt.superseded_jobs.some(job => job.uid === FAILED_JOB && job.name === failedJob.metadata.name + '-staging-01-isolated'));
  assert.equal(failedJob.spec.backoffLimit, 0);
  assert.equal(failedJob.spec.activeDeadlineSeconds, 240);
  assert.deepEqual(archive.parents.map(parent => parent.sha), [receipt.observed_gitops_revision]);
  assert.ok(archive.files.some(file => file.filename === RELEASE_PATH && file.status === 'added'));
  for (const file of ['issue-environment-cleanup.json', 'issue-environment-credential.json']) {
    assert.ok(archive.files.some(item => item.filename === OVERLAY + file && item.status === 'removed'));
    assert.ok(!overlay.includes(file), file + ' remains in the archive overlay');
  }
  const proof = receipt.platform_proof;
  assert.equal(proof.run_id, 49482150073);
  assert.equal(proof.run_attempt, 1);
  assert.equal(proof.repository, readback.REPOSITORY);
  assert.equal(proof.actor_id, OWNER);
  assert.match(proof.receipt_sha256, readback.EXECUTION);
  const releaseRun = await io.runAttempt(proof.run_id, proof.run_attempt);
  assert.equal(releaseRun.workflow_id, proof.workflow_id);
  assert.equal(releaseRun.path, '.github/workflows/deploy-issue-environment.yml');
  assert.equal(releaseRun.head_sha, proof.head_sha);
  assert.equal(releaseRun.actor.id, OWNER);
  assert.equal(releaseRun.event, 'workflow_dispatch');
  assert.equal(releaseRun.conclusion, 'success');

  const slot = (text, environment) => JSON.parse(text).slots.find(item => item.environment_id === environment);
  assert.deepEqual(slot(poolText, ENV), { environment_id: ENV, state: 'free' });
  assert.equal(slot(acquiredText, ENV).state, 'allocated');
  assert.equal(slot(acquiredText, ENV).owner_issue, 4904);
  assert.equal(slot(acquiredText, ENV).allocation_id, REPLACEMENT);
  assert.deepEqual(slot(acquiredText, 'staging-02'), slot(poolText, 'staging-02'));
  const delivery = reuse.stored.item.issue_deployment;
  assert.equal(delivery.allocation_id, REPLACEMENT);
  for (const field of ['result', 'startup', 'health']) assert.equal(delivery[field], 'success');
  const [reuseReceiptBytes, targetReceiptBytes] = await Promise.all([
    gitopsFile(io, reuse.stored.item.gitops_revision, RELEASE_PATH),
    gitopsFile(io, targetRevision, RELEASE_PATH),
    io.assertAncestor(ARCHIVE, ACQUISITION),
    io.assertAncestor(ACQUISITION, reuse.stored.item.gitops_revision),
    io.assertAncestor(reuse.stored.item.gitops_revision, targetRevision),
  ]);
  assert.ok(reuseReceiptBytes.equals(archivedBytes), 'release receipt bytes drifted at same-slot reuse');
  assert.ok(targetReceiptBytes.equals(archivedBytes), 'release receipt bytes drifted at the deployed Case revision');
}

async function verify(snapshot, target, evidence) {
  verifyBinding(snapshot, target);
  await verifyHistoricalWitness(snapshot.gitops_revision);
  evidence.push(
    { type: 'runtime', value: 'Exact staging-01 Case deployment ' + target + ', attestation ' + snapshot.attestation_execution_id + ', all three pinned roles ready.' },
    { type: 'runtime', value: 'Owner release 49482150073/1 at ' + ARCHIVE + ' removed both Job manifests, retained the receipt and freed ' + ALLOCATION + '.' },
    { type: 'runtime', value: 'Owner native readbacks ' + DIAGNOSTICS[0] + ' and ' + RECLAMATION[0] + ' pin bounded failure diagnostics and absence of three exact Job/Pod pairs.' },
    { type: 'runtime', value: 'Supporting reuse attestation 49487733576/1 on ' + REPLACEMENT + ' establishes #4904 startup and health after the old allocation was reclaimed; owner readback ' + BACKING[0] + ' confirms preserved backing.' },
  );
  return 'The exact deployed Case verified archived release, scoped reclamation and attested same-slot reuse.';
}

if (require.main === module) {
  const binding = process.env.NESSION_DEPLOYMENT_SNAPSHOT;
  if (!binding) readback.emitPending('Authenticated staging-01 deployment binding is missing');
  else readback.runReadback(({ evidence }) => verify(JSON.parse(binding), targetSha(), evidence));
}

module.exports = { verifyHistoricalWitness, verifyBinding, verifyReclamation, ownerComment };
