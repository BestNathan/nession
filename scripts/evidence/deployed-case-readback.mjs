// Authenticate the protected refusal controls and an actual identity-only
// Store record. A deployment observation is never functional Case evidence.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { sourceRunIdentity, validateStoredRecord } from '../deployment-attestation-ingest.mjs';
import { deployedApplicationCaseBlocker } from '../deployment-identity-policy.mjs';
import { collectPrRequiredQualityAsync, validPrRequiredQualityReceipt } from '../acceptance-pr-web-quality-receipt.mjs';
import { completedStep, only, successfulJob } from './quality-attempt.mjs';

async function readAttempt(read, repository, spec) {
  const path = 'actions/runs/' + spec.id + '/attempts/' + spec.attempt;
  const run = await read(path);
  assert.equal(run.id, spec.id);
  assert.equal(run.run_attempt, spec.attempt);
  assert.equal(run.head_sha, spec.head);
  assert.equal(run.path, spec.workflow);
  assert.equal(run.head_branch, spec.branch);
  assert.equal(run.event, spec.event);
  assert.equal(run.repository?.full_name, repository);
  assert.equal(run.head_repository?.full_name, repository);
  assert.equal(run.status, 'completed');
  assert.equal(run.conclusion, 'success');
  return {run, path};
}

function readGateStep(job, spec) {
  if (typeof spec === 'string') return completedStep(job, spec);
  const [name, number] = spec;
  return completedStep({...job, steps: job.steps.filter(step => step.number === number)}, name);
}

async function readSteps(read, source, stepsByJob) {
  const {jobs, total_count: count} = await read(source.path + '/jobs?per_page=100');
  assert.ok(Array.isArray(jobs) && jobs.length === count && count < 100, 'incomplete job inventory');
  return stepsByJob.map(([id, steps]) => {
    const job = only(jobs.filter(entry => entry.id === id), 'bound proof job');
    successfulJob(job, source.run);
    for (const step of steps) readGateStep(job, step);
    return id;
  });
}

export async function readDeployedCaseRejections({binding: {observation}, repository, sha, get}) {
  const {quality, pull, merge, jobs} = observation;
  assert.equal(sha, quality.head);
  const read = endpoint => get('/repos/' + repository + '/' + endpoint);
  const [pr, required, source] = await Promise.all([
    read('pulls/' + pull), collectPrRequiredQualityAsync(sha, get), readAttempt(read, repository, quality),
  ]);
  assert.ok(pr.merged_at && pr.base?.ref === 'main');
  assert.equal(pr.number, pull);
  assert.equal(pr.base.repo.full_name, repository);
  assert.equal(pr.head.repo.full_name, repository);
  assert.equal(pr.head.sha, sha);
  assert.equal(pr.merge_commit_sha, merge);
  assert.equal(required.status, 'pass');
  assert.ok(validPrRequiredQualityReceipt(required.receipt, sha));
  assert.equal(required.receipt.run_id, quality.id);
  assert.equal(required.receipt.run_attempt, quality.attempt);
  const verifiedJobs = await readSteps(read, source, jobs);
  return {target_sha: sha, pull, merge, quality_run: quality.id, attempt: quality.attempt,
    verified_jobs: verifiedJobs, proof_kind: 'protected deterministic rejection controls'};
}

