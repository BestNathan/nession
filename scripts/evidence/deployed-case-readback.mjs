// Authenticate the protected refusal controls and an actual identity-only
// Store record. A deployment observation is never functional Case evidence.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { sourceRunIdentity, validateStoredRecord } from '../deployment-attestation-ingest.mjs';
import { deployedApplicationCaseBlocker } from '../deployment-identity-policy.mjs';
import { verifyDeployedProof } from '../deployment-binding-lookup.mjs';
import { collectPrRequiredQualityAsync, validPrRequiredQualityReceipt } from '../acceptance-pr-web-quality-receipt.mjs';
import { completedStep, only, successfulJob } from './quality-attempt.mjs';
import { verifyIssueSessionRun } from './issue-session-case.mjs';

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

// Protected Quality controls and actual snapshot reuse are independent.
// The tested in-flight matrix is not evidence that a real run reused a build.
export async function readDeploymentDemandControls(context) {
  const {binding: {observation}, repository, get, getText} = context;
  const controls = await readDeployedCaseRejections(context);
  const {build, reuse, artifact, config_digest, source} = observation.snapshot;
  const read = endpoint => get('/repos/' + repository + '/' + endpoint);
  const [producer, consumer, storedArtifact] = await Promise.all([
    readAttempt(read, repository, build), readAttempt(read, repository, reuse),
    read('actions/artifacts/' + artifact.id),
  ]);
  for (const {run} of [producer, consumer]) {
    assert.equal(run.display_title, 'Snapshot ' + source);
    assert.equal(run.actor?.id, 26139217);
    assert.equal(run.triggering_actor?.id, 26139217);
  }
  assert.equal(storedArtifact.id, artifact.id);
  assert.equal(storedArtifact.workflow_run?.id, build.id);
  assert.equal(storedArtifact.workflow_run?.head_sha, build.head);
  assert.equal(storedArtifact.digest, artifact.digest);
  const artifactName = 'nession-build-provenance-' + source + '-' + config_digest.slice('sha256:'.length);
  assert.equal(storedArtifact.name, artifactName);
  await readSteps(read, producer, [[build.job, ['Upload authenticated snapshot provenance']]]);
  const listing = await read(consumer.path + '/jobs?per_page=100');
  assert.ok(Array.isArray(listing.jobs) && listing.jobs.length === listing.total_count);
  const job = only(listing.jobs.filter(entry => entry.id === reuse.job), 'snapshot reuse preparation');
  assert.equal(job.name, 'prepare');
  successfulJob(job, consumer.run);
  const step = completedStep(job, 'Resolve source and check for an authenticated snapshot');
  for (const name of ['build', 'publish']) {
    const skipped = only(listing.jobs.filter(entry => entry.name === name), 'snapshot reuse ' + name);
    assert.equal(skipped.run_id, reuse.id);
    assert.equal(skipped.run_attempt, reuse.attempt);
    assert.equal(skipped.conclusion, 'skipped');
  }
  const logs = await getText('/repos/' + repository + '/actions/jobs/' + reuse.job + '/logs', 512 * 1024);
  const expected = 'SNAPSHOT_REUSED_V1 ';
  const entries = logs.split(/\r?\n/).flatMap(line => {
    const prefix = /^(\d{4}-\d{2}-\d{2}T\S+Z) (.*)$/.exec(line);
    const stamped = prefix?.[2].startsWith(expected) && Date.parse(prefix[1]);
    if (!stamped || stamped < Date.parse(step.started_at) ||
        stamped >= Date.parse(step.completed_at) + 1000) return [];
    return [JSON.parse(prefix[2].slice(expected.length))];
  });
  const record = only(entries, 'authenticated snapshot reuse marker');
  assert.equal(record.kind, 'nession_snapshot_build_source');
  assert.equal(record.repository, repository);
  assert.equal(record.source_sha, source);
  assert.equal(record.build_config_digest, config_digest);
  assert.equal(record.run_id, build.id);
  assert.equal(record.run_attempt, build.attempt);
  assert.equal(record.workflow_id, producer.run.workflow_id);
  assert.equal(record.head_sha, build.head);
  assert.equal(record.artifact_name, artifactName);
  assert.equal(record.artifact_id, artifact.id);
  assert.equal(record.artifact_digest, artifact.digest);
  return {...controls, proof_kind: 'protected deployment demand controls and authenticated snapshot reuse',
    snapshot_source: source, original_build: build.id, reuse_run: reuse.id, artifact_id: artifact.id,
    artifact_digest: artifact.digest};
}

