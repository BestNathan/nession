'use strict';
// #5029 SC-03: shared staging deploys a verified main snapshot with preserved
// identity, while an owned development slot stays pinned to a different
// authorized SHA; the production release policy stays versioned.
//
// This is a `when: deployed, environment: staging` Case: the trusted runner
// supplies the authenticated `staging` deployment binding as
// NESSION_DEPLOYMENT_SNAPSHOT. The independent slot witness is not baked into
// the Case: it is discovered at run time from the public, protected,
// append-only `acceptance-results` store and re-validated by the exact target
// tree's own deployment-record owner. Coexistence is then proven at one
// actual GitOps revision: both environment overlays, read at that revision,
// must pin their respective authenticated image identities, and those
// identities must differ. When the binding or the slot constants are missing
// the Case reports Pending.
const assert = require('node:assert/strict');

const { read, targetSha } = require('../../../shared/mcp-cases.cjs');
const {
  api, storeJson, assertDeploymentRecord, runReadback, emitPending, SHA, EXECUTION,
} = require('../../../shared/single-trunk-readback.cjs');

const DIGEST = /^sha256:[a-f0-9]{64}$/;
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const SNAPSHOT_TAG = (role) =>
  new RegExp('^' + role + '-snapshot-([a-f0-9]{40})-([a-f0-9]{64})$');
const SLOT_ENVIRONMENT = 'staging-01';
const SLOT_OVERLAY = 'environments/staging-01/shared-rwx/kustomization.yaml';
// The shared staging record's authenticated role contract keeps the core
// roles and mcp in two overlays; both are verified at the coexistence revision.
const STAGING_OVERLAYS = Object.freeze([
  { path: 'environments/staging/nession/kustomization.yaml',
    roles: ['agent', 'server', 'ui'], nameSuffix: '-staging' },
  { path: 'environments/staging/mcp/kustomization.yaml', roles: ['mcp'] },
]);

// Completed shape (filled after the shared staging snapshot deployment and the
// independent slot deployment):
// {
//   status: 'complete',
//   issue_number, allocation_id, source_sha,
// }
// The store revision, index path and record path are discovered at run time;
// the allocation identity and the pinned slot SHA are the durable constants.
const SLOT = Object.freeze({
  status: 'complete',
  issue_number: 5317,
  allocation_id: 'd33cb977-a4c7-477f-bea9-40f4bd9800b2',
  source_sha: 'c10dff807e49196eb0541946ef1ae498cce4b74e',
});

function completedSlot(slot) {
  assert.equal(slot.status, 'complete', slot.reason || 'the slot witness is incomplete');
  assert.ok(Number.isSafeInteger(slot.issue_number) && slot.issue_number > 0,
    'slot Issue is invalid');
  assert.match(String(slot.allocation_id || ''), UUID, 'slot allocation is invalid');
  assert.match(String(slot.source_sha || ''), SHA, 'slot source SHA is invalid');
  return slot;
}