function readStoredObservation(blob, observation, source) {
  assert.equal(blob?.type, 'file');
  assert.equal(blob.path, observation.record);
  assert.equal(blob.sha, observation.blob);
  assert.equal(blob.encoding, 'base64');
  assert.ok(Number.isSafeInteger(blob.size) && blob.size > 0 && blob.size < 65536);
  const bytes = Buffer.from(blob.content, 'base64');
  assert.equal(bytes.length, blob.size);
  assert.equal(createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex'), blob.sha);
  const record = JSON.parse(bytes.toString('utf8'));
  const stored = validateStoredRecord(record);
  assert.deepEqual(stored.source, source);
  assert.equal(stored.record_path, observation.record);
  assert.equal(stored.item.status, 'Attested');
  assert.equal(stored.execution_id, observation.execution);
  assert.equal(stored.item.source_sha, observation.deployed);
  assert.equal(stored.item.gitops_revision, observation.revision);
  assert.equal(stored.item.environment_id, observation.environment);
  assert.equal(stored.item.remote_observation?.samples?.length, 2);
  assert.equal(stored.item.remote_observation.evaluation, null);
  return {record, stored};
}

export async function readDeploymentReceiptReplay({binding: {observation}, repository, sha, get}) {
  const read = endpoint => get('/repos/' + repository + '/' + endpoint);
  const {identity, ingest, artifact, publication} = observation;
  const [producer, writer, listing, lineage, pinned, current] = await Promise.all([
    readAttempt(read, repository, identity), readAttempt(read, repository, ingest),
    read('actions/runs/' + ingest.id + '/artifacts?per_page=100'),
    read('compare/' + publication + '...acceptance-results?per_page=1'),
    read('contents/' + observation.record + '?ref=' + publication),
    read('contents/' + observation.record + '?ref=acceptance-results'),
  ]);
  assert.equal(lineage.merge_base_commit?.sha, publication);
  assert.equal(current.sha, pinned.sha, 'historical deployment record changed');
  assert.ok(Array.isArray(listing.artifacts) && listing.total_count === listing.artifacts.length &&
    listing.total_count < 100);
  const receipt = only(listing.artifacts.filter(entry =>
    entry.name === 'run-store-receipt-' + ingest.id + '-' + ingest.attempt + '-deployment'), 'trusted Store receipt');
  assert.equal(receipt.id, artifact.id);
  assert.equal(receipt.digest, artifact.digest);
  assert.equal(receipt.workflow_run?.id, ingest.id);
  assert.equal(receipt.workflow_run?.head_sha, ingest.head);
  await Promise.all([
    readSteps(read, writer, [[ingest.job, ['Validate and prepare immutable records',
      'Verify immutable Git bytes before uploading Run Store receipts', 'Preserve Run Store post-commit receipts']]]),
    readSteps(read, producer, [[identity.job, ['Verify read-only Kubernetes identity',
      'Collect bounded remote-staging observations through existing tunnel',
      'Verify pinned GitOps revision remained unchanged during read-only observation']]]),
  ]);
  const {record, stored} = readStoredObservation(pinned, observation,
    sourceRunIdentity({workflow_run: producer.run}, repository));
  const roles = stored.item.role_contract.roles;
  const candidate = {
    target_sha: stored.item.source_sha,
    deployment: {
      identity_schema: 2, roles, environment_id: stored.item.environment_id,
      attestation_execution_id: stored.execution_id, gitops_revision: stored.item.gitops_revision,
      image_digests: Object.fromEntries(stored.item.images.map(image => [image.role, image.pinned_digest ?? image.digest])),
    },
  };
  const {verifyDeployedProof} = await import('../acceptance-case-ingest.mjs');
  const verified = verifyDeployedProof(candidate, [{path: observation.record, record}]);
  assert.equal(verified.attestation_execution_id, observation.execution);
  assert.ok(deployedApplicationCaseBlocker(verified.environment_id), 'identity alone cannot authorize a Case result');
  return {target_sha: sha, deployed_sha: observation.deployed, revision: observation.revision,
    identity_run: identity.id, ingest_run: ingest.id, receipt_artifact: artifact.id,
    publication, record_blob: observation.blob, execution_id: observation.execution,
    samples: 2, application_evaluation: null, proof_kind: 'authenticated deployment identity only'};
}

export async function selfTestDeployedCaseReadback() {
  const sha = 'a'.repeat(40);
  const repository = 'BestNathan/nession';
  const spec = {id: 1, attempt: 1, head: sha, workflow: '.github/workflows/ci-quality.yml',
    branch: 'fix/example', event: 'pull_request'};
  const run = {id: 1, run_attempt: 1, head_sha: sha, path: spec.workflow,
    head_branch: spec.branch, event: spec.event, status: 'completed', conclusion: 'success',
    repository: {full_name: repository}, head_repository: {full_name: repository}};
  assert.deepEqual((await readAttempt(async () => run, repository, spec)).run, run);
  await assert.rejects(readAttempt(async () => ({...run, run_attempt: 2}), repository, spec));
  await assert.rejects(readAttempt(async () => ({...run, head_sha: 'b'.repeat(40)}), repository, spec));
  const steps = {steps: [
    {number: 19, name: 'Gate', status: 'completed', conclusion: 'success'},
    {number: 54, name: 'Gate', status: 'completed', conclusion: 'skipped'},
  ]};
  assert.equal(readGateStep(steps, ['Gate', 19]).conclusion, 'success');
  assert.throws(() => readGateStep(steps, ['Gate', 54]));
  const blob = {type: 'file', path: 'record.json', sha, encoding: 'base64',
    size: 2, content: Buffer.from('{}').toString('base64')};
  assert.throws(() => readStoredObservation(blob, {record: blob.path, blob: sha}, {}));
}