// Read the protected demand decision for an actually deployed eligible
// descendant, and match its Case contract and deployment to immutable data.
export async function readDeployedCaseDemandReuse({binding: {observation}, repository, sha, get, getText}) {
  const {source, implementation, probe, deployment, caseTree, contract, issue, criterion} = observation;
  const read = endpoint => get('/repos/' + repository + '/' + endpoint);
  const [attempt, ancestry, commit, stored] = await Promise.all([
    readAttempt(read, repository, probe), read('compare/' + implementation + '...' + source),
    read('git/commits/' + source), read('contents/' + deployment.record + '?ref=acceptance-results'),
  ]);
  assert.notEqual(source, implementation);
  assert.equal(ancestry.status, 'ahead');
  assert.equal(ancestry.merge_base_commit?.sha, implementation);
  assert.equal(ancestry.base_commit?.sha, implementation);
  assert.equal(ancestry.behind_by, 0);
  assert.equal(attempt.run.actor?.id, 26139217);
  assert.equal(attempt.run.triggering_actor?.id, 26139217);
  const sourceIdentity = sourceRunIdentity({workflow_run: attempt.run}, repository);
  const attestation = readStoredObservation(stored, {...deployment, deployed: source, environment: 'staging'}, sourceIdentity);
  assert.equal(commit.sha, source);
  const tree = await read('git/trees/' + commit.tree.sha + '?recursive=1');
  assert.equal(tree.truncated, false, 'incomplete deployed Case tree');
  const canonical = 'e2e/acceptance/cases/' + issue + '/' + criterion;
  const legacy = 'acceptance/cases/' + issue + '/' + criterion;
  const selected = only(tree.tree.filter(entry =>
    entry.type === 'tree' && (entry.path === canonical || entry.path === legacy)), 'deployed Case tree');
  assert.equal(selected.path, canonical);
  assert.equal(selected.sha, caseTree);

  const jobs = await read(attempt.path + '/jobs?per_page=100');
  assert.ok(Array.isArray(jobs.jobs) && jobs.total_count === jobs.jobs.length && jobs.total_count < 100);
  const job = only(jobs.jobs.filter(candidate => candidate.id === probe.job), 'Staging demand job');
  assert.equal(job.name, 'authenticated-staging-read');
  successfulJob(job, attempt.run);
  const bound = completedStep(job, 'Bind the deployed Case to its exact source and Issue contract');
  const planned = completedStep(job, 'Verify live demand for the attested Staging Case');
  const confirmed = completedStep(job, 'Read the approved Staging MCP catalog');
  assert.ok(bound.number < planned.number && planned.number < confirmed.number);
  const logs = await getText('/repos/' + repository + '/actions/jobs/' + probe.job + '/logs', 512 * 1024);
  const decisions = logs.split(/\r?\n/).flatMap(line => {
    const marker = /^(\d{4}-\d{2}-\d{2}T\S+Z) (\{"kind":"case",.*\})$/.exec(line);
    const stamp = Date.parse(marker?.[1] ?? '');
    if (!(stamp >= Date.parse(planned.started_at) && stamp < Date.parse(planned.completed_at) + 1000)) return [];
    return [JSON.parse(marker[2])];
  });
  const decision = only(decisions, 'deployed Case demand decision');
  assert.match(decision.key, /^case:[a-f0-9]{64}$/);
  assert.equal(decision.implementing_sha, implementation);
  assert.equal(decision.deployment_revision, attestation.stored.item.gitops_revision);
  assert.equal(decision.target_sha, source);
  assert.equal(decision.environment, 'staging');
  assert.equal(decision.attestation, attestation.stored.execution_id);
  assert.equal(decision.case_tree_sha, caseTree);
  assert.equal(decision.contract_sha256, contract);
  assert.equal(decision.issue, issue);
  assert.equal(decision.criterion, criterion);
  return {target_sha: sha, decision, probe_run: probe.id, deployment_blob: stored.sha};
}

