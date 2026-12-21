// Fixed, owner-dispatched shared-staging Chrome release acceptance. Target trees are data.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import {
  CHROME_RELEASE_STAGING_ASSERTION,
  CHROME_INSTALL_STAGING_ASSERTION,
  CHROME_SNAPSHOT_STAGING_ASSERTION,
  CHROME_STAGING_ASSERTIONS,
} from '../../e2e/acceptance/contract/cases.mjs';
import { readStagingMcpCaseBinding } from './staging-mcp-case-binding.mjs';
import { completedStep, only, successfulJob } from './quality-attempt.mjs';
import { validateStoredRecord } from '../deployment-attestation-ingest.mjs';
import { verifyDeployedProof } from '../deployment-binding-lookup.mjs';

export const CHROME_STAGING_PROFILE = 'remote-chrome-staging';
export const CHROME_STAGING_ENVIRONMENT = 'staging';
const repo = '/repos/BestNathan/nession/';
const sha = /^[a-f0-9]{64}$/;
const imgDigest = /^sha256:[a-f0-9]{64}$/;
const uuid = /^[a-f0-9-]{36}$/;
const extId = /^[a-p]{32}$/;
const semver = /^\d+\.\d+\.\d+$/;
const artifactUrl = /^https:\/\/api\.github\.com\/repos\/BestNathan\/nession\/actions\/artifacts\/[1-9]\d*\/zip$/;
const digest = value => createHash('sha256').update(JSON.stringify(value)).digest('hex');

export function verifyChromeStagingObservation(item, entry, expectedOperation = null) {
  const receipt = validateStoredRecord(entry.record);
  verifyDeployedProof(item, [entry]);
  return verifyChromeStagingEvidence(item, entry.path, receipt.item, expectedOperation);
}

function verifyChromeStagingEvidence(item, recordPath, receipt, expectedOperation = null) {
  assert.equal(item.runtime_profile, CHROME_STAGING_PROFILE);
  assert.equal(item.result, 'Pass');
  assert.equal(item.deployment?.environment_id, CHROME_STAGING_ENVIRONMENT);
  const evidence = item.chrome_staging_evidence;
  assert.ok(evidence && typeof evidence === 'object' && !Array.isArray(evidence));
  assert.equal(evidence.deployment_record, recordPath);
  const agent = (receipt.workloads ?? []).find(w => w.role === 'agent');
  assert.ok(agent && agent.ready === true);
  assert.equal(evidence.agent_image_digest, agent.digest);
  assert.match(evidence.agent_image_digest, imgDigest);
  assert.equal(evidence.agent_workload_uid, agent.uid);
  assert.match(evidence.agent_workload_uid, uuid);
  assert.ok(Number.isSafeInteger(evidence.snapshot_run_id) && evidence.snapshot_run_id > 0);
  assert.ok(Number.isSafeInteger(evidence.artifact_id) && evidence.artifact_id > 0);
  assert.match(evidence.artifact_url, artifactUrl);
  assert.ok(evidence.artifact_url.endsWith(`/${evidence.artifact_id}/zip`));
  assert.match(evidence.artifact_envelope_sha256, sha);
  assert.match(evidence.metadata_sha256, sha);
  assert.match(evidence.extension_zip_sha256, sha);
  assert.match(evidence.extension_id, extId);
  assert.match(evidence.extension_version, semver);
  assert.ok(Number.isSafeInteger(evidence.paired_profiles) && evidence.paired_profiles >= 2);
  assert.equal(evidence.consent_verified, true);
  assert.equal(evidence.read_verified, true);
  assert.equal(evidence.revocation_verified, true);
  assert.equal(evidence.fixture_passed, true);
  const op = evidence.operation ?? CHROME_RELEASE_STAGING_ASSERTION;
  assert.ok(CHROME_STAGING_ASSERTIONS.includes(op));
  if (expectedOperation) assert.equal(op, expectedOperation);
  if (op === CHROME_INSTALL_STAGING_ASSERTION) {
    assert.match(evidence.upgrade_metadata_sha256, sha);
    assert.match(evidence.upgrade_extension_zip_sha256, sha);
    assert.match(evidence.upgrade_extension_version, semver);
    assert.notEqual(evidence.upgrade_extension_version, evidence.extension_version);
    assert.match(evidence.agent_version, semver);
    assert.ok(Number.isSafeInteger(evidence.connected_profiles) && evidence.connected_profiles >= 1);
    assert.equal(evidence.upgrade_reload_verified, true);
    assert.equal(evidence.rollback_reload_verified, true);
    assert.equal(evidence.host_status_verified, true);
  } else if (op === CHROME_SNAPSHOT_STAGING_ASSERTION) {
    assert.equal(evidence.spa_heading_verified, true);
    assert.equal(evidence.unicode_rows_verified, true);
    assert.equal(evidence.password_redacted, true);
    assert.equal(evidence.empty_hidden_verified, true);
    assert.equal(evidence.bounded_truncation_verified, true);
    assert.ok(Number.isSafeInteger(evidence.snapshot_text_bytes) && evidence.snapshot_text_bytes > 0);
    assert.match(evidence.snapshot_text_sha256, sha);
    assert.equal(evidence.no_private_user_data, true);
  }
  assert.equal(item.verifiers.length, 1);
  assert.equal(item.verifiers[0].entry, 'assertion.json');
  assert.equal(item.verifiers[0].type, 'protocol');
  assert.equal(item.verifiers[0].result, 'Pass');
  assert.deepEqual(item.verifiers[0].evidence, [{type: 'digest', value: digest(evidence)}]);
  assert.ok(Date.parse(receipt.observed_at) <= Date.parse(item.started_at));
  assert.ok(Date.parse(item.started_at) < Date.parse(item.finished_at));
  return digest(evidence);
}

