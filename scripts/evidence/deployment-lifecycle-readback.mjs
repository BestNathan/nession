// Independently authenticate reconciliation controls and historical evidence
// against the original protected workflow and immutable Store publication.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { completedStep, hasExactMergeBase, only, successfulJob } from './quality-attempt.mjs';

function readPinnedStoreRecord(file, path, blob) {
  assert.equal(file.type, 'file');
  assert.equal(file.path, path);
  assert.equal(file.sha, blob);
  assert.equal(file.encoding, 'base64');
  assert.ok(file.size > 0 && file.size < 65536);
  const bytes = Buffer.from(file.content, 'base64');
  assert.equal(bytes.length, file.size);
  assert.equal(createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex'), blob);
  return JSON.parse(bytes);
}

export async function readLifecycleControlsAndHistory(context, {fixture, closure}) {
  const {binding: {observation}, repository, sha, get} = context;
  const {controls, history} = observation;
  const read = endpoint => get('/repos/' + repository + '/' + endpoint);
  const [issue, historical, current, publicationAncestor, relevantControlMerge] = await Promise.all([
    read('issues/' + history.issue),
    read('contents/' + history.record + '?ref=' + history.publication),
    read('contents/' + history.record + '?ref=acceptance-results'),
    read('compare/' + history.publication + '...acceptance-results?per_page=1'),
    hasExactMergeBase(read, controls.merge, sha),
  ]);
  assert.equal(fixture?.merge, controls.merge);
  assert.ok(relevantControlMerge, 'control merge is not in trusted lifecycle ancestry');
  assert.ok(closure && closure.closure.action === 'closed');
  assert.equal(issue.number, history.issue);
  assert.equal(issue.state, 'closed');
  assert.equal(issue.state_reason, 'completed');
  assert.equal(issue.closed_at, history.closed_at, 'historical accepted Issue closure changed');
  assert.equal(publicationAncestor.merge_base_commit?.sha, history.publication);
  for (const record of [historical, current]) {
    const projection = readPinnedStoreRecord(record, history.record, history.blob);
    assert.equal(projection.kind, 'issue_e2e_projection_receipt');
    assert.equal(projection.outcome, 'applied');
    assert.equal(projection.issue, history.issue);
    assert.equal(projection.run_id, history.run);
    assert.equal(projection.run_attempt, history.attempt);
    assert.equal(projection.target_sha, history.closure.headSha);
    assert.ok(projection.rows.length > 0 && projection.rows.every(row => row.result === 'Pass'));
  }
  return {target_sha: sha, protected_fixture: fixture, historical_issue: history.issue,
    historical_closure_run: closure.run_id, closed_at: issue.closed_at,
    publication: history.publication, record: history.record, blob: history.blob};
}

async function readSnapshotWrite({spec, repository, get, getText}) {
  const api = '/repos/' + repository + '/actions/';
  const [run, job] = await Promise.all([
    get(api + 'runs/' + spec.run + '/attempts/' + spec.attempt), get(api + 'jobs/' + spec.job),
  ]);
  assert.equal(run.id, spec.run);
  assert.equal(run.run_attempt, spec.attempt);
  assert.equal(run.event, 'workflow_dispatch');
  assert.equal(run.head_branch, 'main');
  assert.equal(run.path, '.github/workflows/deploy-manual.yml');
  assert.equal(run.head_sha, spec.head);
  assert.equal(run.repository?.full_name, repository);
  assert.equal(run.head_repository?.full_name, repository);
  assert.equal(run.actor?.id, 26139217);
  assert.equal(run.triggering_actor?.id, 26139217);
  assert.equal(run.status, 'completed');
  assert.equal(run.conclusion, spec.conclusion);
  assert.equal(job.name, 'deploy');
  assert.equal(job.id, spec.job);
  assert.equal(job.run_id, run.id);
  assert.equal(job.run_attempt, run.run_attempt);
  assert.equal(job.head_sha, run.head_sha);
  assert.equal(job.status, 'completed');
  assert.equal(job.conclusion, run.conclusion);
  completedStep(job, 'Authenticate requested non-production target and image source');
  const stepName = 'Write digest-pinned GitOps snapshot';
  const write = only(job.steps.filter(step => step.name === stepName), 'snapshot writer step');
  assert.equal(write.status, 'completed');
  assert.equal(write.conclusion, run.conclusion);
  if (spec.conclusion === 'success') successfulJob(job, run);

  const log = await getText(api + 'jobs/' + job.id + '/logs', 512 * 1024);
  const markers = log.split(/\r?\n/).flatMap(line => {
    const match = /^(\d{4}-\d{2}-\d{2}T\S+Z) (.*)$/.exec(line);
    const stamp = Date.parse(match?.[1] ?? '');
    return stamp >= Date.parse(write.started_at) && stamp < Date.parse(write.completed_at) + 1000
      ? [match[2]] : [];
  });
  return {spec, run, markers, writeFinished: Date.parse(write.completed_at)};
}

export async function readDeploymentWriteRecovery(context, {pending, stale, recovered}) {
  const {binding: {observation}, repository, sha, get, getText} = context;
  assert.equal(pending?.closure.action, 'pending');
  assert.deepEqual(stale?.closure, {projected: false, reason: 'deployed Case GitOps revision is stale'});
  assert.equal(stale.projected, observation.stale_case.path);
  assert.equal(recovered?.closure.action, 'pending');
  assert.equal(recovered.projected, observation.case_record.path,
    'successful recovery must project the pinned immutable Case result');
  const [failed, accepted] = await Promise.all([observation.denied, observation.rollout]
    .map(spec => readSnapshotWrite({spec, repository, get, getText})));
  const rejectedReason = 'GitOps advanced since the reviewed snapshot deployment revision';
  assert.equal(failed.markers.filter(line => line === rejectedReason).length, 1);
  assert.ok(!failed.markers.some(line => line.startsWith('GITOPS_SNAPSHOT_V1 ')));
  const {environment, source, revision, artifact} = observation.rollout;
  const receipt = 'GITOPS_SNAPSHOT_V1 environment=' + environment + ' source_sha=' + source +
    ' gitops_revision=' + revision + ' artifact_id=' + artifact;
  assert.equal(accepted.markers.filter(line => line === receipt).length, 1);
  assert.ok(failed.writeFinished < accepted.writeFinished, 'stale denial must precede protected recovery');
  assert.equal(environment, 'staging');
  const rolloutCommit = await get('/repos/' + repository + '/git/commits/' + revision);
  assert.equal(rolloutCommit.sha, revision);
  assert.equal(rolloutCommit.message, 'deploy(staging): ' + source);
  const root = '/repos/' + repository + '/';
  const {path, blob, deployed_source, issue, criterion, run, attempt, gitops} = observation.case_record;
  const [stored, staleStored, gitopsAdvance, replay, replayJob] = await Promise.all([
    get(root + 'contents/' + path + '?ref=acceptance-results'),
    get(root + 'contents/' + observation.stale_case.path + '?ref=acceptance-results'),
    get(root + 'compare/' + observation.stale_case.gitops + '...' + gitops + '?per_page=1'),
    get(root + 'actions/runs/' + observation.duplicate.run + '/attempts/' + observation.duplicate.attempt),
    get(root + 'actions/jobs/' + observation.duplicate.job),
  ]);
  const staleRecord = readPinnedStoreRecord(staleStored, observation.stale_case.path, observation.stale_case.blob);
  const record = readPinnedStoreRecord(stored, path, blob);
  assert.equal(staleRecord.result, 'Pass');
  assert.equal(staleRecord.runtime_profile, 'remote-staging');
  assert.equal(staleRecord.issue, issue);
  assert.equal(staleRecord.criterion, criterion);
  assert.equal(staleRecord.target_sha, deployed_source);
  assert.equal(staleRecord.deployment.gitops_revision, observation.stale_case.gitops);
  assert.ok(Date.parse(staleRecord.finished_at) < Date.parse(record.started_at));
  assert.equal(gitopsAdvance.status, 'ahead');
  assert.equal(gitopsAdvance.merge_base_commit?.sha, observation.stale_case.gitops);
  assert.ok(Array.isArray(gitopsAdvance.files) && gitopsAdvance.files.length < 300);
  assert.deepEqual(gitopsAdvance.files.map(file => file.filename).sort(), [...observation.isolated_files].sort());
  assert.equal(record.kind, 'acceptance_case_result');
  assert.equal(record.runtime_profile, 'remote-staging');
  assert.equal(record.result, 'Pass');
  assert.equal(record.target_sha, deployed_source);
  assert.equal(record.deployment.gitops_revision, gitops);
  assert.equal(record.issue, issue);
  assert.equal(record.criterion, criterion);
  assert.equal(record.run_id, run);
  assert.equal(record.run_attempt, attempt);
  assert.ok(Date.parse(record.started_at) > accepted.writeFinished, 'Case recovery must follow protected deployment');
  assert.equal(record.provenance?.record_path, path);
  assert.equal(record.provenance.verified_source?.source_kind, 'remote-staging-mcp');

  assert.equal(replay.id, recovered.run_id, 'duplicate control must replay the same source event');
  assert.equal(replay.id, observation.duplicate.run);
  assert.equal(replay.run_attempt, observation.duplicate.attempt);
  assert.equal(replay.run_attempt, recovered.run_attempt + 1);
  assert.equal(replay.repository?.full_name, repository);
  assert.equal(replay.head_repository?.full_name, repository);
  assert.equal(replay.head_sha, recovered.workflow_head_sha);
  assert.equal(replay.path, recovered.workflow_path);
  assert.equal(replay.event, 'workflow_run');
  assert.equal(replay.triggering_actor?.id, 26139217);
  assert.equal(replay.status, 'completed');
  assert.equal(replay.conclusion, 'failure');
  assert.equal(replayJob.id, observation.duplicate.job);
  assert.equal(replayJob.name, recovered.job_name);
  assert.equal(replayJob.run_id, replay.id);
  assert.equal(replayJob.run_attempt, replay.run_attempt);
  assert.equal(replayJob.head_sha, replay.head_sha);
  assert.equal(replayJob.conclusion, 'failure');
  const denied = only(replayJob.steps.filter(step =>
    step.name === 'Authenticate exact source Run and prepare Case event'), 'duplicate Case intake guard');
  assert.equal(denied.conclusion, 'failure');
  for (const name of ['Mint scoped App token for orphan Run Store updates',
    'Append compact immutable records and SHA indexes', 'Project only currently eligible results']) {
    assert.equal(only(replayJob.steps.filter(step => step.name === name), name).conclusion, 'skipped');
  }
  const log = await getText(root + 'actions/jobs/' + replayJob.id + '/logs', 512 * 1024);
  assert.equal(log.split(/\r?\n/).filter(line => line.includes('Case criterion is already decided')).length, 1);
  return {target_sha: sha, stale_writer_run: failed.run.id, accepted_writer_run: accepted.run.id,
    rollout_revision: revision, rollout_source: source, pending_run: pending.run_id,
    stale_case_run: stale.run_id, stale_case_blob: observation.stale_case.blob,
    recovery_run: recovered.run_id, case_record: path, case_record_blob: blob,
    duplicate_run: replay.id, duplicate_attempt: replay.run_attempt};
}