function verifyBinding(snapshot, target, evidence) {
  assert.equal(snapshot.environment_id, 'staging',
    'the deployed binding is not the shared staging environment');
  assert.equal(snapshot.deployed_source_sha, target,
    'shared staging does not deploy the exact target main SHA');
  assert.match(String(snapshot.gitops_revision || ''), SHA);
  assert.match(String(snapshot.attestation_execution_id || ''), EXECUTION);
  assert.ok(Array.isArray(snapshot.roles));
  for (const role of ['agent', 'server', 'ui']) {
    assert.ok(snapshot.roles.includes(role), 'shared staging binding lacks role ' + role);
  }
  for (const role of snapshot.roles) {
    assert.match(String(snapshot.image_digests?.[role] || ''), DIGEST,
      'shared staging role ' + role + ' has no immutable digest');
  }
  const producer = snapshot.producer;
  assert.equal(producer?.kind, 'nession_snapshot_build_source',
    'shared staging did not deploy a verified snapshot build');
  assert.equal(producer.source_sha, target,
    'snapshot producer source is not the exact target main SHA');
  assert.equal(producer.head_branch, 'main',
    'shared staging snapshot was not built from main');
  assert.match(String(producer.head_sha || ''), SHA);
  assert.match(String(producer.artifact_digest || ''), DIGEST);
  assert.match(String(producer.build_config_digest || ''), DIGEST);
  assert.ok(Number.isSafeInteger(producer.artifact_id) && producer.artifact_id > 0);
  assert.ok(Number.isSafeInteger(producer.run_id) && producer.run_id > 0);
  assert.ok(Number.isSafeInteger(producer.run_attempt) && producer.run_attempt > 0);
  assert.ok(snapshot.remote_samples >= 2,
    'shared staging has fewer than two trusted readiness observations');
  assert.deepEqual(snapshot.observed_workloads.map((workload) => workload.role).sort(),
    snapshot.roles.slice().sort(), 'shared staging workloads do not match its roles');
  for (const workload of snapshot.observed_workloads) {
    assert.equal(workload.ready, true, workload.role + ' is not ready on shared staging');
    assert.ok(Number.isSafeInteger(workload.generation) && workload.generation > 0);
    assert.equal(workload.observed_generation, workload.generation,
      workload.role + ' generation is stale');
    assert.match(String(workload.digest || ''), DIGEST);
    assert.equal(workload.digest, snapshot.image_digests[workload.role],
      workload.role + ' running digest differs from the pinned digest');
    evidence.push({
      type: 'runtime',
      value: 'shared staging ' + workload.role + ' ready at ' +
        snapshot.image_digests[workload.role],
    });
  }
  evidence.push({
    type: 'runtime',
    value: 'shared staging GitOps ' + snapshot.gitops_revision + ' attestation ' +
      snapshot.attestation_execution_id + '; snapshot build ' + producer.run_id +
      '/' + producer.run_attempt + ' artifact ' + producer.artifact_id +
      ' from main ' + producer.head_sha,
  });
}