export async function readChromeStagingDeployment(path, get) {
  assert.match(path ?? '', /^runs\/\d{4}-\d{2}-\d{2}\/\d+-\d+\/deployment\/staging\.json$/);
  const file = await get(repo + 'contents/' + path + '?ref=acceptance-results');
  assert.equal(file.path, path);
  assert.equal(file.encoding, 'base64');
  assert.ok(file.size > 0 && file.size < 65536);
  const bytes = Buffer.from(file.content, 'base64');
  assert.equal(bytes.length, file.size);
  assert.equal(createHash('sha1').update('blob ' + bytes.length + '\0').update(bytes).digest('hex'), file.sha);
  const record = JSON.parse(bytes);
  validateStoredRecord(record);
  return {path, record};
}

export async function verifyChromeStagingRun(item, source, get, {requirePending = false} = {}) {
  assert.equal(source.repository, 'BestNathan/nession');
  assert.equal(source.event, 'workflow_dispatch');
  assert.equal(source.head_branch, 'main');
  const attempt = repo + 'actions/runs/' + item.run_id + '/attempts/' + item.run_attempt;
  const run = await get(attempt);
  const jobs = await get(attempt + '/jobs?per_page=100');
  verifyChromeStagingRunMetadata(item, source, run, jobs);
  const binding = await readStagingMcpCaseBinding({
    locator: `${item.issue}/${item.criterion}`,
    target: item.target_sha,
    runId: item.run_id,
    get,
    requirePending,
    environment: CHROME_STAGING_ENVIRONMENT,
    expectedOperation: CHROME_STAGING_ASSERTIONS,
  });
  assert.equal(binding.case_tree_sha, item.case_tree_sha);
  assert.equal(binding.contract_sha256, item.contract_sha256);
  assert.equal(binding.criterion_text, item.criterion_text);
  const receipt = await readChromeStagingDeployment(item.chrome_staging_evidence.deployment_record, get);
  const observation_digest = verifyChromeStagingObservation(item, receipt, binding.operation);
  const listing = await get(repo + 'actions/runs/' + item.run_id + '/artifacts?per_page=100');
  assert.ok(listing.artifacts.length === listing.total_count && listing.total_count < 100);
  const artifact = only(
    listing.artifacts.filter(x => x.name === `acceptance-case-results-chrome-staging-${item.run_id}-${item.run_attempt}`),
    'Chrome Staging Case artifact',
  );
  assert.ok(Number.isSafeInteger(artifact.id) && artifact.id > 0);
  assert.equal(artifact.expired, false);
  assert.equal(artifact.workflow_run?.id, run.id);
  assert.equal(artifact.workflow_run?.head_sha, run.head_sha);
  assert.match(artifact.digest, imgDigest);
  return {
    ...source,
    source_kind: CHROME_STAGING_PROFILE,
    observation_digest,
    assertion_artifact: {id: artifact.id, digest: artifact.digest, name: artifact.name},
  };
}

