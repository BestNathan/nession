#!/usr/bin/env node
// Owner: #2323 SC-10. Compose the trusted lane receipts, Git ancestry and the
// pure admission policy into a scheduled decision. This module never reads a
// cluster or registry; the trusted workflow supplies the store records and an
// exact pinned Main SHA.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';

import { artifactName, GHCR, SNAPSHOT_WORKFLOW, snapshotTag } from './ci/snapshot-provenance.mjs';
import { scheduledDeploymentBinding } from './deployment-binding-lookup.mjs';
import { declaredImage, laneContract, parseEnvironmentContract, snapshotOverlayReference } from './deployment-identity-policy.mjs';
import { lookupIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { config, countAncestry, stagingLaneAdmission } from './e2e-regression-policy.mjs';
import { enrichReceipt } from './deployment-attestation-ingest.mjs';

// Bounded, single-line admission receipt for the trusted Acceptance collector.
// The harness never reads artifacts or step summaries; this line is the lane
// identity (environment, deployed SHA, ahead/behind, due/admit decision) it
// can attest. #2323 SC-02/SC-10/SC-11 need it in ci_evidence.
export const STAGING_LANE_ADMISSION_LOG_PREFIX = 'STAGING_LANE_ADMISSION_V1 ';
const SHA = /^[a-f0-9]{40}$/;
const LANE = /^[a-z][a-z0-9-]{0,62}$/;
const DECISIONS = new Set([
  'ADMIT', 'NOT_DUE', 'SKIPPED_NOT_AHEAD', 'STALE_ATTESTATION',
  'FULL_IN_FLIGHT', 'INDETERMINATE', 'NOT_READY',
]);

// Validate the bounded receipt itself, independently of the plan that built
// it: the Acceptance collector parses this back from a job log.
export function validateAdmissionReceipt(receipt) {
  if (!receipt || typeof receipt !== 'object' || Array.isArray(receipt)) {
    throw new Error('staging lane admission receipt must be an object');
  }
  if (receipt.schema_version !== 1 || receipt.kind !== 'staging_lane_admission_receipt') {
    throw new Error('invalid staging lane admission receipt kind');
  }
  const mainSha = String(receipt.main_sha ?? '');
  if (!SHA.test(mainSha)) throw new Error('admission receipt requires an exact Main SHA');
  const now = String(receipt.now ?? '');
  if (!Number.isFinite(Date.parse(now))) throw new Error('admission receipt requires a valid timestamp');
  if (!Array.isArray(receipt.lanes) || receipt.lanes.length === 0) {
    throw new Error('admission receipt requires at least one lane');
  }
  const seen = new Set();
  const lanes = receipt.lanes.map((lane) => {
    const environment = String(lane?.environment_id ?? '');
    if (!LANE.test(environment) || seen.has(environment)) {
      throw new Error('invalid or duplicate admission lane ' + environment);
    }
    seen.add(environment);
    if (!DECISIONS.has(lane?.decision)) {
      throw new Error('invalid admission decision for ' + environment);
    }
    const deployed = String(lane?.deployed_source_sha ?? '');
    if (!SHA.test(deployed)) {
      throw new Error('admission receipt requires the deployed SHA for ' + environment);
    }
    const entry = {
      environment_id: environment,
      decision: lane.decision,
      deployed_source_sha: deployed,
    };
    if (lane.ahead != null) {
      if (!Number.isSafeInteger(lane.ahead)) throw new Error('invalid ahead count for ' + environment);
      entry.ahead = lane.ahead;
    }
    if (lane.behind != null) {
      if (!Number.isSafeInteger(lane.behind)) throw new Error('invalid behind count for ' + environment);
      entry.behind = lane.behind;
    }
    if (lane.next_due_at != null) {
      if (!Number.isFinite(Date.parse(lane.next_due_at))) {
        throw new Error('invalid next-due timestamp for ' + environment);
      }
      entry.next_due_at = String(lane.next_due_at);
    }
    if (lane.reason != null) {
      const reason = String(lane.reason);
      if (!reason || /[\r\n]/.test(reason)) throw new Error('invalid reason for ' + environment);
      entry.reason = reason;
    }
    return entry;
  });
  const admitted = Array.isArray(receipt.admitted) ? receipt.admitted.map(String) : [];
  if (new Set(admitted).size !== admitted.length ||
      admitted.some((environment) => !seen.has(environment))) {
    throw new Error('admitted lane is missing from the admission receipt');
  }
  return Object.freeze({
    schema_version: 1,
    kind: 'staging_lane_admission_receipt',
    main_sha: mainSha,
    now,
    admitted: Object.freeze(admitted),
    lanes: Object.freeze(lanes),
  });
}

export function admissionReceipt(plan) {
  if (!plan || typeof plan !== 'object' || Array.isArray(plan)) {
    throw new Error('admission plan must be an object');
  }
  const bindings = new Map((plan.bindings ?? []).map((entry) => [entry.environment_id, entry]));
  const lanes = (Array.isArray(plan.lanes) ? plan.lanes : []).map((lane) => ({
    environment_id: lane?.environment_id,
    decision: lane?.decision,
    deployed_source_sha: bindings.get(lane?.environment_id)?.deployed_source_sha,
    ...(Number.isSafeInteger(lane?.ahead) ? { ahead: lane.ahead } : {}),
    ...(Number.isSafeInteger(lane?.behind) ? { behind: lane.behind } : {}),
    ...(lane?.next_due_at != null ? { next_due_at: lane.next_due_at } : {}),
    ...(lane?.reason ? { reason: lane.reason } : {}),
  }));
  return validateAdmissionReceipt({
    schema_version: 1,
    kind: 'staging_lane_admission_receipt',
    main_sha: plan.main_sha,
    now: plan.now,
    admitted: Array.isArray(plan.admitted) ? plan.admitted : [],
    lanes,
  });
}

export function parseAdmissionReceipt(text) {
  const lines = String(text ?? '').split(/\r?\n/)
    .filter((line) => line.includes(STAGING_LANE_ADMISSION_LOG_PREFIX));
  if (lines.length !== 1) throw new Error('missing or ambiguous staging lane admission receipt');
  const line = lines[0];
  const raw = line
    .slice(line.indexOf(STAGING_LANE_ADMISSION_LOG_PREFIX) + STAGING_LANE_ADMISSION_LOG_PREFIX.length)
    .replace(/\u001b\[[0-9;]*m/g, '');
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error('invalid staging lane admission receipt JSON');
  }
  return validateAdmissionReceipt(parsed);
}

export function formatAdmissionReceipt(plan) {
  return STAGING_LANE_ADMISSION_LOG_PREFIX + JSON.stringify(admissionReceipt(plan));
}

function git(exec, args) {
  return exec('git', args, { encoding: 'utf8' });
}

function readSharedDesired(environmentId, gitopsRevision, exec) {
  const contract = laneContract(environmentId);
  if (lookupIssueEnvironmentTopology(environmentId)) {
    throw new Error('Issue allocation topology cannot authorize shared scheduling: ' + environmentId);
  }
  const read = path => git(exec, ['show', gitopsRevision + ':' + path]);
  const coreOverlayText = read(contract.core_overlay);
  const overlay = parseEnvironmentContract({
    coreOverlayPath: contract.core_overlay,
    coreOverlayText,
    supplementalOverlays: contract.supplemental.map(({ role, kustomization, deployment }) => ({
      role, kustomizationPath: kustomization, kustomizationText: read(kustomization),
      deploymentPath: deployment, deploymentText: read(deployment),
    })),
  });
  const snapshot = snapshotOverlayReference(overlay, coreOverlayText);
  if (snapshot) return { overlay, snapshot, sourceSha: snapshot.source_sha };

  // Legacy deployments use role-prefixed Git tags. Resolve the Server prefix
  // to a unique commit object; the attestation verifies the remaining roles.
  const prefix = overlay.images.server.tag.match(/^server-([0-9a-f]{7,40})$/)?.[1];
  if (!prefix) throw new Error('legacy Server tag must contain a Git commit prefix');
  const matches = git(exec, ['rev-parse', '--disambiguate=' + prefix]).trim().split(/\s+/);
  const [sourceSha] = matches;
  if (matches.length !== 1 || !SHA.test(sourceSha) || git(exec, ['cat-file', '-t', sourceSha]).trim() !== 'commit') {
    throw new Error('legacy Server commit prefix is not uniquely resolvable');
  }
  return { overlay, snapshot, sourceSha };
}

function sameGitOpsDeployment(binding, desired, gitopsRevision, exec) {
  if (binding.gitops_revision === gitopsRevision) return true;
  // The observed revision must be on the pinned GitOps history. Any later
  // change to a registered overlay requires a new observation, even a revert.
  const history = countAncestry(gitopsRevision, binding.gitops_revision, exec);
  return history.ahead === 0 && !git(exec, [
    'log', '-1', '--full-history', '--format=%H', binding.gitops_revision + '..' + gitopsRevision,
    '--', ...desired.overlay.role_contract.overlays,
  ]).trim();
}

export function planLaneAdmission({
  now, mainSha, lanes, records, lastAdmitted = {}, inFlight = {},
  gitopsRevision, cfg = config(process.env), exec = execFileSync,
}) {
  if (!Array.isArray(lanes) || lanes.length === 0) throw new Error('at least one lane is required');
  if (!SHA.test(gitopsRevision ?? '')) throw new Error('an exact GitOps revision is required');
  const laneEntries = [];
  const ancestry = {};
  for (const environmentId of lanes) {
    const desired = readSharedDesired(environmentId, gitopsRevision, exec);
    const binding = scheduledDeploymentBinding({ ...desired, records });
    laneEntries.push({
      environment_id: environmentId,
      deployed_source_sha: binding.source_sha,
      attested: true,
      desired_sha: desired.sourceSha,
      matches_desired: binding.matches && sameGitOpsDeployment(binding, desired, gitopsRevision, exec),
    });
    ancestry[environmentId] = countAncestry(mainSha, binding.source_sha, exec);
  }
  const admission = stagingLaneAdmission({
    now, mainSha, lanes: laneEntries, cfg, lastAdmitted, inFlight, ancestry,
  });
  const admittedAt = { ...lastAdmitted };
  for (const lane of admission.lanes) {
    if (lane.decision === 'ADMIT') admittedAt[lane.environment_id] = admission.now;
  }
  const admittedShas = {};
  for (const lane of admission.lanes) {
    if (lane.decision !== 'ADMIT') continue;
    admittedShas[lane.environment_id] = laneEntries
      .find((entry) => entry.environment_id === lane.environment_id).deployed_source_sha;
  }
  return {
    ...admission,
    bindings: laneEntries,
    admitted_shas: admittedShas,
    admitted_at: admittedAt,
  };
}

function selfTest() {
  const main = 'c'.repeat(40);
  const stagingSha = 'a'.repeat(40);
  const gitopsRevision = 'f'.repeat(40);
  const { core_overlay: corePath, supplemental: [mcp] } = laneContract('staging');
  const roles = ['agent', 'server', 'ui', 'mcp'];
  const digest = character => 'sha256:' + character.repeat(64);
  const snapshot = {
    schema_version: 1, kind: 'nession_snapshot_build_source', repository: 'BestNathan/nession',
    head_sha: stagingSha, source_sha: stagingSha, build_config_digest: digest('4'),
    run_id: 900, run_attempt: 1, workflow_id: 9, event: 'workflow_dispatch', head_branch: 'main',
    path: SNAPSHOT_WORKFLOW, artifact_id: 901, artifact_digest: digest('e'), provenance_sha256: 'f'.repeat(64),
  };
  snapshot.artifact_name = artifactName(snapshot);
  const legacy = {
    schema_version: 1, kind: 'nession_staging_build_source', repository: 'BestNathan/nession',
    run_id: 900, run_attempt: 1, workflow_id: 9, event: 'push', head_branch: 'staging', head_sha: stagingSha,
    path: '.github/workflows/release-staging.yml', artifact_id: 901,
    artifact_name: 'nession-build-provenance', artifact_digest: digest('e'), provenance_sha256: 'f'.repeat(64),
  };
  function makeFixture(build) {
    const pinned = build.kind === snapshot.kind;
    const images = roles.map((role, index) => ({
      role, repository: GHCR, declared_repository: GHCR,
      tag: pinned ? snapshotTag(role, build) : role + '-' + stagingSha.slice(0, 7),
      digest: digest(String(index + 1)),
      ...(pinned ? { pinned_digest: digest(String(index + 1)) } : {}),
    }));
    const item = {
      schema_version: 2, kind: 'nession_deployment_attestation', status: 'Attested',
      environment_id: 'staging', namespace: 'nession', cluster_context: 'ci', gitops_revision: gitopsRevision,
      observed_at: '2026-10-25T01:00:00Z', source_sha: stagingSha, build, images,
      role_contract: { schema_version: 1, roles, overlays: [corePath, mcp.kustomization, mcp.deployment] },
      workloads: images.map(image => ({
        role: image.role, name: 'nession-' + image.role + '-staging', namespace: 'nession',
        uid: 'uid-' + image.role, generation: 3, observed_generation: 3, ready: true,
        image: declaredImage({ ...image, digest: image.pinned_digest }),
        image_id: GHCR + '@' + image.digest, declared_repository: GHCR, repository: GHCR, digest: image.digest,
      })),
    };
    const imageYaml = ({ role, tag, pinned_digest }) =>
      '- name: nession-' + role + '\n  newName: ' + GHCR + '\n  newTag: ' + tag + '\n' +
      (pinned_digest ? '  digest: ' + pinned_digest + '\n' : '');
    const files = {
      [corePath]: 'namespace: nession\nnameSuffix: -staging\nimages:\n' + images.slice(0, 3).map(imageYaml).join('') +
        (pinned ? 'commonAnnotations:\n  nession.dev/snapshot-artifact-id: "' + build.artifact_id + '"\n' : ''),
      [mcp.kustomization]: 'namespace: nession\nimages:\n' + imageYaml(images[3]),
      [mcp.deployment]: 'metadata:\n  name: nession-mcp-staging\n  namespace: nession\n',
    };
    return { item, files };
  }
  function store(item, runId = 800) {
    const path = 'runs/2026-10-25/' + runId + '-1/deployment/staging.json';
    return { path, record: enrichReceipt(item, {
      source: { repository: 'BestNathan/nession', run_id: runId, run_attempt: 1,
        workflow_id: 9, event: 'workflow_dispatch', head_sha: main, head_branch: 'main' },
      workflowUrl: 'https://github.com/BestNathan/nession/actions/runs/' + runId, recordPath: path,
    }) };
  }
  const fixture = makeFixture(snapshot);
  const records = [store(fixture.item)];
  function gitFixture({ files = fixture.files, changes = '', ahead = '0', resolved = stagingSha } = {}) {
    return (cmd, args) => {
      assert.equal(cmd, 'git');
      if (args[0] === 'show') {
        const [revision, path] = args[1].split(':');
        assert.equal(revision, gitopsRevision);
        assert.ok(Object.hasOwn(files, path), 'missing GitOps fixture: ' + path);
        return files[path];
      }
      if (args[0] === 'rev-parse') return resolved;
      if (args[0] === 'cat-file') return 'commit\n';
      if (args[0] === 'log') return changes;
      if (args[2] === main + '..' + stagingSha) return ahead;
      if (args[2] === stagingSha + '..' + main) return '8\n';
      if (args[2] === gitopsRevision + '..' + 'b'.repeat(40)) return '0\n';
      if (args[2] === 'b'.repeat(40) + '..' + gitopsRevision) return '1\n';
      throw new Error('unexpected Git arguments ' + args.join(' '));
    };
  }
  const plan = (options = {}) => planLaneAdmission({
    now: '2026-10-25T04:00:00Z', mainSha: main, lanes: ['staging'], records, gitopsRevision,
    cfg: { staging: 2 }, exec: gitFixture(), ...options,
  });
  const decision = plan();
  assert.deepEqual(decision.admitted_shas, { staging: stagingSha });
  assert.equal(decision.admitted_at.staging, '2026-10-25T04:00:00.000Z');
  assert.equal(decision.lanes[0].behind, 8);

  const notDue = plan({ lastAdmitted: { staging: '2026-10-25T03:30:00Z' } });
  assert.deepEqual(notDue.admitted, []);
  assert.equal(notDue.lanes[0].decision, 'NOT_DUE');
  assert.equal(notDue.admitted_at.staging, '2026-10-25T03:30:00Z');

  const changed = files => gitFixture({ files: { ...fixture.files, ...files } });
  const mismatchedPin = changed({ [corePath]: fixture.files[corePath].replace(digest('2'), digest('9')) });
  const wrongArtifact = changed({ [corePath]: fixture.files[corePath].replace('"901"', '"902"') });
  const differentBuild = { ...snapshot, build_config_digest: digest('5') };
  differentBuild.artifact_name = artifactName(differentBuild);
  const rebuilt = makeFixture(differentBuild);
  const laterBuild = store({ ...rebuilt.item, observed_at: '2026-10-25T02:00:00Z' }, 801);
  const wrongWorkload = structuredClone(fixture.item);
  wrongWorkload.workloads[1].name = 'other-server';
  const priorRevision = [store({ ...fixture.item, gitops_revision: 'b'.repeat(40) })];
  for (const options of [
    { exec: mismatchedPin },
    { exec: wrongArtifact },
    { exec: gitFixture({ files: rebuilt.files }) },
    { records: [...records, laterBuild] },
    { records: [store(wrongWorkload)] },
    { records: priorRevision, exec: gitFixture({ changes: gitopsRevision }) },
  ]) {
    const stale = plan(options);
    assert.equal(stale.lanes[0].decision, 'STALE_ATTESTATION');
    assert.deepEqual(stale.admitted_shas, {});
  }
  assert.deepEqual(plan({ records: priorRevision }).admitted_shas, { staging: stagingSha });
  assert.deepEqual(plan({ exec: gitFixture({ ahead: '1' }) }).admitted_shas, {});
  assert.throws(() => plan({ records: [] }), /no deployment attestation exists/);
  const invalid = structuredClone(records);
  invalid[0].record.gitops_revision = 'b'.repeat(40);
  assert.throws(() => plan({ records: invalid }), /stored record/);
  assert.throws(() => plan({ lanes: ['unregistered'] }), /no registered/);
  assert.throws(() => plan({ lanes: ['staging-01'] }), /Issue allocation topology/);
  assert.throws(() => plan({ exec: changed({ [corePath]: fixture.files[corePath].replace('"901"', 'unbound') }) }),
    /requires one snapshot artifact ID/);
  assert.throws(() => plan({ exec: changed({ [mcp.kustomization]: fixture.files[mcp.kustomization]
    .replace('  digest: ' + digest('4'), '') }) }), /does not pin an immutable/);

  const legacyFixture = makeFixture(legacy);
  const legacyRecords = [store(legacyFixture.item)];
  assert.deepEqual(plan({ records: legacyRecords, exec: gitFixture({ files: legacyFixture.files }) }).admitted_shas,
    { staging: stagingSha });
  assert.throws(() => plan({ records: legacyRecords, exec: gitFixture({
    files: legacyFixture.files, resolved: stagingSha + '\n' + 'a'.repeat(39) + 'b',
  }) }), /not uniquely resolvable/);

  // The bounded log receipt carries exactly the lane identity and decision the
  // trusted Acceptance collector attests.
  const receipt = admissionReceipt(decision);
  assert.equal(receipt.schema_version, 1);
  assert.equal(receipt.kind, 'staging_lane_admission_receipt');
  assert.equal(receipt.main_sha, main);
  assert.deepEqual(receipt.admitted, decision.admitted);
  assert.deepEqual(receipt.lanes.map((lane) => lane.environment_id), ['staging']);
  assert.equal(receipt.lanes[0].deployed_source_sha, stagingSha);
  assert.equal(
    formatAdmissionReceipt(decision).startsWith(STAGING_LANE_ADMISSION_LOG_PREFIX), true);
  assert.throws(() => admissionReceipt({ ...decision, main_sha: 'main' }), /exact Main SHA/);
  assert.throws(() => admissionReceipt({ ...decision, lanes: [{ environment_id: 'staging', decision: 'BOGUS' }] }),
    /invalid admission decision/);
  assert.throws(() => admissionReceipt({ ...decision, admitted: ['staging-02'] }),
    /admitted lane is missing/);
  const line = formatAdmissionReceipt(decision);
  assert.deepEqual(parseAdmissionReceipt('step log\n' + line + '\nnext'), receipt);
  assert.deepEqual(parseAdmissionReceipt('\u001b[36;1m' + line + '\u001b[0m'), receipt);
  assert.throws(() => parseAdmissionReceipt('no receipt'), /missing or ambiguous/);
  assert.throws(() => parseAdmissionReceipt(line + '\n' + line), /missing or ambiguous/);
  assert.throws(() => parseAdmissionReceipt(STAGING_LANE_ADMISSION_LOG_PREFIX + '{'),
    /invalid staging lane admission receipt JSON/);
  assert.throws(() => parseAdmissionReceipt(STAGING_LANE_ADMISSION_LOG_PREFIX +
    JSON.stringify({ ...receipt, main_sha: 'main' })), /exact Main SHA/);

  console.log('staging lane scheduler: receipt -> ancestry -> admission fixture passed');
}

function main() {
  if (process.argv[2] === 'self-test') {
    selfTest();
    return;
  }
  if (process.argv[2] === 'plan') {
    const [lanesCsv, mainSha, gitopsRevision, recordsFile, previousFile, output] = process.argv.slice(3);
    if (!lanesCsv || !mainSha || !gitopsRevision || !recordsFile || !output) {
      throw new Error('usage: plan LANES_CSV MAIN_SHA GITOPS_SHA RECORDS_JSON PREVIOUS_JSON OUTPUT_JSON');
    }
    const lanes = lanesCsv.split(',').map((lane) => lane.trim()).filter(Boolean);
    const records = JSON.parse(fs.readFileSync(recordsFile, 'utf8'));
    const previous = previousFile && fs.existsSync(previousFile)
      ? JSON.parse(fs.readFileSync(previousFile, 'utf8'))
      : {};
    const result = planLaneAdmission({
      now: new Date().toISOString(), mainSha, lanes, records,
      lastAdmitted: previous.admitted_at ?? {}, gitopsRevision,
    });
    fs.writeFileSync(output, JSON.stringify(result, null, 2) + '\n');
    process.stdout.write(JSON.stringify({
      admitted: result.admitted,
      lanes: result.lanes.map((lane) => ({
        environment_id: lane.environment_id,
        decision: lane.decision,
        next_due_at: lane.next_due_at ?? null,
      })),
    }) + '\n');
    process.stdout.write(formatAdmissionReceipt(result) + '\n');
    return;
  }
  throw new Error('usage: self-test | plan LANES_CSV MAIN_SHA GITOPS_SHA RECORDS_JSON PREVIOUS_JSON OUTPUT_JSON');
}

if (process.argv[1]?.endsWith('staging-lane-scheduler.mjs')) {
  try {
    main();
  } catch (error) {
    console.error('staging-lane-scheduler: ' + (error instanceof Error ? error.message : String(error)));
    process.exitCode = 2;
  }
}
