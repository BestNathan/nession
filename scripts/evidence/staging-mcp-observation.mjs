// Independent readback of a fixed Staging MCP assertion. This verifies an
// observation between two trusted workload attestations without Case writes.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';
import { recordPath, sourceRunIdentity, validateStoredRecord } from '../deployment-attestation-ingest.mjs';
import { validateAttestation } from '../deployment-identity-policy.mjs';
import { completedStep, only, successfulJob } from './quality-attempt.mjs';

const repository = 'BestNathan/nession';
const endpoint = '/repos/' + repository + '/';
const roleKey = entry => entry.role;
const number = /^[1-9]\d*$/;
const sha = /^[a-f0-9]{40}$/;
const MAX_WINDOW_MS = 15 * 60 * 1000;

function sha256(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

function time(value) {
  const ms = Date.parse(value);
  assert.ok(Number.isFinite(ms), 'missing evidence timestamp');
  return ms;
}

function workloadIdentity(attestation) {
  return attestation.workloads.map(entry => ({
    role: entry.role, name: entry.name, uid: entry.uid,
    generation: entry.generation, observed_generation: entry.observed_generation,
    image_id: entry.image_id, digest: entry.digest, ready: entry.ready,
  })).sort((left, right) => roleKey(left).localeCompare(roleKey(right)));
}

export function verifyStagingMcpObservation({before, after, runBefore, runAfter, probe, rawBefore, target, expectedCase = null}) {
  assert.match(target, sha);
  assert.equal(before.environment_id, 'staging');
  assert.equal(after.environment_id, before.environment_id);
  assert.equal(before.status, 'Attested');
  assert.equal(after.status, 'Attested');
  assert.equal(before.source_sha, target);
  assert.equal(after.source_sha, target);
  assert.equal(after.gitops_revision, before.gitops_revision);
  assert.equal(after.namespace, before.namespace);
  assert.equal(after.cluster_context, before.cluster_context);
  assert.deepEqual(after.role_contract, before.role_contract);
  assert.deepEqual(after.images, before.images);
  assert.deepEqual(workloadIdentity(after), workloadIdentity(before), 'workload identity changed');
  for (const receipt of [before, after]) {
    assert.equal(receipt.remote_observation?.evaluation, null);
    assert.equal(receipt.remote_observation.samples.length, 2);
  }
  assert.equal(probe.schema_version, 1);
  assert.equal(probe.kind, 'staging_application_preflight');
  assert.equal(probe.environment, 'staging');
  assert.equal(probe.preflight_site, 'staging-mcp');
  assert.equal(probe.run_id, String(runBefore.id));
  assert.equal(probe.run_attempt, String(runBefore.run_attempt));
  assert.equal(probe.source_sha, target);
  assert.equal(probe.gitops_revision, before.gitops_revision);
  assert.equal(probe.prior_attestation_sha256, sha256(rawBefore));
  const mcp = before.workloads.find(entry => entry.role === 'mcp');
  assert.ok(mcp?.ready && mcp.uid === probe.prior_mcp_workload_uid &&
    mcp.image_id === probe.prior_mcp_image_id, 'probe MCP workload is unbound');
  assert.equal(probe.acceptance_verdict, null);
  assert.equal(probe.checks?.authenticated_tools_list, 200);
  assert.equal(probe.checks.expected_read_tool_present, true);
  assert.equal(probe.checks.client_credentials_used, true);
  assert.equal(probe.checks.unauthenticated_tools_list, 401);
  if (expectedCase) {
    assert.deepEqual(probe.case_binding, expectedCase, 'probe Case tree or Issue contract was not verified before execution');
    const demand = probe.deployment_demand;
    if (demand) {
      assert.equal(demand.kind, 'case');
      assert.equal(demand.environment, 'staging');
      assert.equal(demand.issue, expectedCase.issue);
      assert.equal(demand.criterion, expectedCase.criterion);
      assert.equal(demand.target_sha, target);
      assert.equal(demand.case_tree_sha, expectedCase.case_tree_sha);
      assert.equal(demand.contract_sha256, expectedCase.contract_sha256);
      assert.equal(demand.deployment_revision, before.gitops_revision);
      assert.match(demand.key ?? '', /^case:[a-f0-9]{64}$/);
      assert.match(demand.implementing_sha ?? '', sha);
    }
  }

  const first = time(before.remote_observation.samples.at(-1).at);
  const start = time(probe.started_at);
  const end = time(probe.completed_at);
  const last = time(after.observed_at);
  assert.notEqual(runBefore.id, runAfter.id);
  assert.ok(first <= start && start < end && end <= last, 'observations must bracket the probe');
  assert.ok(end <= time(runAfter.created_at) && last - first <= MAX_WINDOW_MS, 'observation window is stale');
  return {
    environment: 'staging', source_sha: target, gitops_revision: before.gitops_revision,
    initial_run: runBefore.id, initial_attempt: runBefore.run_attempt,
    end_run: runAfter.id, end_attempt: runAfter.run_attempt,
    checks: {authenticated_tools_list: 200, expected_read_tool_present: true, unauthenticated_tools_list: 401},
  };
}

function gh(args) {
  return execFileSync('gh', args, {
    encoding: 'utf8', timeout: 30000, maxBuffer: 5 * 1024 * 1024, stdio: ['ignore', 'pipe', 'ignore'],
  });
}
const read = resource => JSON.parse(gh(['api', endpoint + resource]));

function readAttempt(locator) {
  const [id, attempt, extra] = locator?.split('/') ?? [];
  assert.ok(!extra && number.test(id ?? '') && number.test(attempt ?? ''), 'expected exact run/attempt');
  const run = read('actions/runs/' + id + '/attempts/' + attempt);
  const source = sourceRunIdentity({workflow_run: run}, repository);
  assert.equal(String(source.run_id), id);
  assert.equal(String(source.run_attempt), attempt);
  assert.equal(source.run_environment, 'staging');
  assert.equal(run.event, 'workflow_dispatch');
  assert.equal(run.actor?.id, 26139217);
  assert.equal(run.triggering_actor?.id, 26139217);
  const listing = read('actions/runs/' + id + '/artifacts?per_page=100');
  assert.ok(listing.total_count === listing.artifacts.length && listing.total_count < 100);
  return {run, source, listing};
}

function readArtifact(attempt, name, file) {
  const artifact = only(attempt.listing.artifacts.filter(value => value.name === name), 'named workflow artifact');
  assert.ok(Number.isSafeInteger(artifact.id) && artifact.id > 0 && artifact.expired === false);
  assert.equal(artifact.workflow_run?.id, attempt.run.id);
  assert.equal(artifact.workflow_run?.head_sha, attempt.run.head_sha);
  assert.match(artifact.digest ?? '', /^sha256:[a-f0-9]{64}$/);
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-staging-evidence-'));
  try {
    gh(['run', 'download', String(attempt.run.id), '--repo', repository, '--name', name, '--dir', directory]);
    const bytes = fs.readFileSync(path.join(directory, file));
    assert.ok(bytes.length > 0 && bytes.length < 65536, 'unbounded evidence artifact');
    return {artifact, bytes, value: JSON.parse(bytes)};
  } finally {
    fs.rmSync(directory, {recursive: true, force: true});
  }
}

function readIdentity(attempt) {
  const raw = readArtifact(attempt, 'nession-deployment-attestation-staging', 'deployment-attestation.json');
  const path = recordPath(validateAttestation(raw.value), attempt.source);
  const file = read('contents/' + path + '?ref=acceptance-results');
  assert.equal(file.path, path);
  assert.equal(file.encoding, 'base64');
  assert.ok(file.size > 0 && file.size < 65536);
  const item = validateStoredRecord(JSON.parse(Buffer.from(file.content, 'base64')));
  assert.deepEqual(item.source, attempt.source);
  assert.deepEqual(item.item, validateAttestation(raw.value), 'stored deployment differs from its source artifact');
  return {raw, item, path, blob: file.sha};
}

export function readStagingMcpObservation(initial, ending, target, expectedCase = null) {
  const before = readAttempt(initial);
  const after = readAttempt(ending);
  const jobs = read('actions/runs/' + before.run.id + '/attempts/' + before.run.run_attempt + '/jobs?per_page=100');
  assert.ok(jobs.total_count === jobs.jobs.length && jobs.total_count < 100);
  const job = only(jobs.jobs.filter(candidate => candidate.name === 'authenticated-staging-read'), 'trusted MCP read job');
  successfulJob(job, before.run);
  const probeStep = completedStep(job, 'Read the approved Staging MCP catalog');
  if (expectedCase) {
    const bindingStep = completedStep(job, 'Bind the deployed Case to its exact source and Issue contract');
    assert.ok(bindingStep.number < probeStep.number, 'Case contract was checked after credentialed execution');
  }
  const probe = readArtifact(before, 'staging-application-preflight-' + before.run.id + '-' + before.run.run_attempt,
    'staging-application-preflight.json');
  const begin = readIdentity(before);
  const end = readIdentity(after);
  const observation = verifyStagingMcpObservation({before: begin.item.item, after: end.item.item, runBefore: before.run,
    runAfter: after.run, probe: probe.value, rawBefore: begin.raw.bytes, target, expectedCase});
  const demand = expectedCase ? probe.value.deployment_demand : null;
  if (demand) {
    const planned = completedStep(job, 'Verify live demand for the attested Staging Case');
    assert.ok(planned.number < probeStep.number, 'deployment demand was checked after execution');
    assert.equal(demand.attestation, begin.item.execution_id);
  }
  return {...observation, ...(demand ? {deployment_demand: demand} : {}), assertion_artifact: {id: probe.artifact.id, digest: probe.artifact.digest},
    start_record: {path: begin.path, blob: begin.blob}, end_record: {path: end.path, blob: end.blob},
    ...(expectedCase ? {case_binding: expectedCase, started_at: probe.value.started_at,
      completed_at: probe.value.completed_at, source: before.source,
      deployment: {
        environment_id: observation.environment, deployed_source_sha: target,
        gitops_revision: observation.gitops_revision,
        attestation_execution_id: begin.item.execution_id,
        identity_schema: 2, roles: begin.item.item.role_contract.roles,
        image_digests: Object.fromEntries(begin.item.item.images.map(image =>
          [image.role, image.pinned_digest ?? image.digest])),
      },
    } : {})};
}

export function selfTestStagingMcpObservation() {
  const target = 'a'.repeat(40);
  const rawBefore = Buffer.from('fixture');
  const at = '2026-12-17T01:00:00Z';
  const begin = '2026-12-17T01:01:00Z';
  const finish = '2026-12-17T01:01:02Z';
  const observed = '2026-12-17T01:02:00Z';
  const mcp = {role: 'mcp', name: 'mcp', uid: 'workload', generation: 3,
    observed_generation: 3, digest: 'digest', ready: true, image_id: 'image'};
  const before = {environment_id: 'staging', status: 'Attested', source_sha: target,
    gitops_revision: 'b'.repeat(40), namespace: 'nession', cluster_context: 'fixture',
    images: [], workloads: [mcp], remote_observation: {evaluation: null, samples: [{at}, {at}]}};
  const after = {...before, observed_at: observed};
  const runBefore = {id: 1, run_attempt: 1};
  const runAfter = {id: 2, created_at: observed};
  const probe = {schema_version: 1, kind: 'staging_application_preflight',
    environment: 'staging', preflight_site: 'staging-mcp', source_sha: target, gitops_revision: before.gitops_revision,
    run_id: '1', run_attempt: '1', prior_mcp_workload_uid: mcp.uid, prior_mcp_image_id: mcp.image_id,
    prior_attestation_sha256: sha256(rawBefore), started_at: begin, completed_at: finish, acceptance_verdict: null,
    checks: {authenticated_tools_list: 200, unauthenticated_tools_list: 401,
      client_credentials_used: true, expected_read_tool_present: true}};
  const input = {before, after, runBefore, runAfter, probe, rawBefore, target};
  assert.equal(verifyStagingMcpObservation(input).end_run, 2);
  const expectedCase = {issue: 5383, criterion: 'SC-06', target_sha: target,
    case_tree_sha: 'd'.repeat(40), contract_sha256: 'e'.repeat(64), operation: 'mcp-catalog'};
  assert.throws(() => verifyStagingMcpObservation({...input, expectedCase}), /Case tree or Issue contract/);
  assert.throws(() => verifyStagingMcpObservation({...input, expectedCase, probe: {...probe,
    case_binding: {...expectedCase, contract_sha256: 'f'.repeat(64)}}}), /Case tree or Issue contract/);
  assert.equal(verifyStagingMcpObservation({...input, expectedCase,
    probe: {...probe, case_binding: expectedCase}}).end_run, 2);

  assert.throws(() => verifyStagingMcpObservation({...input, after: {...after,
    workloads: [{...mcp, uid: 'replaced'}]}}), /workload identity changed/);
  assert.throws(() => verifyStagingMcpObservation({...input, after: {...after, observed_at: at}}),
    /observations must bracket/);
  assert.throws(() => verifyStagingMcpObservation({...input, probe: {...probe, checks: {
    ...probe.checks, client_credentials_used: false,
  }}}));
  assert.throws(() => verifyStagingMcpObservation({...input, probe: {...probe, run_attempt: '2'}}));
  assert.throws(() => verifyStagingMcpObservation({...input, after: {...after, gitops_revision: 'c'.repeat(40)}}));
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  try {
    console.log(JSON.stringify(readStagingMcpObservation(...process.argv.slice(2))));
  } catch (error) {
    // assertions may carry compared remote data. Keep error output generic.
    console.error('Trusted Staging MCP bracket readback failed: verify exact runs, artifacts, Store records and timing.');
    process.exitCode = 1;
  }
}