export async function readIssueSessionCaseReadback({ binding: { observation }, repository, sha, get }) {
  assert.equal(repository, 'BestNathan/nession');
  assert.match(observation.record_path ?? '', /^runs\/\d{4}-\d{2}-\d{2}\/\d+-\d+\/\d+\/SC-\d+\.json$/);
  const prefix = '/repos/' + repository + '/';
  const [blob, ingestRun, ingestJobs, liveIssue] = await Promise.all([
    get(prefix + 'contents/' + observation.record_path + '?ref=acceptance-results'),
    get(prefix + 'actions/runs/' + observation.ingest_run + '/attempts/' + observation.ingest_attempt),
    get(prefix + 'actions/runs/' + observation.ingest_run + '/attempts/' + observation.ingest_attempt + '/jobs?per_page=100'),
    get(prefix + 'issues/' + observation.issue),
  ]);
  assert.equal(blob?.type, 'file');
  assert.equal(blob.path, observation.record_path);
  assert.equal(blob.sha, observation.blob_sha);
  assert.equal(blob.encoding, 'base64');
  assert.ok(Number.isSafeInteger(blob.size) && blob.size > 0 && blob.size < 65536);
  const bytes = Buffer.from(blob.content, 'base64');
  assert.equal(bytes.length, blob.size);
  assert.equal(createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex'), blob.sha);
  const item = JSON.parse(bytes.toString('utf8'));
  assert.equal(item.issue, observation.issue);
  assert.equal(item.criterion, observation.criterion);
  assert.equal(item.run_id, observation.case_run);
  assert.equal(item.run_attempt, observation.case_attempt);
  assert.equal(item.target_sha, observation.deployed_sha);
  assert.equal(item.result, 'Pass');
  const verified = await verifyIssueSessionRun(
    item,
    { repository, event: 'workflow_dispatch', head_branch: 'main', head_sha: observation.case_head },
    get,
    { requirePending: false },
  );
  assert.equal(ingestRun.id, observation.ingest_run);
  assert.equal(ingestRun.run_attempt, observation.ingest_attempt);
  assert.equal(ingestRun.head_branch, 'main');
  assert.equal(ingestRun.event, 'workflow_run');
  assert.equal(ingestRun.status, 'completed');
  assert.equal(ingestRun.conclusion, 'success');
  assert.equal(ingestRun.repository?.full_name, repository);
  assert.ok(Array.isArray(ingestJobs.jobs) && ingestJobs.jobs.length === ingestJobs.total_count && ingestJobs.total_count < 100);
  const ingestJob = only(ingestJobs.jobs.filter(job => job.id === observation.ingest_job && job.name === 'ingest'), 'Case Ingest job');
  successfulJob(ingestJob, ingestRun);
  completedStep(ingestJob, 'Validate and prepare immutable records');
  completedStep(ingestJob, 'Project only currently eligible results');
  assert.equal(liveIssue?.number, observation.issue);
  assert.equal(liveIssue.state, 'closed');
  assert.ok(String(liveIssue.body ?? '').includes(`| ${observation.criterion} | Pass |`));
  assert.ok(String(liveIssue.body ?? '').includes(`run ${observation.case_run}; ref ${observation.deployed_sha}`));
  return {
    kind: 'verified_issue_session_case_readback_v1',
    target_sha: sha,
    issue: item.issue,
    criterion: item.criterion,
    environment_id: item.deployment.environment_id,
    deployed_sha: item.target_sha,
    case_run_id: item.run_id,
    case_run_attempt: item.run_attempt,
    case_head_sha: observation.case_head,
    ingest_run_id: observation.ingest_run,
    ingest_run_attempt: observation.ingest_attempt,
    ingest_job_id: observation.ingest_job,
    record_path: observation.record_path,
    record_blob_sha: observation.blob_sha,
    allocation_id: item.issue_session_evidence.allocation_id,
    project_readback: item.issue_session_evidence.project_readback,
    native_user_messages: item.issue_session_evidence.native_user_messages,
    native_reply_readback: item.issue_session_evidence.native_reply_readback,
    cleanup_readback: item.issue_session_evidence.cleanup_readback,
    issue_state: liveIssue.state,
    observation_digest: verified.observation_digest,
    assertion_artifact: verified.assertion_artifact,
  };
}