// Parse only the top-level scalar keys and the `images:` list of a GitOps
// kustomization. The overlays keep every image entry on the simple
// digest/name/newName/newTag shape, so a tolerant line parser is enough and
// avoids depending on a YAML runtime inside the Case sandbox.
function parseKustomization(text, source) {
  const lines = String(text).split('\n');
  const scalar = (name) => {
    const line = lines.find((item) => new RegExp('^' + name + ':\\s*\\S').test(item));
    return line ? new RegExp('^' + name + ':\\s*(\\S+)\\s*$').exec(line)?.[1] : undefined;
  };
  const images = [];
  let inImages = false;
  let current;
  for (const line of lines) {
    if (/^images:\s*$/.test(line)) {
      inImages = true;
      current = undefined;
      continue;
    }
    if (!inImages) continue;
    if (/^[A-Za-z#]/.test(line)) {
      inImages = false;
      continue;
    }
    const item = /^-\s+([A-Za-z]+):\s*(.+?)\s*$/.exec(line);
    if (item) {
      current = { [item[1]]: item[2] };
      images.push(current);
      continue;
    }
    const field = /^\s+([A-Za-z]+):\s*(.+?)\s*$/.exec(line);
    if (field && current) current[field[1]] = field[2];
  }
  assert.ok(images.length, 'no images are defined in ' + source);
  return { namespace: scalar('namespace'), nameSuffix: scalar('nameSuffix'), images };
}

function imageForRole(kustomization, role, label) {
  const matches = kustomization.images.filter((image) =>
    String(image.name || '').endsWith('-' + role));
  assert.equal(matches.length, 1,
    label + ' must define exactly one image for role ' + role);
  const image = matches[0];
  assert.match(String(image.digest || ''), DIGEST,
    label + ' role ' + role + ' has no immutable digest');
  const match = SNAPSHOT_TAG(role).exec(String(image.newTag || ''));
  assert.ok(match, label + ' role ' + role + ' is not a pinned snapshot tag');
  return { image, tagSource: match[1], tagBuild: match[2] };
}

async function readGitopsFile(revision, file, options = {}) {
  assert.match(revision, SHA, 'the GitOps revision must be an exact SHA');
  const readApi = options.api ?? api;
  const response = await readApi('contents/' + file + '?ref=' + revision);
  assert.equal(response?.encoding, 'base64',
    'GitOps file ' + file + ' is not returned as a regular file');
  return Buffer.from(String(response.content || ''), 'base64').toString('utf8');
}

// Shared staging deploys one verified snapshot: every role tag embeds the
// producer's source and build identity. Per-role component builds are a slot
// contract, verified against the slot record below.
function expectedSnapshotIdentity(snapshot, role) {
  const source = snapshot.producer.source_sha;
  const build = String(snapshot.producer.build_config_digest);
  assert.match(String(source || ''), SHA, 'snapshot role ' + role + ' has no source SHA');
  assert.match(build, DIGEST, 'snapshot role ' + role + ' has no build digest');
  return { source, build: build.replace(/^sha256:/, '') };
}

async function verifyStagingOverlay(snapshot, target, revision, evidence, options = {}) {
  let covered = 0;
  for (const overlay of STAGING_OVERLAYS) {
    const roles = overlay.roles.filter((role) => snapshot.roles.includes(role));
    if (!roles.length) continue;
    const text = await readGitopsFile(revision, overlay.path, options);
    const kustomization = parseKustomization(text, overlay.path);
    assert.equal(kustomization.namespace, 'nession',
      overlay.path + ' uses a different namespace');
    if (overlay.nameSuffix) {
      assert.equal(kustomization.nameSuffix, overlay.nameSuffix,
        overlay.path + ' uses a different name suffix');
    }
    for (const role of roles) {
      const { image, tagSource, tagBuild } = imageForRole(kustomization, role, overlay.path);
      const expected = expectedSnapshotIdentity(snapshot, role);
      assert.equal(tagSource, expected.source,
        overlay.path + ' role ' + role + ' pins a different snapshot source');
      assert.equal(tagBuild, expected.build,
        overlay.path + ' role ' + role + ' pins a different snapshot build');
      assert.equal(image.digest, snapshot.image_digests[role],
        overlay.path + ' role ' + role + ' digest differs from the attested digest');
      covered += 1;
    }
  }
  assert.equal(covered, snapshot.roles.length,
    'shared staging roles are not fully covered by its GitOps overlays');
  evidence.push({
    type: 'runtime',
    value: 'shared staging GitOps ' + revision + ' pins the target snapshot ' +
      target + ' for ' + snapshot.roles.join(','),
  });
}

async function verifySlotOverlay(slot, revision, evidence, options = {}) {
  const item = slot.stored.item;
  const contract = item.role_contract;
  assert.ok(contract && Array.isArray(contract.roles) && contract.roles.length > 0,
    'the slot record has no authenticated role contract');
  assert.ok(Array.isArray(contract.overlays) && contract.overlays.includes(SLOT_OVERLAY),
    'the slot record does not own the staging-01 overlay');
  const text = await readGitopsFile(revision, SLOT_OVERLAY, options);
  const kustomization = parseKustomization(text, SLOT_OVERLAY);
  assert.equal(kustomization.namespace, 'nession', SLOT_OVERLAY + ' uses a different namespace');
  assert.equal(kustomization.nameSuffix, '-staging-01-isolated',
    SLOT_OVERLAY + ' does not isolate the owned slot');
  for (const role of contract.roles) {
    const image = (item.images || []).find((entry) => entry.role === role);
    assert.ok(image, 'the slot record has no authenticated ' + role + ' image');
    const pinned = image.pinned_digest ?? image.digest;
    assert.match(String(pinned || ''), DIGEST,
      'the slot record has no pinned ' + role + ' digest');
    const component = (item.components || []).find((entry) => entry.role === role);
    const expectedSource = component?.source_sha ?? item.source_sha;
    const { image: entry, tagSource } = imageForRole(kustomization, role, SLOT_OVERLAY);
    assert.match(String(expectedSource || ''), SHA,
      'the slot record has no ' + role + ' source SHA');
    assert.equal(tagSource, expectedSource,
      SLOT_OVERLAY + ' role ' + role + ' pins a different source than its record');
    assert.equal(entry.newTag, image.tag,
      SLOT_OVERLAY + ' role ' + role + ' tag differs from its record');
    assert.equal(entry.digest, pinned,
      SLOT_OVERLAY + ' role ' + role + ' digest differs from its record');
  }
  evidence.push({
    type: 'runtime',
    value: 'owned slot GitOps ' + revision + ' still pins ' + SLOT_OVERLAY +
      ' to its own authorized snapshot at the same revision as shared staging',
  });
}

// The slot witness is discovered, not baked in: list the public store's index
// for the pinned slot SHA at the current protected revision, keep the records
// that name this Issue and allocation, then let the target tree's deployment
// owner re-authenticate every candidate in full.
async function discoverSlotWitness(options = {}) {
  const slot = completedSlot(options.slot ?? SLOT);
  const readApi = options.api ?? api;
  const readStoreJson = options.storeJson ?? storeJson;
  const authenticate = options.assertDeploymentRecord ?? assertDeploymentRecord;
  const branch = await readApi('branches/acceptance-results');
  assert.equal(branch?.name, 'acceptance-results',
    'the deployment store branch is missing');
  assert.equal(branch?.protected, true,
    'the deployment store branch is not protected');
  const revision = branch?.commit?.sha;
  assert.match(String(revision || ''), SHA,
    'the deployment store revision is invalid');
  const directory = 'indexes/by-sha/' + slot.source_sha + '/deployment';
  const listing = await readApi('contents/' + directory + '?ref=' + revision);
  assert.ok(Array.isArray(listing), 'the deployment index is not a directory');
  const candidates = [];
  for (const entry of listing) {
    const name = String(entry?.name || '');
    if (!new RegExp('^[0-9]+-[0-9]+-' +
      SLOT_ENVIRONMENT.replace(/-/g, '\\-') + '\\.json$').test(name)) continue;
    const indexPath = directory + '/' + name;
    const index = await readStoreJson(revision, indexPath, { allowMissing: true });
    if (!index || index.environment_id !== SLOT_ENVIRONMENT || !index.record) continue;
    const record = await readStoreJson(revision, index.record, { allowMissing: true });
    if (!record) continue;
    if (record.issue_deployment?.issue_number !== slot.issue_number) continue;
    if (record.issue_deployment?.allocation_id !== slot.allocation_id) continue;
    candidates.push({ indexPath, recordPath: index.record });
  }
  assert.ok(candidates.length > 0,
    'no ' + SLOT_ENVIRONMENT + ' deployment record exists for Issue ' +
    slot.issue_number + ' allocation ' + slot.allocation_id);
  const witnesses = [];
  for (const candidate of candidates) {
    const witness = await authenticate({
      revision,
      indexPath: candidate.indexPath,
      recordPath: candidate.recordPath,
      headSha: slot.source_sha,
      issueNumber: slot.issue_number,
      environment: SLOT_ENVIRONMENT,
    });
    assert.equal(witness.stored.item.issue_deployment?.allocation_id,
      slot.allocation_id,
      'an authenticated slot witness names a different allocation');
    witnesses.push({ revision, ...witness });
  }
  // Re-attestations of one deployment agree; a genuine ambiguity fails closed.
  const identities = new Set(witnesses.map((witness) =>
    JSON.stringify(witness.stored.item.images)));
  assert.equal(identities.size, 1,
    'the slot witness is ambiguous across ' + identities.size + ' image identities');
  const ordered = witnesses.slice().sort((a, b) =>
    Date.parse(b.stored.item.observed_at) - Date.parse(a.stored.item.observed_at));
  assert.ok(Number.isFinite(Date.parse(ordered[0].stored.item.observed_at)),
    'the slot witness has no observation time');
  if (ordered.length > 1 &&
      ordered[0].stored.item.observed_at === ordered[1].stored.item.observed_at &&
      ordered[0].stored.item.execution_id !== ordered[1].stored.item.execution_id) {
    throw new Error('the slot witness is ambiguous at one observation time');
  }
  return ordered[0];
}

// An issue-deployment record carries its GitOps revision inside the
// authenticated issue_deployment evidence; the trusted index repeats it.
// Both are authenticated, and a disagreement fails closed.
function gitopsRevisionOf(witness) {
  const item = witness.stored.item;
  const revision = item.issue_deployment?.gitops_revision ?? item.gitops_revision;
  assert.match(String(revision || ''), SHA,
    'the slot witness has no GitOps revision');
  if (witness.index) {
    assert.equal(witness.index.gitops_revision, revision,
      'the slot deployment index and record disagree about their GitOps revision');
  }
  return revision;
}

async function verifySlot(target, evidence, options = {}) {
  const slot = completedSlot(options.slot ?? SLOT);
  assert.notEqual(slot.source_sha, target,
    'the owned slot must stay on a different authorized SHA');
  const witness = await discoverSlotWitness(options);
  const item = witness.stored.item;
  assert.equal(item.source_sha, slot.source_sha,
    'the discovered witness belongs to a different source SHA');
  assert.equal(item.environment_id, SLOT_ENVIRONMENT,
    'the discovered witness belongs to a different environment');
  gitopsRevisionOf(witness);
  assert.match(String(item.execution_id || ''), EXECUTION);
  evidence.push({
    type: 'runtime',
    value: 'independent staging-01 slot Issue ' + slot.issue_number +
      ' allocation ' + slot.allocation_id + ' observed ' + item.observed_at +
      ' on its own authorized SHA ' + slot.source_sha +
      ' (different from shared staging ' + target + ')',
  });
  return witness;
}

// One actual GitOps revision must define both desired states. The overlays are
// read at the descendant of the two authenticated revisions; each must still
// pin its own recorded images there, and the two lanes must differ.
async function verifyCoexistence(snapshot, slot, target, evidence, options = {}) {
  const readApi = options.api ?? api;
  const slotRevision = gitopsRevisionOf(slot);
  const stagingRevision = String(snapshot.gitops_revision || '');
  assert.match(stagingRevision, SHA);
  assert.match(slotRevision, SHA);
  let revision;
  if (stagingRevision === slotRevision) {
    revision = stagingRevision;
  } else {
    const comparison = await readApi(
      'compare/' + stagingRevision + '...' + slotRevision + '?per_page=1');
    const base = comparison?.merge_base_commit?.sha;
    assert.ok(base === stagingRevision || base === slotRevision,
      'shared staging and the owned slot have unrelated GitOps revisions');
    revision = base === stagingRevision ? slotRevision : stagingRevision;
  }
  await verifyStagingOverlay(snapshot, target, revision, evidence, options);
  await verifySlotOverlay(slot, revision, evidence, options);
  const slotImages = new Map((slot.stored.item.images || [])
    .map((image) => [image.role, image.pinned_digest ?? image.digest]));
  const sharedRoles = (slot.stored.item.role_contract?.roles ?? [])
    .filter((role) => snapshot.image_digests?.[role]);
  assert.ok(sharedRoles.length >= 3,
    'the two lanes share fewer than the three core roles');
  for (const role of sharedRoles) {
    assert.notEqual(slotImages.get(role), snapshot.image_digests[role],
      'role ' + role + ' is not pinned to a different snapshot');
  }
  evidence.push({
    type: 'runtime',
    value: 'shared staging and the owned slot coexist at GitOps ' + revision +
      ' with different pinned image digests for ' + sharedRoles.join(','),
  });
  return revision;
}

async function verifyVersionedRelease(target, evidence) {
  const cargo = read('Cargo.toml');
  const section = cargo.split('[workspace.package]')[1] || '';
  const version = /^\s*version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"/m.exec(section)?.[1];
  assert.ok(version, 'workspace package version is missing');
  const web = JSON.parse(read('web/package.json')).version;
  assert.equal(web, version, 'Web package version disagrees with the workspace version');
  const latest = await api('releases/latest');
  assert.equal(latest.tag_name, 'v' + version,
    'the production release tag is not the current versioned release');
  assert.equal(latest.draft, false);
  assert.equal(latest.prerelease, false);
  assert.ok(Number.isFinite(Date.parse(latest.published_at)));
  evidence.push({
    type: 'runtime',
    value: 'production release policy remains versioned: latest ' +
      latest.tag_name + ' at ' + latest.published_at +
      ' for workspace/Web version ' + version,
  });
}

async function main() {
  const target = targetSha();
  const raw = process.env.NESSION_DEPLOYMENT_SNAPSHOT;
  if (!raw) {
    emitPending('Authenticated shared staging deployment binding is missing');
    return;
  }
  if (SLOT.status !== 'complete') {
    emitPending(SLOT.reason || 'The independent slot witness is not complete');
    return;
  }
  await runReadback(async ({ evidence }) => {
    const snapshot = JSON.parse(raw);
    verifyBinding(snapshot, target, evidence);
    const slot = await verifySlot(target, evidence);
    await verifyCoexistence(snapshot, slot, target, evidence);
    await verifyVersionedRelease(target, evidence);
    return 'Shared staging deployed the exact main snapshot with verified identity ' +
      'while the owned development slot stayed pinned independently at one GitOps ' +
      'revision, and the production release remains versioned.';
  });
}

if (require.main === module) {
  main().catch((error) => {
    process.stderr.write(String(error && error.stack ? error.stack : error) + '\n');
    process.exitCode = 1;
  });
}

module.exports = {
  SLOT,
  SLOT_OVERLAY,
  STAGING_OVERLAYS,
  parseKustomization,
  imageForRole,
  completedSlot,
  verifyBinding,
  verifyStagingOverlay,
  verifySlotOverlay,
  gitopsRevisionOf,
  discoverSlotWitness,
  verifySlot,
  verifyCoexistence,
};