function verifyChromeStagingRunMetadata(item, source, run, jobs) {
  assert.equal(run.id, item.run_id);
  assert.equal(run.run_attempt, item.run_attempt);
  assert.equal(run.actor?.id, 26139217);
  assert.equal(run.triggering_actor?.id, 26139217);
  assert.equal(run.head_sha, source.head_sha);
  assert.equal(run.head_branch, 'main');
  assert.equal(run.event, 'workflow_dispatch');
  assert.equal(run.conclusion, 'success');
  assert.ok(jobs.jobs.length === jobs.total_count && jobs.total_count < 100);
  const job = only(jobs.jobs.filter(j => j.name === 'execute-chrome-staging'), 'Chrome Staging Case job');
  successfulJob(job, run);
  const marker = completedStep(job, `Bind Chrome Staging ${item.issue} ${item.criterion} ${item.target_sha} staging`);
  const execution = completedStep(job, 'Execute disposable Chrome release assertion');
  const upload = completedStep(job, 'Upload Chrome Staging Case result');
  assert.ok(marker.number < execution.number && execution.number < upload.number);
}

export function selfTestChromeStagingCase() {
  const uid = n => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
  const recordPath = 'runs/2026-01-01/1-1/deployment/staging.json';
  const agentDigest = 'sha256:' + 'a'.repeat(64);
  const receipt = {
    observed_at: '2026-01-01T00:00:00Z',
    workloads: [{role: 'agent', ready: true, digest: agentDigest, uid: uid(2)}],
  };
  const evidence = {
    deployment_record: recordPath,
    agent_image_digest: agentDigest,
    agent_workload_uid: uid(2),
    snapshot_run_id: 42,
    artifact_id: 99,
    artifact_url: 'https://api.github.com/repos/BestNathan/nession/actions/artifacts/99/zip',
    artifact_envelope_sha256: 'b'.repeat(64),
    metadata_sha256: 'c'.repeat(64),
    extension_zip_sha256: 'd'.repeat(64),
    extension_id: 'ipgmafgobhcfaklcloongomjaclabfcd',
    extension_version: '0.1.0',
    paired_profiles: 2,
    consent_verified: true,
    read_verified: true,
    revocation_verified: true,
    fixture_passed: true,
  };
  const item = {
    run_id: 1, run_attempt: 1, issue: 5552, criterion: 'SC-03', target_sha: 'a'.repeat(40),
    runtime_profile: CHROME_STAGING_PROFILE, result: 'Pass',
    deployment: {environment_id: CHROME_STAGING_ENVIRONMENT},
    started_at: '2026-01-01T00:01:00Z', finished_at: '2026-01-01T00:02:00Z',
    chrome_staging_evidence: evidence,
    verifiers: [{type: 'protocol', entry: 'assertion.json', result: 'Pass', evidence: [{type: 'digest', value: digest(evidence)}]}],
  };
  assert.equal(verifyChromeStagingEvidence(item, recordPath, receipt, CHROME_RELEASE_STAGING_ASSERTION), digest(evidence));
  const installEvidence = {
    ...evidence,
    operation: CHROME_INSTALL_STAGING_ASSERTION,
    upgrade_metadata_sha256: 'e'.repeat(64),
    upgrade_extension_zip_sha256: 'f'.repeat(64),
    upgrade_extension_version: '0.1.1',
    agent_version: '1.5.1',
    connected_profiles: 2,
    upgrade_reload_verified: true,
    rollback_reload_verified: true,
    host_status_verified: true,
  };
  const installItem = {
    ...item,
    issue: 5553,
    chrome_staging_evidence: installEvidence,
    verifiers: [{type: 'protocol', entry: 'assertion.json', result: 'Pass', evidence: [{type: 'digest', value: digest(installEvidence)}]}],
  };
  assert.equal(verifyChromeStagingEvidence(installItem, recordPath, receipt, CHROME_INSTALL_STAGING_ASSERTION), digest(installEvidence));
  for (const mutation of [
    x => x.chrome_staging_evidence.upgrade_extension_version = x.chrome_staging_evidence.extension_version,
    x => x.chrome_staging_evidence.rollback_reload_verified = false,
    x => x.chrome_staging_evidence.host_status_verified = false,
    x => x.chrome_staging_evidence.connected_profiles = 0,
  ]) {
    const bad = structuredClone(installItem);
    mutation(bad);
    bad.verifiers[0].evidence = [{type: 'digest', value: digest(bad.chrome_staging_evidence)}];
    assert.throws(() => verifyChromeStagingEvidence(bad, recordPath, receipt, CHROME_INSTALL_STAGING_ASSERTION));
  }
  const snapshotEvidence = {
    ...evidence,
    operation: CHROME_SNAPSHOT_STAGING_ASSERTION,
    spa_heading_verified: true,
    unicode_rows_verified: true,
    password_redacted: true,
    empty_hidden_verified: true,
    bounded_truncation_verified: true,
    snapshot_text_bytes: 128,
    snapshot_text_sha256: '1'.repeat(64),
    no_private_user_data: true,
  };
  const snapshotItem = {
    ...item,
    issue: 5555,
    chrome_staging_evidence: snapshotEvidence,
    verifiers: [{type: 'protocol', entry: 'assertion.json', result: 'Pass', evidence: [{type: 'digest', value: digest(snapshotEvidence)}]}],
  };
  assert.equal(verifyChromeStagingEvidence(snapshotItem, recordPath, receipt, CHROME_SNAPSHOT_STAGING_ASSERTION), digest(snapshotEvidence));
  for (const mutation of [
    x => x.chrome_staging_evidence.password_redacted = false,
    x => x.chrome_staging_evidence.no_private_user_data = false,
    x => x.chrome_staging_evidence.snapshot_text_bytes = 0,
  ]) {
    const bad = structuredClone(snapshotItem);
    mutation(bad);
    bad.verifiers[0].evidence = [{type: 'digest', value: digest(bad.chrome_staging_evidence)}];
    assert.throws(() => verifyChromeStagingEvidence(bad, recordPath, receipt, CHROME_SNAPSHOT_STAGING_ASSERTION));
  }
  for (const mutation of [
    x => x.deployment.environment_id = 'production',
    x => x.chrome_staging_evidence.agent_image_digest = 'sha256:' + 'f'.repeat(64),
    x => x.chrome_staging_evidence.agent_workload_uid = uid(99),
    x => x.chrome_staging_evidence.artifact_url = 'https://evil.invalid/artifacts/99/zip',
    x => x.chrome_staging_evidence.paired_profiles = 1,
    x => x.chrome_staging_evidence.revocation_verified = false,
    x => x.chrome_staging_evidence.fixture_passed = false,
    x => x.started_at = '2025-12-31T00:00:00Z',
  ]) {
    const bad = structuredClone(item);
    mutation(bad);
    bad.verifiers[0].evidence = [{type: 'digest', value: digest(bad.chrome_staging_evidence)}];
    assert.throws(() => verifyChromeStagingEvidence(bad, recordPath, receipt));
  }
  const source = {head_sha: 'b'.repeat(40)};
  const run = {
    id: 1, run_attempt: 1, head_sha: source.head_sha, head_branch: 'main', event: 'workflow_dispatch',
    conclusion: 'success', actor: {id: 26139217}, triggering_actor: {id: 26139217},
  };
  const job = {
    id: 2, run_id: 1, run_attempt: 1, head_sha: source.head_sha, name: 'execute-chrome-staging',
    status: 'completed', conclusion: 'success',
    steps: [
      `Bind Chrome Staging 5552 SC-03 ${item.target_sha} staging`,
      'Execute disposable Chrome release assertion',
      'Upload Chrome Staging Case result',
    ].map((name, index) => ({name, number: index + 1, status: 'completed', conclusion: 'success'})),
  };
  const jobs = {jobs: [job], total_count: 1};
  verifyChromeStagingRunMetadata(item, source, run, jobs);
  for (const mutate of [
    (r) => r.actor.id = 1,
    (r) => r.triggering_actor.id = 1,
    (r) => r.head_branch = 'staging',
    (_, j) => j.jobs[0].steps[0].name += ' forged',
    (_, j) => j.jobs[0].steps[0].number = 4,
    (_, j) => j.jobs[0].conclusion = 'failure',
  ]) {
    const r = structuredClone(run), j = structuredClone(jobs);
    mutate(r, j);
    assert.throws(() => verifyChromeStagingRunMetadata(item, source, r, j));
  }
}
