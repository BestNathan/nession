#!/usr/bin/env node
// Owner: #1616 deployment identity, consumed by #2323 lane acceptance and
// Staging Full scheduling. This module is a pure, fail-closed policy: it never
// reads GitOps, a registry or a cluster itself. Callers must supply trusted
// data, and partial/untrusted input must never become an attested identity.
//
// An attestation binds:
//   trusted GitOps overlay (environment id, namespace, workload names, tags)
//   trusted build provenance (full source SHA -> immutable image digests)
//   an observed ready workload (namespace, name, UID, generation, imageID)
// so `source_sha -> image digests -> observed ready workloads` is one chain.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { artifactName, buildIdentity, GHCR, SNAPSHOT_WORKFLOW, snapshotTag, validateManifest } from './ci/snapshot-provenance.mjs';
import { lookupIssueEnvironmentTopology, requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { ISSUE_ALLOCATION_ID, validateIssueDeploymentEvidence } from './issue-environment-contract.mjs';
import { validateFirstPartyDispatchSource } from './deployment-identity-dispatch.mjs';

const SHA = /^[0-9a-f]{40}$/;
const DIGEST = /^sha256:[0-9a-f]{64}$/;
const ENVIRONMENT = /^[a-z][a-z0-9-]{0,62}$/;
const TAG = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const REPOSITORY = /^[a-z0-9.-]+(\/[a-z0-9._-]+)+$/;
// The historical core overlay owns Server/Agent/UI. Staging additionally
// deploys a separately registered MCP overlay (see LANE_CONTRACTS), so a
// published four-image family is not by itself proof of four live workloads.
// The repository currently registers only local-stack Case execution. Workload
// identity and readiness cannot authorize deployed application acceptance.
export function deployedApplicationCaseBlocker(environment) {
  return environment
    ? 'deployed Case requires an authorized remote application runtime; current Case execution is local'
    : null;
}

export const CORE_ROLES = Object.freeze(['agent', 'server', 'ui']);
export const STAGING_ROLES = Object.freeze([...CORE_ROLES, 'mcp']);
// Legacy name retained for historical three-role consumers.
export const ROLES = CORE_ROLES;
export const PUBLISHED_ROLES = STAGING_ROLES;
export const ROLE_CONTRACT_VERSION = 1;
// Reviewed environment -> required workload roles and trusted GitOps overlay
// paths. A lane that is not registered here cannot mint a versioned role
// contract; missing/additional roles fail closed instead of being guessed.
export const LANE_CONTRACTS = Object.freeze({
  staging: Object.freeze({
    required_roles: STAGING_ROLES,
    core_overlay: 'environments/staging/nession/kustomization.yaml',
    supplemental: Object.freeze([Object.freeze({
      role: 'mcp',
      kustomization: 'environments/staging/mcp/kustomization.yaml',
      deployment: 'environments/staging/mcp/deployment.yaml',
    })]),
  }),
  'staging-01': Object.freeze({
    required_roles: CORE_ROLES,
    core_overlay: 'environments/staging-01/nession/kustomization.yaml',
    historical_snapshot_route: Object.freeze({
      overlay_path: 'environments/staging-01/isolated/kustomization.yaml',
      namespace: 'nession-staging-01',
      name_suffix: '-staging-01',
      env_label: 'staging-01',
    }),
    supplemental: Object.freeze([]),
  }),
});
export const OVERLAY_PATH = /^environments\/([a-z][a-z0-9-]{0,62})\/(nession|isolated|shared-rwx)\/kustomization\.yaml$/;
const MCP_OVERLAY_PATH = /^environments\/([a-z][a-z0-9-]{0,62})\/mcp\/kustomization\.yaml$/;
const MCP_DEPLOYMENT_PATH = /^environments\/([a-z][a-z0-9-]{0,62})\/mcp\/deployment\.yaml$/;
const WORKLOAD_NAME = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;

function fail(message) {
  throw new Error(message);
}

function singleLine(value, label) {
  const text = String(value ?? '').trim();
  if (!text || /[\r\n]/.test(text)) fail(label + ' must be a non-empty single line');
  return text;
}

function role(value, label) {
  const text = String(value ?? '');
  if (!PUBLISHED_ROLES.includes(text)) fail(label + ' is not an approved workload role');
  return text;
}

// The registered lane contract is the only source of a lane's required roles
// and supplemental overlay paths. Callers cannot widen a lane by supplying an
// extra workload role.
export function isIssueOnlyDeploymentIdentityEnvironment(environmentId) {
  return !Object.hasOwn(LANE_CONTRACTS, environmentId) && Boolean(lookupIssueEnvironmentTopology(environmentId));
}

export function isDeploymentIdentityEnvironment(environmentId) {
  return typeof environmentId === 'string' && (Object.hasOwn(LANE_CONTRACTS, environmentId) ||
    isIssueOnlyDeploymentIdentityEnvironment(environmentId));
}

export function laneContract(environmentId) {
  const id = String(environmentId ?? '');
  if (!ENVIRONMENT.test(id)) fail('environment id is invalid');
  if (Object.hasOwn(LANE_CONTRACTS, id)) return LANE_CONTRACTS[id];
  const topology = lookupIssueEnvironmentTopology(id);
  if (!topology) fail('environment ' + id + ' has no registered deployment identity role contract');
  return { required_roles: CORE_ROLES, core_overlay: topology.overlay_path, supplemental: [] };
}

export function requiredRolesForEnvironment(environmentId) {
  return [...laneContract(environmentId).required_roles];
}

export function issueEnvironmentOverlayPath(environmentId) {
  return requireIssueEnvironmentTopology(environmentId).overlay_path;
}

export function snapshotEnvironmentOverlayPath(environmentId, approvedLane) {
  if (environmentId === 'staging') return laneContract(environmentId).core_overlay;
  if (environmentId !== 'staging-01') fail('snapshot deployment lane is not registered for manual use');
  if (approvedLane !== 'staging-01') fail('snapshot requires an approved isolated staging-01 lane');
  return issueEnvironmentOverlayPath(environmentId);
}

export function deploymentIdentityRoute({
  ENVIRONMENT: environmentId, EXPECTED_GITOPS: revision = '', SNAPSHOT_ISOLATED_LANE: approvedLane,
  NESSION_ISSUE_ENVIRONMENT_POOL: pool, ISSUE_NUMBER: issue, SOURCE_COMMENT_ID: comment,
  ISSUE_ENV_PUBLISHER: publisher, ALLOCATION_ID: allocation, GITHUB_EVENT_NAME: event,
  GITHUB_RUN_ATTEMPT: attempt, GITHUB_ACTOR_ID: actorId, GITHUB_ACTOR: actor,
  GITHUB_TRIGGERING_ACTOR: triggeringActor,
  PROVENANCE_RUN_ID: provenanceRunId = '', PROVENANCE_RUN_ATTEMPT: provenanceRunAttempt = '',
  DISPATCH_PROVENANCE: dispatchProvenance = '', GITHUB_RUN_ID: runId = '',
  GITHUB_SHA: headSha = '',
}) {
  if (revision && !SHA.test(revision)) fail('Identity requires an exact GitOps revision');
  const positiveRun = /^[1-9][0-9]{0,15}$/;
  if (provenanceRunId || provenanceRunAttempt || dispatchProvenance) {
    if (issue || comment || publisher || allocation) {
      fail('first-party dispatch provenance cannot authorize Issue deployments');
    }
    if (environmentId !== 'staging') {
      fail('first-party dispatch provenance is limited to shared staging');
    }
    if (!revision) fail('first-party dispatch requires an exact GitOps revision');
    if (event !== 'workflow_dispatch' || attempt !== '1' || actorId !== '41898282' ||
        actor !== 'github-actions[bot]' || triggeringActor !== actor) {
      fail('untrusted first-party Identity dispatch');
    }
    if (!positiveRun.test(provenanceRunId ?? '') ||
        !positiveRun.test(provenanceRunAttempt ?? '') ||
        !positiveRun.test(runId ?? '') || !SHA.test(headSha ?? '')) {
      fail('first-party dispatch requires exact source and caller run identity');
    }
    let verified;
    try {
      verified = JSON.parse(dispatchProvenance);
    } catch {
      fail('verified first-party dispatch provenance is invalid');
    }
    validateFirstPartyDispatchSource(verified, {
      callerRunId: Number(runId),
      callerRunAttempt: Number(attempt),
      callerHeadSha: headSha,
      sourceRunId: Number(provenanceRunId),
      sourceRunAttempt: Number(provenanceRunAttempt),
    });
    return {
      mode: 'first-party-snapshot',
      overlay_path: snapshotEnvironmentOverlayPath(environmentId, ''),
    };
  }
  if (issue || comment || publisher || allocation) {
    const positiveId = /^[1-9][0-9]{0,15}$/;
    const developerPublisher = /^[1-9][0-9]{0,15}:[1-9][0-9]{0,15}$/;
    if (!revision || approvedLane !== 'staging-01' || pool !== 'enabled' ||
        event !== 'workflow_dispatch' || attempt !== '1' || actorId !== '41898282' ||
        actor !== 'github-actions[bot]' || triggeringActor !== actor ||
        !positiveId.test(issue ?? '') || !ISSUE_ALLOCATION_ID.test(allocation ?? '') ||
        (publisher ? comment || !developerPublisher.test(publisher) : !positiveId.test(comment ?? ''))) {
      fail('untrusted Issue Identity dispatch');
    }
    return { mode: 'issue', overlay_path: issueEnvironmentOverlayPath(environmentId) };
  }
  if (!Object.hasOwn(LANE_CONTRACTS, environmentId)) fail('environment is not approved for non-Issue Identity');
  if (event === 'workflow_dispatch' &&
      (actorId === '41898282' || actor === 'github-actions[bot]' ||
       triggeringActor === 'github-actions[bot]')) {
    fail('automated Identity dispatch requires authenticated first-party provenance');
  }
  if (environmentId === 'staging-01' && revision && approvedLane === 'staging-01') {
    if (triggeringActor !== 'BestNathan') fail('manual snapshots require the owner');
    return { mode: 'manual-snapshot', overlay_path: snapshotEnvironmentOverlayPath(environmentId, approvedLane) };
  }
  return { mode: 'legacy', overlay_path: laneContract(environmentId).core_overlay };
}

function registeredSnapshotRoute(environmentId, path) {
  const historical = Object.hasOwn(LANE_CONTRACTS, environmentId)
    ? LANE_CONTRACTS[environmentId].historical_snapshot_route : undefined;
  return [lookupIssueEnvironmentTopology(environmentId), historical]
    .find(route => route?.overlay_path === path);
}

export function environmentOverlayPaths(environmentId) {
  const contract = laneContract(environmentId);
  return [
    contract.core_overlay,
    ...contract.supplemental.flatMap((entry) => [entry.kustomization, entry.deployment]),
  ];
}

export function declaredImage({ repository, tag, digest }) {
  return repository + ':' + tag + (digest ? '@' + digest : '');
}

function declaredDigest(image, roleName) {
  if (image.digest === undefined) return {};
  if (!DIGEST.test(image.digest) || !image.newTag?.startsWith(roleName + '-snapshot-')) {
    fail(roleName + ' overlay digest requires a valid snapshot role tag');
  }
  return { digest: image.digest };
}

export function snapshotOverlayReference(overlay, text) {
  if (!Object.values(overlay.images).some(image => image.digest)) return null;
  const snapshotText = String(text ?? '');
  const artifacts = [...snapshotText.matchAll(/^  nession\.dev\/snapshot-artifact-id: "([1-9][0-9]*)"$/gm)];
  if (artifacts.length !== 1 || !Number.isSafeInteger(Number(artifacts[0][1]))) {
    fail('digest-pinned overlay requires one snapshot artifact ID');
  }
  const defaultArtifact = Number(artifacts[0][1]);
  const roleNames = Object.keys(overlay.images);
  const overrides = new Map();
  for (const match of snapshotText.matchAll(
    /^  nession\.dev\/snapshot-artifact-id-([a-z]+): "([1-9][0-9]*)"$/gm)) {
    const [, roleName, raw] = match;
    if (!roleNames.includes(roleName)) fail('snapshot artifact override names an unknown role');
    if (overrides.has(roleName)) fail(roleName + ' snapshot artifact override is duplicated');
    if (!Number.isSafeInteger(Number(raw))) fail(roleName + ' snapshot artifact override is invalid');
    overrides.set(roleName, Number(raw));
  }
  const updatedAnnotations = [...snapshotText.matchAll(
    /^  nession\.dev\/updated-roles: "?([a-z]+(?:,[a-z]+)*)"?$/gm)];
  if (updatedAnnotations.length > 1) fail('snapshot overlay declares duplicate updated-role annotations');
  // An updated-roles annotation makes the overlay role-selective even when a
  // rollback returns every role to one shared snapshot artifact. The explicit
  // updated/retained selection is what the component receipt must preserve;
  // the artifact groups alone cannot express it.
  const selective = updatedAnnotations.length === 1;
  let updatedRoles = null;
  if (selective) {
    updatedRoles = updatedAnnotations[0][1].split(',');
    if (new Set(updatedRoles).size !== updatedRoles.length ||
        !updatedRoles.every((roleName) => roleNames.includes(roleName))) {
      fail('snapshot updated-role annotation is invalid');
    }
  }
  const matched = new Map(roleNames.map((roleName) => {
    const entry = overlay.images[roleName].tag.slice(roleName.length + 1)
      .match(/^snapshot-([a-f0-9]{40})-([a-f0-9]{64})$/);
    if (!entry) fail(roleName + ' overlay tag is not a snapshot identity');
    if (!overlay.images[roleName].digest || overlay.images[roleName].repository !== GHCR) {
      fail(roleName + ' overlay does not pin an immutable GHCR snapshot digest');
    }
    return [roleName, entry];
  }));
  const references = new Map(roleNames.map((roleName) => [roleName, {
    artifact_id: overrides.get(roleName) ?? defaultArtifact,
    source_sha: matched.get(roleName)[1],
    build_config_digest: 'sha256:' + matched.get(roleName)[2],
  }]));
  const groups = new Map();
  for (const [roleName, reference] of references) {
    const group = groups.get(reference.artifact_id) ?? [];
    group.push(roleName);
    groups.set(reference.artifact_id, group);
  }
  for (const [artifactId, group] of groups) {
    const first = references.get(group[0]);
    if (group.some((roleName) => references.get(roleName).source_sha !== first.source_sha ||
        references.get(roleName).build_config_digest !== first.build_config_digest)) {
      fail('artifact ' + artifactId + ' does not pin one snapshot identity across its roles');
    }
  }
  if (updatedRoles === null) {
    if (overrides.size !== 0) fail('per-role snapshot overrides require an updated-roles annotation');
    updatedRoles = [...roleNames];
  } else {
    if (updatedRoles.length === 0) fail('snapshot updated-role annotation must not be empty');
    if (updatedRoles.some((roleName) => overrides.has(roleName))) {
      fail('updated roles must not declare a per-role snapshot override');
    }
    if (!updatedRoles.every((roleName) => references.get(roleName).artifact_id === defaultArtifact)) {
      fail('updated roles must share the primary snapshot artifact');
    }
    // Every retained role names its own snapshot artifact explicitly. A
    // rollback may legitimately return the updated role to that same
    // authenticated artifact, so the annotation is required but need not
    // differ from the primary; the receipt records each role independently
    // instead of inferring identity from the primary artifact.
    if (!roleNames.every((roleName) => updatedRoles.includes(roleName) || overrides.has(roleName))) {
      fail('retained roles require an explicit snapshot artifact annotation');
    }
    if (!roleNames.some((roleName) => !updatedRoles.includes(roleName))) {
      fail('a role-selective snapshot requires at least one retained role');
    }
  }
  const primary = references.get(updatedRoles[0]);
  return {
    artifact_id: defaultArtifact,
    source_sha: primary.source_sha,
    build_config_digest: primary.build_config_digest,
    updated_roles: [...updatedRoles],
    selective,
    roles: Object.fromEntries(references),
  };
}

// Caller-nominated environment names are never authority. The trusted GitOps
// inventory is the allowlist.
export function resolveEnvironment(requested, trustedEnvironments) {
  const requestedId = String(requested ?? '');
  if (!ENVIRONMENT.test(requestedId)) fail('requested environment id is invalid');
  if (!Array.isArray(trustedEnvironments) || trustedEnvironments.length === 0) {
    fail('trusted environment inventory is required');
  }
  const inventory = new Set();
  for (const entry of trustedEnvironments) {
    if (!ENVIRONMENT.test(String(entry ?? ''))) fail('trusted environment inventory contains an invalid id');
    inventory.add(String(entry));
  }
  if (!inventory.has(requestedId)) {
    fail('environment ' + requestedId + ' is not registered in the trusted GitOps inventory');
  }
  return requestedId;
}

export function environmentOverlayPath(environmentId) {
  const id = String(environmentId ?? '');
  if (!ENVIRONMENT.test(id)) fail('environment id is invalid');
  return 'environments/' + id + '/nession/kustomization.yaml';
}

// The kustomize overlay is a small, trusted file. This intentionally parses
// only the fields identity depends on; it is not a general YAML implementation.
function parseOverlayFields(path, text) {
  const match = String(path ?? '').match(OVERLAY_PATH);
  if (!match) fail('overlay path is not a trusted environment kustomization');
  const environmentId = match[1];
  const snapshotRoute = registeredSnapshotRoute(environmentId, path);
  if (match[2] !== 'nession' && !snapshotRoute) {
    fail('snapshot overlay is not the registered overlay for ' + environmentId);
  }
  const lines = String(text ?? '').replace(/\r\n?/g, '\n').split('\n');
  let namespace = null;
  let nameSuffix = '';
  let envLabel = null;
  const images = [];
  const topologyFields = new Set();
  let section = null;
  let current = null;
  const recordTopologyField = field => {
    if (snapshotRoute && topologyFields.has(field)) fail('duplicate snapshot overlay ' + field);
    topologyFields.add(field);
  };
  for (const raw of lines) {
    if (!raw.trim() || raw.trim().startsWith('#')) continue;
    if (raw.includes('\t')) fail('overlay uses unsupported tab indentation');
    const top = raw.match(/^([A-Za-z][A-Za-z0-9]*):(?:\s*(.*))?$/);
    if (top) {
      section = top[1];
      current = null;
      const value = (top[2] ?? '').trim();
      if (section === 'namespace') {
        recordTopologyField(section);
        namespace = value;
      } else if (section === 'nameSuffix') {
        recordTopologyField(section);
        nameSuffix = value;
      }
      continue;
    }
    if (section === 'commonLabels' || (snapshotRoute && section === 'labels')) {
      const label = raw.match(/^\s+([A-Za-z][A-Za-z0-9/._-]*):\s*(.*)$/);
      if (label && label[1] === 'env') {
        recordTopologyField(label[1]);
        envLabel = label[2].trim();
      }
      continue;
    }
    if (section === 'images') {
      const item = raw.match(/^\s*-\s+([A-Za-z][A-Za-z0-9]*):\s*(.*)$/);
      if (item) {
        current = { [item[1]]: item[2].trim() };
        images.push(current);
        continue;
      }
      const field = raw.match(/^\s+([A-Za-z][A-Za-z0-9]*):\s*(.*)$/);
      if (field && current) {
        if (field[1] === 'name' || field[1] === 'newName' || field[1] === 'newTag' || field[1] === 'digest') {
          current[field[1]] = field[2].trim();
        }
      }
    }
  }
  if (namespace === null || !singleLine(namespace, 'overlay namespace')) {
    fail('overlay must declare a namespace');
  }
  if (nameSuffix && !/^-[a-z0-9-]+$/.test(nameSuffix)) fail('overlay nameSuffix is invalid');
  if (snapshotRoute && (namespace !== snapshotRoute.namespace || nameSuffix !== snapshotRoute.name_suffix ||
      envLabel !== snapshotRoute.env_label)) {
    fail('snapshot overlay does not match its registered namespace, workload suffix and environment label');
  }
  return { environmentId, namespace, nameSuffix, envLabel, images };
}

export function parseEnvironmentOverlay(path, text) {
  const { environmentId, namespace, nameSuffix, envLabel, images } = parseOverlayFields(path, text);
  const byRole = new Map();
  for (const image of images) {
    const base = String(image.name ?? '');
    const suffix = base.slice(base.lastIndexOf('/') + 1);
    const roleName = suffix.replace(/^nession-/, '');
    if (!ROLES.includes(roleName)) continue;
    if (byRole.has(roleName)) fail('overlay declares duplicate ' + roleName + ' image');
    const repository = singleLine(image.newName, roleName + ' overlay repository');
    if (!REPOSITORY.test(repository)) fail(roleName + ' overlay repository is invalid');
    const tag = singleLine(image.newTag, roleName + ' overlay tag');
    if (!TAG.test(tag)) fail(roleName + ' overlay tag is invalid');
    if (!tag.startsWith(roleName + '-')) fail(roleName + ' overlay tag is not role-scoped');
    byRole.set(roleName, { repository, tag, ...declaredDigest(image, roleName) });
  }
  for (const roleName of ROLES) {
    if (!byRole.has(roleName)) fail('overlay is missing the ' + roleName + ' image');
  }
  const expectedWorkloads = {};
  for (const roleName of ROLES) expectedWorkloads[roleName] = 'nession-' + roleName + nameSuffix;
  return {
    environment_id: environmentId,
    namespace,
    name_suffix: nameSuffix,
    env_label: envLabel,
    images: Object.fromEntries(ROLES.map((roleName) => [roleName, byRole.get(roleName)])),
    expected_workloads: expectedWorkloads,
    core_overlay_path: path,
  };
}

function parseDeploymentIdentity(path, text) {
  if (!MCP_DEPLOYMENT_PATH.test(String(path ?? ''))) {
    fail('deployment path is not a trusted MCP role deployment');
  }
  const lines = String(text ?? '').replace(/\r\n?/g, '\n').split('\n');
  let inMetadata = false;
  let inLabels = false;
  let name = null;
  let namespace = null;
  let envLabel = null;
  for (const raw of lines) {
    if (!raw.trim() || raw.trim().startsWith('#')) continue;
    if (raw.includes('\t')) fail('MCP deployment uses unsupported tab indentation');
    const top = raw.match(/^([A-Za-z][A-Za-z0-9]*):(?:\s*(.*))?$/);
    if (top) {
      inMetadata = top[1] === 'metadata';
      inLabels = false;
      continue;
    }
    if (!inMetadata) continue;
    const field = raw.match(/^  ([A-Za-z][A-Za-z0-9]*):(?:\s*(.*))?$/);
    if (field) {
      inLabels = field[1] === 'labels';
      if (field[1] === 'name') name = (field[2] ?? '').trim();
      else if (field[1] === 'namespace') namespace = (field[2] ?? '').trim();
      continue;
    }
    if (inLabels) {
      const label = raw.match(/^    ([A-Za-z][A-Za-z0-9/._-]*):\s*(.*)$/);
      if (label && label[1] === 'env') envLabel = label[2].trim();
    }
  }
  const workloadName = singleLine(name, 'MCP workload name');
  if (!WORKLOAD_NAME.test(workloadName)) fail('MCP workload name is invalid');
  if (namespace !== null && !singleLine(namespace, 'MCP deployment namespace')) {
    fail('MCP deployment namespace is invalid');
  }
  return { name: workloadName, namespace, env_label: envLabel };
}

// The MCP workload is a separately declared GitOps overlay. Its Kustomization
// owns the image tag and namespace; its Deployment owns the workload name.
// Both files must come from the same pinned GitOps revision.
export function parseMcpOverlay({
  kustomizationPath, kustomizationText, deploymentPath, deploymentText,
}) {
  const kustomizationMatch = String(kustomizationPath ?? '').match(MCP_OVERLAY_PATH);
  if (!kustomizationMatch) fail('MCP overlay path is not a trusted environment kustomization');
  const deploymentMatch = String(deploymentPath ?? '').match(MCP_DEPLOYMENT_PATH);
  if (!deploymentMatch) fail('MCP deployment path is not a trusted environment deployment');
  const environmentId = kustomizationMatch[1];
  if (deploymentMatch[1] !== environmentId) {
    fail('MCP overlay and deployment disagree on environment');
  }
  const lines = String(kustomizationText ?? '').replace(/\r\n?/g, '\n').split('\n');
  let namespace = null;
  let envLabel = null;
  let section = null;
  let current = null;
  const images = [];
  for (const raw of lines) {
    if (!raw.trim() || raw.trim().startsWith('#')) continue;
    if (raw.includes('\t')) fail('MCP overlay uses unsupported tab indentation');
    const top = raw.match(/^([A-Za-z][A-Za-z0-9]*):(?:\s*(.*))?$/);
    if (top) {
      section = top[1];
      current = null;
      if (section === 'namespace') namespace = (top[2] ?? '').trim();
      continue;
    }
    if (section === 'commonLabels') {
      const label = raw.match(/^\s+([A-Za-z][A-Za-z0-9/._-]*):\s*(.*)$/);
      if (label && label[1] === 'env') envLabel = label[2].trim();
      continue;
    }
    if (section === 'images') {
      const item = raw.match(/^\s*-\s+([A-Za-z][A-Za-z0-9]*):\s*(.*)$/);
      if (item) {
        current = { [item[1]]: item[2].trim() };
        images.push(current);
        continue;
      }
      const field = raw.match(/^\s+([A-Za-z][A-Za-z0-9]*):\s*(.*)$/);
      if (field && current && ['name', 'newName', 'newTag', 'digest'].includes(field[1])) {
        current[field[1]] = field[2].trim();
      }
    }
  }
  if (!singleLine(namespace, 'MCP overlay namespace')) fail('MCP overlay must declare a namespace');
  const byRole = new Map();
  for (const image of images) {
    const base = String(image.name ?? '');
    if (base.slice(base.lastIndexOf('/') + 1) !== 'nession-mcp') continue;
    if (byRole.has('mcp')) fail('MCP overlay declares duplicate mcp image');
    const repository = singleLine(image.newName, 'mcp overlay repository');
    if (!REPOSITORY.test(repository)) fail('mcp overlay repository is invalid');
    const tag = singleLine(image.newTag, 'mcp overlay tag');
    if (!TAG.test(tag)) fail('mcp overlay tag is invalid');
    if (!tag.startsWith('mcp-')) fail('mcp overlay tag is not role-scoped');
    byRole.set('mcp', { repository, tag, ...declaredDigest(image, 'mcp') });
  }
  if (!byRole.has('mcp')) fail('MCP overlay is missing the mcp image');
  const deployment = parseDeploymentIdentity(deploymentPath, deploymentText);
  if (deployment.namespace !== null && deployment.namespace !== namespace) {
    fail('MCP deployment namespace disagrees with the trusted overlay');
  }
  if (deployment.env_label !== null && envLabel !== null &&
      deployment.env_label !== envLabel) {
    fail('MCP deployment env label disagrees with the trusted overlay');
  }
  return {
    environment_id: environmentId,
    namespace,
    env_label: envLabel,
    images: { mcp: byRole.get('mcp') },
    expected_workloads: { mcp: deployment.name },
    overlay_paths: [kustomizationPath, deploymentPath],
  };
}

// Resolve the complete, reviewed role contract for one lane from the trusted
// core overlay and its separately declared supplemental overlays. The order
// and paths must match LANE_CONTRACTS exactly; a missing or extra overlay is a
// fail-closed contract violation, not a guessed workload inventory.
export function parseEnvironmentContract({
  coreOverlayPath, coreOverlayText, supplementalOverlays = [],
}) {
  const core = parseEnvironmentOverlay(coreOverlayPath, coreOverlayText);
  const contract = laneContract(core.environment_id);
  if (coreOverlayPath !== contract.core_overlay && !registeredSnapshotRoute(core.environment_id, coreOverlayPath)) {
    fail('core overlay path is not the registered overlay for ' + core.environment_id);
  }
  if (!Array.isArray(supplementalOverlays)) fail('supplemental overlays must be an array');
  if (supplementalOverlays.length !== contract.supplemental.length) {
    fail('environment ' + core.environment_id + ' requires exactly ' +
      contract.supplemental.length + ' supplemental deployment overlay(s)');
  }
  const images = { ...core.images };
  const expectedWorkloads = { ...core.expected_workloads };
  const overlayPaths = [coreOverlayPath];
  const declared = new Map(contract.supplemental.map((entry) => [entry.role, entry]));
  const seen = new Set();
  for (const supplemental of supplementalOverlays) {
    if (!supplemental || typeof supplemental !== 'object' || Array.isArray(supplemental)) {
      fail('supplemental overlay must be an object');
    }
    const roleName = String(supplemental.role ?? '');
    const expected = declared.get(roleName);
    if (!expected) {
      fail('supplemental role ' + roleName + ' is not declared by environment ' + core.environment_id);
    }
    if (seen.has(roleName)) fail('duplicate supplemental role ' + roleName);
    seen.add(roleName);
    if (supplemental.kustomizationPath !== expected.kustomization ||
        supplemental.deploymentPath !== expected.deployment) {
      fail(roleName + ' supplemental overlay path is not the registered contract path');
    }
    const parsed = parseMcpOverlay({
      kustomizationPath: supplemental.kustomizationPath,
      kustomizationText: supplemental.kustomizationText,
      deploymentPath: supplemental.deploymentPath,
      deploymentText: supplemental.deploymentText,
    });
    if (parsed.environment_id !== core.environment_id) {
      fail(roleName + ' supplemental overlay environment disagrees with the core overlay');
    }
    if (parsed.namespace !== core.namespace) {
      fail(roleName + ' supplemental overlay namespace disagrees with the core overlay');
    }
    if (core.env_label && parsed.env_label !== core.env_label) {
      fail(roleName + ' supplemental overlay env label disagrees with the core overlay');
    }
    images[roleName] = parsed.images[roleName];
    expectedWorkloads[roleName] = parsed.expected_workloads[roleName];
    overlayPaths.push(supplemental.kustomizationPath, supplemental.deploymentPath);
  }
  for (const roleName of contract.required_roles) {
    if (!images[roleName]) fail('role contract is missing the ' + roleName + ' image');
  }
  return {
    ...core,
    roles: [...contract.required_roles],
    images: Object.fromEntries(
      contract.required_roles.map((roleName) => [roleName, images[roleName]])),
    expected_workloads: Object.fromEntries(
      contract.required_roles.map((roleName) => [roleName, expectedWorkloads[roleName]])),
    role_contract: {
      schema_version: ROLE_CONTRACT_VERSION,
      roles: [...contract.required_roles],
      overlays: overlayPaths,
    },
  };
}

// Provenance is trusted build metadata (for example, an artifact emitted by the
// trusted release workflow). A short-SHA tag is only a naming convention, so it
// is cross-checked against the full source SHA rather than trusted as proof.
export function validateProvenance(provenance) {
  if (provenance?.kind === 'nession_component_build_provenance') {
    return validateComponentProvenance(provenance);
  }
  if (provenance?.schema_version === 2) return validateManifest(provenance);
  if (!provenance || typeof provenance !== 'object' || Array.isArray(provenance)) {
    fail('build provenance must be an object');
  }
  if (Number(provenance.schema_version) !== 1 || provenance.kind !== 'nession_build_provenance') {
    fail('unsupported build provenance schema');
  }
  const sourceSha = String(provenance.source_sha ?? '');
  if (!SHA.test(sourceSha)) fail('build provenance source_sha must be a 40-character hex SHA');
  const images = provenance.images;
  if (!images || typeof images !== 'object' || Array.isArray(images)) {
    fail('build provenance images must be an object');
  }
  const unknown = Object.keys(images).filter((key) => !PUBLISHED_ROLES.includes(key));
  if (unknown.length) fail('build provenance contains an unknown image role');
  const result = {};
  for (const roleName of PUBLISHED_ROLES) {
    // All deployed Nession roles remain mandatory. The standalone MCP image
    // is optional for older releases, but if published it is fully validated.
    if (!Object.hasOwn(images, roleName)) {
      if (ROLES.includes(roleName)) fail('build provenance is missing the ' + roleName + ' image');
      continue;
    }
    const entry = images[roleName];
    if (!entry || typeof entry !== 'object' || Array.isArray(entry)) {
      fail('build provenance has an invalid ' + roleName + ' image');
    }
    const tag = singleLine(entry.tag, roleName + ' provenance tag');
    if (!TAG.test(tag)) fail(roleName + ' provenance tag is invalid');
    if (!tag.startsWith(roleName + '-')) fail(roleName + ' provenance tag is not role-scoped');
    const short = tag.slice(roleName.length + 1);
    if (/^[0-9a-f]{7,40}$/.test(short) && !sourceSha.startsWith(short)) {
      fail(roleName + ' tag does not match the provenance source SHA');
    }
    // A build can be published to more than one registry. A registry mirror
    // may legitimately produce a different index digest (for example when it
    // drops attestation manifests), so the trusted provenance lists one
    // immutable digest per registry. The legacy single `digest` form remains
    // valid and binds only the overlay's declared repository.
    if (entry.digests !== undefined) {
      if (entry.digest !== undefined) {
        fail(roleName + ' provenance must not mix digest and digests');
      }
      if (!entry.digests || typeof entry.digests !== 'object' || Array.isArray(entry.digests)) {
        fail(roleName + ' provenance digests must be an object');
      }
      const repositories = Object.keys(entry.digests);
      if (repositories.length === 0) {
        fail(roleName + ' provenance digests must contain at least one registry');
      }
      const digests = {};
      for (const repository of repositories) {
        if (!REPOSITORY.test(repository)) fail(roleName + ' provenance registry is invalid');
        const digest = singleLine(entry.digests[repository], roleName + ' provenance digest');
        if (!DIGEST.test(digest)) {
          fail(roleName + ' provenance digest is not an immutable sha256 digest');
        }
        digests[repository] = digest;
      }
      result[roleName] = { tag, digest: null, digests };
    } else {
      const digest = singleLine(entry.digest, roleName + ' provenance digest');
      if (!DIGEST.test(digest)) fail(roleName + ' provenance digest is not an immutable sha256 digest');
      result[roleName] = { tag, digest, digests: null };
    }
  }
  return { source_sha: sourceSha, images: result };
}

// A component provenance document authenticates one snapshot manifest per
// role. It is the role-selective counterpart of a single snapshot manifest:
// every role keeps its own immutable source/config/artifact identity, so an
// update may move the Server while the Agent/UI remain on their prior
// authenticated snapshot. Each component is fully re-authenticated here; the
// overlay's per-role tag must match the component manifest.
export function validateComponentProvenance(provenance) {
  if (!provenance || typeof provenance !== 'object' || Array.isArray(provenance) ||
      Number(provenance.schema_version) !== 1 ||
      provenance.kind !== 'nession_component_build_provenance') {
    fail('unsupported component build provenance');
  }
  const components = provenance.components;
  if (!components || typeof components !== 'object' || Array.isArray(components)) {
    fail('component build provenance must contain components');
  }
  const roleNames = Object.keys(components);
  if (roleNames.length === 0 || new Set(roleNames).size !== roleNames.length ||
      !roleNames.every((roleName) => CORE_ROLES.includes(roleName))) {
    fail('component build provenance roles are invalid');
  }
  const images = {};
  const validated = {};
  for (const roleName of roleNames) {
    const component = components[roleName];
    if (!component || typeof component !== 'object' || Array.isArray(component)) {
      fail('component build provenance has an invalid ' + roleName + ' component');
    }
    const manifest = validateManifest(component.manifest);
    const buildSource = validateBuildSource(
      component.build_source, manifest.source_sha, component.manifest_sha256);
    if (buildSource.artifact_id !== component.artifact_id ||
        buildSource.artifact_digest !== component.artifact_digest) {
      fail(roleName + ' component artifact identity disagrees with its build source');
    }
    const image = manifest.images[roleName];
    if (!image) fail('component manifest is missing the ' + roleName + ' image');
    images[roleName] = {
      tag: image.tag,
      digest: image.digests[GHCR],
      digests: image.digests,
      platform_digests: image.platform_digests,
      source_sha: manifest.source_sha,
      build_config_digest: manifest.build_config_digest,
      artifact_id: buildSource.artifact_id,
    };
    validated[roleName] = {
      source_sha: manifest.source_sha,
      build_config_digest: manifest.build_config_digest,
      artifact_id: buildSource.artifact_id,
      build: buildSource,
    };
  }
  for (const coreRole of CORE_ROLES) {
    if (!validated[coreRole]) fail('component build provenance is missing the ' + coreRole + ' component');
  }
  const sourceSha = String(provenance.source_sha ?? '');
  if (!SHA.test(sourceSha) ||
      !Object.values(validated).some((entry) => entry.source_sha === sourceSha)) {
    fail('component build provenance primary source is invalid');
  }
  return {
    schema_version: 3,
    kind: 'nession_component_build_provenance',
    source_sha: sourceSha,
    images,
    components: validated,
  };
}

export function validateRoleContract(contract, environmentId) {
  if (!contract || typeof contract !== 'object' || Array.isArray(contract)) {
    fail('role contract must be an object');
  }
  if (Number(contract.schema_version) !== ROLE_CONTRACT_VERSION) {
    fail('unsupported role contract schema');
  }
  const id = String(environmentId ?? '');
  const lane = laneContract(id);
  if (!Array.isArray(contract.roles) || contract.roles.length === 0) {
    fail('role contract roles must be a non-empty array');
  }
  const roles = contract.roles.map((entry) => role(entry, 'role contract role'));
  if (new Set(roles).size !== roles.length) fail('role contract contains duplicate roles');
  for (const coreRole of CORE_ROLES) {
    if (!roles.includes(coreRole)) fail('role contract is missing the core ' + coreRole + ' role');
  }
  if (roles.length !== lane.required_roles.length ||
      !lane.required_roles.every((entry) => roles.includes(entry))) {
    fail('role contract does not match the registered ' + id + ' role inventory');
  }
  const expectedPaths = environmentOverlayPaths(id);
  if (!Array.isArray(contract.overlays) || contract.overlays.length !== expectedPaths.length) {
    fail('role contract overlays do not match the registered environment paths');
  }
  if (registeredSnapshotRoute(id, contract.overlays[0])) {
    expectedPaths[0] = contract.overlays[0];
  }
  expectedPaths.forEach((path, index) => {
    if (contract.overlays[index] !== path) {
      fail('role contract overlay path is not the registered path');
    }
  });
  return {
    schema_version: ROLE_CONTRACT_VERSION,
    roles: [...lane.required_roles],
    overlays: [...expectedPaths],
  };
}

const BUILD_PATH = '.github/workflows/release-staging.yml';
const BUILD_ARTIFACT = 'nession-build-provenance';
const HEX64 = /^[0-9a-f]{64}$/;
function positiveInt(value, label) {
  if (!Number.isSafeInteger(value) || value < 1) fail(label + ' must be a positive integer');
  return value;
}

// The build artifact is produced by the trusted staging release workflow. The
// receipt binds the exact source run/attempt/path and the artifact digest, so
// a later run or a manually copied provenance file cannot substitute.
export function validateBuildSource(build, sourceSha, provenanceSha256) {
  if (!build || typeof build !== 'object' || Array.isArray(build)) {
    fail('build source must be an object');
  }
  if (build.schema_version === 1 && build.kind === 'nession_snapshot_build_source') {
    if (build.repository !== 'BestNathan/nession' || build.source_sha !== sourceSha ||
        !SHA.test(sourceSha) || !SHA.test(build.head_sha) || !DIGEST.test(build.build_config_digest) ||
        build.path !== SNAPSHOT_WORKFLOW || build.event !== 'workflow_dispatch' || build.head_branch !== 'main' ||
        build.artifact_name !== artifactName(build) || !DIGEST.test(build.artifact_digest) ||
        !HEX64.test(String(provenanceSha256 ?? ''))) {
      fail('invalid authenticated snapshot build source identity');
    }
    for (const key of ['run_id', 'run_attempt', 'workflow_id', 'artifact_id']) {
      positiveInt(build[key], 'snapshot build source ' + key);
    }
    return {
      schema_version: 1, kind: build.kind, repository: build.repository, source_sha: build.source_sha,
      build_config_digest: build.build_config_digest, head_sha: build.head_sha, event: build.event,
      head_branch: build.head_branch, path: build.path, run_id: build.run_id, run_attempt: build.run_attempt,
      workflow_id: build.workflow_id, artifact_id: build.artifact_id, artifact_name: build.artifact_name,
      artifact_digest: build.artifact_digest, provenance_sha256: provenanceSha256,
    };
  }
  if (build.schema_version !== 1 || build.kind !== 'nession_staging_build_source') {
    fail('unsupported build source schema');
  }
  if (build.repository !== 'BestNathan/nession') fail('build source repository is invalid');
  if (build.path !== BUILD_PATH) {
    fail('build source workflow path is not the trusted staging release');
  }
  if (!['push', 'workflow_dispatch'].includes(build.event)) {
    fail('build source event is not trusted');
  }
  if (build.head_branch !== 'staging') fail('build source branch must be staging');
  if (!SHA.test(String(build.head_sha ?? '')) || build.head_sha !== sourceSha) {
    fail('build source SHA disagrees with the attested source');
  }
  for (const key of ['run_id', 'run_attempt', 'workflow_id', 'artifact_id']) {
    positiveInt(build[key], 'build source ' + key);
  }
  if (build.artifact_name !== BUILD_ARTIFACT) {
    fail('build source artifact is not the trusted provenance artifact');
  }
  if (!DIGEST.test(String(build.artifact_digest ?? ''))) {
    fail('build source artifact digest is not an immutable sha256 digest');
  }
  if (!HEX64.test(String(provenanceSha256 ?? ''))) {
    fail('build provenance digest is invalid');
  }
  return {
    schema_version: 1,
    kind: 'nession_staging_build_source',
    repository: build.repository,
    run_id: build.run_id,
    run_attempt: build.run_attempt,
    workflow_id: build.workflow_id,
    event: build.event,
    head_branch: build.head_branch,
    head_sha: build.head_sha,
    path: build.path,
    artifact_id: build.artifact_id,
    artifact_name: build.artifact_name,
    artifact_digest: build.artifact_digest,
    provenance_sha256: provenanceSha256,
  };
}

export function attestDeployment({
  overlay, provenance, gitopsRevision, observation, buildSource = null, provenanceSha256 = null,
  updatedRoles: updatedRolesInput = null, storage = null, rolloutObservation = null,
}) {
  if (!overlay || typeof overlay !== 'object') fail('trusted GitOps overlay is required');
  const roles = Array.isArray(overlay.roles) ? [...overlay.roles] : [...CORE_ROLES];
  if (roles.length === 0 || new Set(roles).size !== roles.length ||
      !CORE_ROLES.every((entry) => roles.includes(entry))) {
    fail('trusted GitOps overlay role inventory is invalid');
  }
  if (!roles.every((roleName) => overlay.images?.[roleName])) {
    fail('trusted GitOps overlay is incomplete');
  }
  const roleContract = overlay.role_contract === undefined
    ? null : validateRoleContract(overlay.role_contract, overlay.environment_id);
  if (roleContract && (roleContract.roles.length !== roles.length ||
      !roleContract.roles.every((entry) => roles.includes(entry)))) {
    fail('trusted GitOps overlay roles disagree with its role contract');
  }
  if (!roleContract && roles.length !== CORE_ROLES.length) {
    fail('a multi-workload attestation requires a versioned role contract');
  }
  const gitopsSha = String(gitopsRevision ?? '');
  if (!SHA.test(gitopsSha)) fail('GitOps revision must be a 40-character hex SHA');
  const binding = validateProvenance(provenance);
  const componentBinding = binding.schema_version === 3;
  for (const roleName of roles) {
    if (!binding.images[roleName]) {
      fail('build provenance is missing the ' + roleName + ' image');
    }
    const declared = overlay.images[roleName];
    const published = binding.images[roleName];
    if (declared.tag !== published.tag) {
      fail(roleName + ' deployed tag disagrees with build provenance');
    }
    if ((binding.schema_version === 2 || componentBinding)
      ? !declared.digest || declared.digest !== published.digests[declared.repository]
      : declared.digest !== undefined) {
      fail(roleName + ' overlay digest disagrees with build provenance');
    }
  }
  let build = null;
  let componentRecords = null;
  if (componentBinding) {
    if (buildSource !== null) {
      fail('component provenance must not be combined with a single build source');
    }
    if (!roleContract) fail('component attestation requires a versioned role contract');
    if (!binding.components || !roles.every((roleName) => binding.components[roleName])) {
      fail('component provenance is missing a registered role');
    }
    if (!Array.isArray(updatedRolesInput) || updatedRolesInput.length === 0 ||
        new Set(updatedRolesInput).size !== updatedRolesInput.length ||
        !updatedRolesInput.every((roleName) => roles.includes(roleName))) {
      fail('component attestation requires an explicit updated-role selection');
    }
    const updatedRoles = [...updatedRolesInput];
    if (updatedRoles.length === roles.length) {
      fail('a component attestation requires at least one retained role');
    }
    const primary = binding.components[updatedRoles[0]];
    for (const roleName of updatedRoles) {
      const component = binding.components[roleName];
      if (component.source_sha !== primary.source_sha ||
          component.build_config_digest !== primary.build_config_digest ||
          component.artifact_id !== primary.artifact_id) {
        fail('updated roles must share one primary component identity');
      }
    }
    if (binding.source_sha !== primary.source_sha) {
      fail('component build provenance primary source disagrees with the updated roles');
    }
    build = primary.build;
    componentRecords = roles.map((roleName) => {
      const component = binding.components[roleName];
      return {
        role: roleName,
        source_sha: component.source_sha,
        build_config_digest: component.build_config_digest,
        artifact_id: component.artifact_id,
        retained: !updatedRoles.includes(roleName),
        build: component.build,
      };
    });
    // A role-selective issue-lane receipt must carry the live evidence that
    // the split actually held: the shared storage identity and the sampled
    // rollout. The historical isolated snapshot route keeps its legacy shape.
    const issueLane = lookupIssueEnvironmentTopology(overlay.environment_id)?.overlay_path ===
      overlay.core_overlay_path;
    if (issueLane && (storage === null || rolloutObservation === null)) {
      fail('a role-selective attestation requires the storage identity and sampled rollout');
    }
  } else {
    if (updatedRolesInput !== null) {
      fail('explicit updated roles require component build provenance');
    }
    if (storage !== null || rolloutObservation !== null) {
      fail('storage and rollout evidence require component build provenance');
    }
    build = buildSource === null
      ? null : validateBuildSource(buildSource, binding.source_sha, provenanceSha256);
    if (binding.schema_version === 2 && (build?.kind !== 'nession_snapshot_build_source' ||
        build.build_config_digest !== binding.build_config_digest ||
        build.head_sha !== binding.producer.workflow_sha ||
        build.run_id !== binding.producer.run_id ||
        build.run_attempt !== binding.producer.run_attempt)) {
      fail('snapshot manifest disagrees with the authenticated producer');
    }
  }
  if (roleContract && !build && !componentBinding) {
    fail('a versioned deployment identity requires trusted build provenance');
  }
  if (!observation || typeof observation !== 'object' || Array.isArray(observation)) {
    fail('cluster observation must be an object');
  }
  const observedEnvironment = String(observation.environment_id ?? '');
  if (observedEnvironment !== overlay.environment_id) {
    fail('cluster observation environment does not match the trusted overlay');
  }
  if (observation.namespace !== overlay.namespace) {
    fail('cluster observation namespace does not match the trusted overlay');
  }
  const clusterContext = singleLine(observation.cluster_context, 'cluster context');
  const observedAt = singleLine(observation.observed_at, 'observation timestamp');
  if (!Number.isFinite(Date.parse(observedAt))) fail('observation timestamp is not ISO-8601');
  if (!Array.isArray(observation.workloads)) fail('cluster observation workloads must be an array');
  const workloads = new Map();
  for (const workload of observation.workloads) {
    if (!workload || typeof workload !== 'object') fail('cluster observation workload must be an object');
    const roleName = role(workload.role, 'cluster observation workload role');
    if (!roles.includes(roleName)) {
      fail(roleName + ' workload is not part of the registered role contract');
    }
    if (workloads.has(roleName)) fail('cluster observation contains duplicate ' + roleName + ' workload');
    if (workload.namespace !== overlay.namespace) {
      fail(roleName + ' workload namespace does not match the trusted overlay');
    }
    const name = singleLine(workload.name, roleName + ' workload name');
    if (name !== overlay.expected_workloads?.[roleName]) {
      fail(roleName + ' workload name does not match the trusted overlay');
    }
    if (overlay.env_label && workload.labels?.env !== overlay.env_label) {
      fail(roleName + ' workload env label does not match the trusted overlay');
    }
    if (workload.ready !== true) fail(roleName + ' workload is not ready');
    const generation = workload.generation;
    const observedGeneration = workload.observed_generation;
    if (!Number.isSafeInteger(generation) || generation < 1) fail(roleName + ' workload generation is invalid');
    if (!Number.isSafeInteger(observedGeneration) || observedGeneration < generation) {
      fail(roleName + ' workload observed generation is stale');
    }
    const declared = overlay.images[roleName];
    const expectedImage = declaredImage(declared);
    if (workload.image !== expectedImage) fail(roleName + ' workload image tag does not match the trusted overlay');
    const observedImageId = String(workload.image_id ?? '').match(/^(\S+)@(sha256:[0-9a-f]{64})$/);
    if (!observedImageId) fail(roleName + ' workload imageID is not an immutable registry digest');
    const observedRepository = observedImageId[1];
    if (!REPOSITORY.test(observedRepository)) fail(roleName + ' workload imageID registry is invalid');
    const allowed = binding.images[roleName].digests ??
      { [declared.repository]: binding.images[roleName].digest };
    if (!Object.hasOwn(allowed, observedRepository)) {
      fail(roleName + ' workload imageID registry is not part of the trusted provenance');
    }
    const platforms = binding.images[roleName].platform_digests?.[observedRepository];
    if (allowed[observedRepository] !== observedImageId[2] &&
        !Object.values(platforms ?? {}).includes(observedImageId[2])) {
      fail(roleName + ' workload imageID does not match the immutable provenance digest');
    }
    workloads.set(roleName, {
      role: roleName,
      name,
      namespace: overlay.namespace,
      uid: singleLine(workload.uid, roleName + ' workload UID'),
      generation,
      observed_generation: observedGeneration,
      ready: true,
      image: expectedImage,
      image_id: workload.image_id,
      declared_repository: declared.repository,
      repository: observedRepository,
      digest: observedImageId[2],
    });
  }
  for (const roleName of roles) {
    if (!workloads.has(roleName)) fail('cluster observation is missing the ' + roleName + ' workload');
  }
  const receipt = {
    schema_version: roleContract ? 2 : 1,
    kind: 'nession_deployment_attestation',
    status: 'Attested',
    environment_id: overlay.environment_id,
    namespace: overlay.namespace,
    cluster_context: clusterContext,
    gitops_revision: gitopsSha,
    observed_at: new Date(Date.parse(observedAt)).toISOString(),
    source_sha: binding.source_sha,
    ...(roleContract ? { role_contract: roleContract } : {}),
    ...(build ? { build } : {}),
    ...(componentRecords ? { components: componentRecords } : {}),
    images: roles.map((roleName) => ({
      role: roleName,
      tag: overlay.images[roleName].tag,
      ...(overlay.images[roleName].digest ? { pinned_digest: overlay.images[roleName].digest } : {}),
      declared_repository: overlay.images[roleName].repository,
      repository: workloads.get(roleName).repository,
      digest: workloads.get(roleName).digest,
    })),
    workloads: roles.map((roleName) => workloads.get(roleName)),
  };
  if (storage !== null) receipt.storage = validateStorageObservation(storage, receipt);
  if (rolloutObservation !== null) {
    receipt.rollout_observation = validateRolloutObservation(rolloutObservation, receipt);
  }
  return receipt;
}

// Observation-only profile for the already trusted Deploy / Identity job.
// It does not execute target-SHA code or give Case/Acceptance Pass. The runner
// obtains two fresh read-only Kubernetes API snapshots over the existing relay;
// this policy projects only bounded identity and timing facts into Run Store.
export function validateRemoteStagingObservation(raw, attestation) {
  const reject = (object, keys, label) => {
    if (!object || typeof object !== 'object' || Array.isArray(object)) {
      fail(label + ' must be an object');
    }
    for (const key of Object.keys(object)) {
      if (!keys.includes(key)) fail(label + ' contains forbidden field ' + key);
    }
  };
  reject(raw, [
    'schema_version', 'kind', 'profile', 'status', 'evaluation',
    'environment_id', 'source_sha', 'gitops_revision', 'attestation_observed_at',
    'samples',
  ], 'remote-staging observation');
  if (raw.schema_version !== 1 || raw.kind !== 'nession_remote_staging_observation' ||
      raw.profile !== 'remote-staging' || raw.status !== 'Observed' ||
      raw.evaluation !== null) {
    fail('remote-staging observation must be observation-only');
  }
  if (!isDeploymentIdentityEnvironment(attestation.environment_id) ||
      raw.environment_id !== attestation.environment_id ||
      raw.source_sha !== attestation.source_sha ||
      raw.gitops_revision !== attestation.gitops_revision ||
      raw.attestation_observed_at !== attestation.observed_at) {
    fail('remote-staging observation disagrees with the pinned deployment attestation');
  }
  if (!Array.isArray(raw.samples) || raw.samples.length !== 2) {
    fail('remote-staging observation requires exactly two bounded samples');
  }
  const roles = attestation.role_contract?.roles ?? CORE_ROLES;
  const baseline = new Map(attestation.workloads.map((workload) => [workload.role, workload]));
  let lastOffset = -1;
  let lastAt = Date.parse(attestation.observed_at);
  const samples = raw.samples.map((sample) => {
    reject(sample, ['at', 'offset_ms', 'workloads'], 'remote-staging sample');
    if (typeof sample.at !== 'string' || !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/.test(sample.at) ||
        !Number.isFinite(Date.parse(sample.at))) {
      fail('remote-staging sample requires a canonical UTC timestamp');
    }
    const at = Date.parse(sample.at);
    if (at < lastAt || at - Date.parse(attestation.observed_at) > 120000) {
      fail('remote-staging sample is stale, unordered, or beyond the sampling budget');
    }
    lastAt = at;
    if (!Number.isSafeInteger(sample.offset_ms) || sample.offset_ms < 0 ||
        sample.offset_ms > 120000 || sample.offset_ms <= lastOffset) {
      fail('remote-staging sample offset must be bounded and strictly monotonic');
    }
    lastOffset = sample.offset_ms;
    if (!Array.isArray(sample.workloads) || sample.workloads.length !== roles.length) {
      fail('remote-staging sample must contain every registered workload identity');
    }
    const seen = new Set();
    const workloads = sample.workloads.map((workload) => {
      reject(workload, ['role', 'uid', 'generation', 'observed_generation', 'digest', 'ready'],
        'remote-staging sampled workload');
      const roleName = role(workload.role, 'remote-staging role');
      if (!roles.includes(roleName)) fail('remote-staging role is not part of the deployment contract');
      if (seen.has(roleName)) fail('remote-staging sample contains duplicate workload role');
      seen.add(roleName);
      const expected = baseline.get(roleName);
      if (!expected || workload.ready !== true || workload.uid !== expected.uid ||
          workload.generation !== expected.generation ||
          workload.observed_generation !== expected.observed_generation ||
          workload.digest !== expected.digest) {
        fail('remote-staging workload identity/readiness drifted during sampling');
      }
      return {
        role: roleName, uid: expected.uid, generation: expected.generation,
        observed_generation: expected.observed_generation, digest: expected.digest,
        ready: true,
      };
    });
    for (const roleName of roles) {
      if (!seen.has(roleName)) fail('remote-staging sample is missing the ' + roleName + ' workload');
    }
    return { at: sample.at, offset_ms: sample.offset_ms, workloads };
  });
  return {
    schema_version: 1, kind: 'nession_remote_staging_observation',
    profile: 'remote-staging', status: 'Observed', evaluation: null,
    environment_id: attestation.environment_id, source_sha: attestation.source_sha,
    gitops_revision: attestation.gitops_revision,
    attestation_observed_at: attestation.observed_at, samples,
  };
}

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const ROLLOUT_PHASES = new Set(['Pending', 'Running', 'Succeeded', 'Failed', 'Unknown']);
// Container state reasons are Kubernetes enums, but they are free-form
// strings in the pod status. Bound them to the values the trusted collector
// can emit so a receipt never carries arbitrary pod text.
const ROLLOUT_REASONS = new Set([
  'ContainerCreating', 'PodInitializing', 'ImagePullBackOff', 'ErrImagePull',
  'InvalidImageName', 'CrashLoopBackOff', 'CreateContainerConfigError',
  'CreateContainerError', 'RunContainerError', 'OOMKilled', 'Completed',
  'Error', 'ContainerStatusUnknown', 'Unknown',
]);

function rejectUnknown(object, allowed, label) {
  if (!object || typeof object !== 'object' || Array.isArray(object)) {
    fail(label + ' must be an object');
  }
  for (const key of Object.keys(object)) {
    if (!allowed.includes(key)) fail(label + ' contains forbidden field ' + key);
  }
}

function canonicalTimestamp(value, label) {
  const text = singleLine(value, label);
  if (!/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/.test(text) || !Number.isFinite(Date.parse(text))) {
    fail(label + ' requires a canonical UTC timestamp');
  }
  return text;
}

// Bound a pod container state reason to the allowlisted rollout vocabulary so
// a receipt never carries arbitrary pod text. Absent reasons stay absent;
// anything unrecognized degrades to the bounded `Unknown` marker.
export function rolloutReason(value) {
  if (value === null || value === undefined || value === '') return null;
  return typeof value === 'string' && ROLLOUT_REASONS.has(value) ? value : 'Unknown';
}

// The isolated lane's shared PVC identity as measured by the trusted
// collector. The claim/volume UIDs and names are bound to the registered
// Issue topology, so a receipt cannot claim any other claim, volume or
// access mode.
export function validateStorageObservation(raw, attestation) {
  rejectUnknown(raw, [
    'schema_version', 'kind', 'environment_id', 'namespace',
    'claim', 'claim_uid', 'volume_name', 'volume_uid', 'phase', 'access_modes',
  ], 'storage observation');
  if (raw.schema_version !== 1 || raw.kind !== 'nession_issue_storage_observation') {
    fail('unsupported storage observation');
  }
  if ((raw.environment_id !== undefined && raw.environment_id !== attestation.environment_id) ||
      (raw.namespace !== undefined && raw.namespace !== attestation.namespace)) {
    fail('storage observation disagrees with the attested environment');
  }
  const topology = lookupIssueEnvironmentTopology(attestation.environment_id);
  if (!topology) fail('storage observation requires a registered Issue environment');
  if (attestation.namespace !== topology.namespace) {
    fail('storage observation namespace disagrees with the registered topology');
  }
  const claim = singleLine(raw.claim, 'storage claim');
  const volumeName = singleLine(raw.volume_name, 'storage volume name');
  if (!UUID.test(String(raw.claim_uid ?? '')) || !UUID.test(String(raw.volume_uid ?? ''))) {
    fail('storage observation requires the claim and volume UID');
  }
  if (claim !== topology.claim || raw.claim_uid !== topology.claim_uid ||
      volumeName !== topology.volume_name || raw.volume_uid !== topology.volume_uid) {
    fail('storage observation disagrees with the registered shared claim');
  }
  if (raw.phase !== 'Bound') fail('storage observation requires a bound claim');
  if (!Array.isArray(raw.access_modes) || raw.access_modes.length === 0 ||
      new Set(raw.access_modes).size !== raw.access_modes.length ||
      !raw.access_modes.every((mode) => typeof mode === 'string' && /^[A-Z][A-Za-z]+$/.test(mode)) ||
      !raw.access_modes.includes('ReadWriteMany')) {
    fail('storage observation requires registered ReadWriteMany access');
  }
  return {
    schema_version: 1, kind: 'nession_issue_storage_observation',
    environment_id: attestation.environment_id, namespace: attestation.namespace,
    claim, claim_uid: raw.claim_uid, volume_name: volumeName, volume_uid: raw.volume_uid,
    phase: 'Bound', access_modes: [...raw.access_modes],
  };
}

// A bounded time series of every registered Deployment plus its pods during a
// role-selective rollout. The wait loop samples read-only Kubernetes metadata
// before every attestation attempt; the successful receipt carries the series,
// so overlap, cold-pull, non-ready attempts and the measured availability
// window are attested rather than assumed. Retained roles must keep the exact
// same continuously-ready pods for the whole series: a retained pod restart
// refuses the receipt instead of silently weakening instance continuity.
export function validateRolloutObservation(raw, attestation) {
  rejectUnknown(raw, [
    'schema_version', 'kind', 'environment_id', 'namespace', 'source_sha',
    'gitops_revision', 'samples',
  ], 'rollout observation');
  if (raw.schema_version !== 1 || raw.kind !== 'nession_rollout_observation') {
    fail('unsupported rollout observation');
  }
  if ((raw.environment_id !== undefined && raw.environment_id !== attestation.environment_id) ||
      (raw.namespace !== undefined && raw.namespace !== attestation.namespace) ||
      (raw.source_sha !== undefined && raw.source_sha !== attestation.source_sha) ||
      (raw.gitops_revision !== undefined && raw.gitops_revision !== attestation.gitops_revision)) {
    fail('rollout observation disagrees with the pinned deployment attestation');
  }
  const workloadByRole = new Map(attestation.workloads.map((entry) => [entry.role, entry]));
  const retainedRoles = new Set((attestation.components ?? [])
    .filter((entry) => entry.retained === true).map((entry) => entry.role));
  if (!Array.isArray(raw.samples) || raw.samples.length === 0 || raw.samples.length > 64) {
    fail('rollout observation requires a bounded non-empty sample series');
  }
  const attestationAt = Date.parse(attestation.observed_at);
  const windowStart = attestationAt - 30 * 60 * 1000;
  let lastAt = null;
  const samples = raw.samples.map((sample) => {
    rejectUnknown(sample, ['at', 'attempt', 'workloads'], 'rollout sample');
    if (!Number.isSafeInteger(sample.attempt) || sample.attempt < 1 || sample.attempt > 64) {
      fail('rollout sample attempt is invalid');
    }
    const at = canonicalTimestamp(sample.at, 'rollout sample timestamp');
    const timestamp = Date.parse(at);
    if (timestamp > attestationAt || timestamp < windowStart ||
        (lastAt !== null && timestamp <= lastAt)) {
      fail('rollout sample is unordered, stale, or after the attestation');
    }
    lastAt = timestamp;
    if (!Array.isArray(sample.workloads) || sample.workloads.length !== workloadByRole.size) {
      fail('rollout sample must cover every registered workload');
    }
    const seen = new Set();
    const workloads = sample.workloads.map((workload) => {
      rejectUnknown(workload, [
        'role', 'name', 'uid', 'generation', 'observed_generation', 'replicas',
        'ready_replicas', 'available_replicas', 'updated_replicas', 'strategy', 'pods',
      ], 'rollout sample workload');
      const roleName = role(workload.role, 'rollout sample role');
      const expected = workloadByRole.get(roleName);
      if (!expected) fail('rollout sample role is not part of the deployment contract');
      if (seen.has(roleName)) fail('rollout sample contains a duplicate workload role');
      seen.add(roleName);
      if (workload.name !== expected.name || workload.uid !== expected.uid) {
        fail(roleName + ' rollout sample disagrees with the attested workload');
      }
      positiveInt(workload.generation, 'rollout sample generation');
      if (!Number.isSafeInteger(workload.observed_generation) || workload.observed_generation < 0) {
        fail('rollout sample observed generation is invalid');
      }
      for (const key of ['replicas', 'ready_replicas', 'available_replicas', 'updated_replicas']) {
        const value = workload[key];
        if (!Number.isSafeInteger(value) || value < 0 || value > 10) {
          fail('rollout sample ' + key + ' is invalid');
        }
      }
      rejectUnknown(workload.strategy, ['type', 'max_surge', 'max_unavailable'],
        'rollout sample strategy');
      if (!['RollingUpdate', 'Recreate'].includes(workload.strategy.type)) {
        fail('rollout sample strategy type is invalid');
      }
      for (const key of ['max_surge', 'max_unavailable']) {
        const value = workload.strategy[key];
        if (!(value === null || (typeof value === 'string' && /^[0-9]+%?$/.test(value)))) {
          fail('rollout sample ' + key + ' is invalid');
        }
      }
      if (workload.strategy.type === 'Recreate' &&
          (workload.strategy.max_surge !== null || workload.strategy.max_unavailable !== null)) {
        fail('recreate rollout sample must not declare surge limits');
      }
      if (!Array.isArray(workload.pods) || workload.pods.length > 8) {
        fail('rollout sample pods are invalid');
      }
      const podUids = new Set();
      const pods = workload.pods.map((pod) => {
        rejectUnknown(pod, ['name', 'uid', 'created_at', 'deleted_at', 'ready', 'phase', 'reason', 'digest'],
          'rollout sample pod');
        const uid = singleLine(pod.uid, 'rollout sample pod UID');
        if (podUids.has(uid)) fail('rollout sample contains a duplicate pod');
        podUids.add(uid);
        const name = singleLine(pod.name, 'rollout sample pod name');
        const createdAt = canonicalTimestamp(pod.created_at, 'rollout sample pod creation');
        let deletedAt = null;
        if (pod.deleted_at !== null) {
          deletedAt = canonicalTimestamp(pod.deleted_at, 'rollout sample pod deletion');
          if (Date.parse(deletedAt) < Date.parse(createdAt)) {
            fail('rollout sample pod deletion predates creation');
          }
        }
        if (typeof pod.ready !== 'boolean') fail('rollout sample pod readiness is invalid');
        if (!ROLLOUT_PHASES.has(pod.phase)) fail('rollout sample pod phase is invalid');
        if (pod.reason !== null && !ROLLOUT_REASONS.has(pod.reason)) {
          fail('rollout sample pod reason is not allowlisted');
        }
        if (!(pod.digest === null || DIGEST.test(String(pod.digest)))) {
          fail('rollout sample pod digest is invalid');
        }
        return { name, uid, created_at: createdAt, deleted_at: deletedAt,
          ready: pod.ready, phase: pod.phase, reason: pod.reason, digest: pod.digest };
      });
      return {
        role: roleName, name: expected.name, uid: expected.uid,
        generation: workload.generation,
        observed_generation: workload.observed_generation,
        replicas: workload.replicas, ready_replicas: workload.ready_replicas,
        available_replicas: workload.available_replicas,
        updated_replicas: workload.updated_replicas,
        strategy: { ...workload.strategy },
        pods,
      };
    });
    for (const roleName of workloadByRole.keys()) {
      if (!seen.has(roleName)) fail('rollout sample is missing the ' + roleName + ' workload');
    }
    return { at, attempt: sample.attempt, workloads };
  });
  // The last sample and the attested workload come from the same read-only
  // snapshot, so the series must end exactly at the attested generation.
  const last = samples.at(-1);
  for (const [roleName, expected] of workloadByRole) {
    const entry = last.workloads.find((workload) => workload.role === roleName);
    if (entry.generation !== expected.generation ||
        entry.observed_generation !== expected.observed_generation) {
      fail(roleName + ' rollout sample does not end at the attested deployment generation');
    }
  }
  // A retained role is not part of the rollout: its exact pods must stay
  // Running and Ready across every sample.
  if (retainedRoles.size > 0) {
    const first = new Map();
    for (const roleName of retainedRoles) {
      const entry = samples[0].workloads.find((workload) => workload.role === roleName);
      if (entry.pods.length === 0) fail(roleName + ' retained pod is missing from the rollout');
      first.set(roleName, entry.pods.map((pod) => pod.uid).sort().join(','));
    }
    for (const sample of samples) {
      for (const roleName of retainedRoles) {
        const entry = sample.workloads.find((workload) => workload.role === roleName);
        if (entry.pods.map((pod) => pod.uid).sort().join(',') !== first.get(roleName)) {
          fail(roleName + ' retained pod identity changed during the rollout');
        }
        if (!entry.pods.every((pod) =>
          pod.ready === true && pod.phase === 'Running' && pod.deleted_at === null)) {
          fail(roleName + ' retained pod was not continuously ready during the rollout');
        }
      }
    }
  }
  return {
    schema_version: 1, kind: 'nession_rollout_observation',
    environment_id: attestation.environment_id, namespace: attestation.namespace,
    source_sha: attestation.source_sha, gitops_revision: attestation.gitops_revision,
    samples,
  };
}

// Re-validate a stored attestation receipt without the original overlay,
// provenance or cluster JSON. This is the durable-store trust boundary: a
// receipt is only acceptable when its own fields still form one consistent
// source -> digest -> ready-workload chain.
export function validateAttestation(receipt) {
  if (!receipt || typeof receipt !== 'object' || Array.isArray(receipt)) {
    fail('attestation receipt must be an object');
  }
  const schemaVersion = Number(receipt.schema_version);
  if ((schemaVersion !== 1 && schemaVersion !== 2) ||
      receipt.kind !== 'nession_deployment_attestation') {
    fail('unsupported deployment attestation schema');
  }
  if (receipt.status !== 'Attested') fail('deployment attestation is not Attested');
  const environmentId = String(receipt.environment_id ?? '');
  if (!ENVIRONMENT.test(environmentId)) fail('attestation environment id is invalid');
  let roleContract = null;
  if (schemaVersion === 2) {
    roleContract = validateRoleContract(receipt.role_contract, environmentId);
  } else if (receipt.role_contract !== undefined) {
    fail('legacy deployment attestation must not declare a role contract');
  }
  const roles = roleContract ? [...roleContract.roles] : [...CORE_ROLES];
  const namespace = singleLine(receipt.namespace, 'attestation namespace');
  const clusterContext = singleLine(receipt.cluster_context, 'attestation cluster context');
  const gitopsRevision = String(receipt.gitops_revision ?? '');
  if (!SHA.test(gitopsRevision)) fail('attestation GitOps revision is invalid');
  const sourceSha = String(receipt.source_sha ?? '');
  if (!SHA.test(sourceSha)) fail('attestation source SHA is invalid');
  const build = schemaVersion === 2
    ? validateBuildSource(receipt.build, sourceSha, receipt.build?.provenance_sha256)
    : null;
  // A role-selective attestation is additive to schema v2: `components`
  // records the authenticated per-role source/artifact identity and whether
  // that role was updated or retained. The top-level source/build are the
  // primary (updated) component, so the historical consumer contract for
  // `source_sha` and `build` keeps its meaning.
  let components = null;
  if (receipt.components !== undefined) {
    if (schemaVersion !== 2) fail('legacy deployment attestation must not declare components');
    if (!Array.isArray(receipt.components) || receipt.components.length !== roles.length) {
      fail('attestation components must name every registered role');
    }
    const componentByRole = new Map();
    for (const raw of receipt.components) {
      const roleName = role(raw?.role, 'attestation component role');
      if (!roles.includes(roleName)) {
        fail(roleName + ' attestation component is not part of the role contract');
      }
      if (componentByRole.has(roleName)) {
        fail('attestation contains duplicate ' + roleName + ' component');
      }
      const componentSource = String(raw.source_sha ?? '');
      if (!SHA.test(componentSource)) fail(roleName + ' component source SHA is invalid');
      const componentConfig = String(raw.build_config_digest ?? '');
      if (!DIGEST.test(componentConfig)) fail(roleName + ' component build config digest is invalid');
      if (raw.retained !== true && raw.retained !== false) {
        fail(roleName + ' component retained flag is invalid');
      }
      const componentBuild = validateBuildSource(
        raw.build, componentSource, raw.build?.provenance_sha256);
      if (componentBuild.kind !== 'nession_snapshot_build_source' ||
          componentBuild.source_sha !== componentSource ||
          componentBuild.build_config_digest !== componentConfig ||
          componentBuild.artifact_id !== raw.artifact_id) {
        fail(roleName + ' component identity disagrees with its build source');
      }
      componentByRole.set(roleName, {
        role: roleName,
        source_sha: componentSource,
        build_config_digest: componentConfig,
        artifact_id: componentBuild.artifact_id,
        retained: raw.retained,
        build: componentBuild,
      });
    }
    // An artifact ID is one immutable build identity: roles that share it
    // must agree on its source and config digest. A rollback may return the
    // updated role to the artifact the retained roles still hold, so sharing
    // the primary artifact is valid only with the same identity.
    const artifacts = new Map();
    for (const entry of componentByRole.values()) {
      const known = artifacts.get(entry.artifact_id);
      if (known && (known.source_sha !== entry.source_sha ||
          known.build_config_digest !== entry.build_config_digest)) {
        fail('artifact ' + entry.artifact_id + ' does not pin one component identity across its roles');
      }
      artifacts.set(entry.artifact_id, entry);
    }
    const updated = [...componentByRole.values()].filter((entry) => entry.retained === false);
    const retained = [...componentByRole.values()].filter((entry) => entry.retained === true);
    if (updated.length === 0 || retained.length === 0) {
      fail('component attestation requires both updated and retained roles');
    }
    const primary = updated[0];
    for (const entry of updated) {
      if (entry.source_sha !== primary.source_sha ||
          entry.build_config_digest !== primary.build_config_digest ||
          entry.artifact_id !== primary.artifact_id) {
        fail('updated roles must share one primary component identity');
      }
    }
    if (sourceSha !== primary.source_sha) {
      fail('attestation source SHA disagrees with the updated component');
    }
    if (!build || build.source_sha !== primary.build.source_sha ||
        build.build_config_digest !== primary.build.build_config_digest ||
        build.artifact_id !== primary.build.artifact_id ||
        build.artifact_digest !== primary.build.artifact_digest ||
        build.provenance_sha256 !== primary.build.provenance_sha256 ||
        build.head_sha !== primary.build.head_sha ||
        build.run_id !== primary.build.run_id ||
        build.run_attempt !== primary.build.run_attempt) {
      fail('attestation build disagrees with the updated component');
    }
    components = roles.map((roleName) => componentByRole.get(roleName));
  }
  const snapshotRoute = roleContract && registeredSnapshotRoute(environmentId, roleContract.overlays[0]);
  if (snapshotRoute && (namespace !== snapshotRoute.namespace || build?.kind !== 'nession_snapshot_build_source')) {
    fail('snapshot attestation requires the registered namespace and authenticated snapshot');
  }
  const observedAt = singleLine(receipt.observed_at, 'attestation observation timestamp');
  if (!Number.isFinite(Date.parse(observedAt))) fail('attestation observation timestamp is not ISO-8601');
  if (!Array.isArray(receipt.images)) fail('attestation images must be an array');
  if (!Array.isArray(receipt.workloads)) fail('attestation workloads must be an array');
  const images = new Map();
  for (const image of receipt.images) {
    const roleName = role(image?.role, 'attestation image role');
    if (!roles.includes(roleName)) fail(roleName + ' attestation image is not part of the role contract');
    if (images.has(roleName)) fail('attestation contains duplicate ' + roleName + ' image');
    const repository = singleLine(image.repository, roleName + ' attestation repository');
    if (!REPOSITORY.test(repository)) fail(roleName + ' attestation repository is invalid');
    const declaredRepository = singleLine(image.declared_repository, roleName + ' declared repository');
    if (!REPOSITORY.test(declaredRepository)) fail(roleName + ' declared repository is invalid');
    const tag = singleLine(image.tag, roleName + ' attestation tag');
    if (!TAG.test(tag) || !tag.startsWith(roleName + '-')) fail(roleName + ' attestation tag is invalid');
    const digest = singleLine(image.digest, roleName + ' attestation digest');
    if (!DIGEST.test(digest)) fail(roleName + ' attestation digest is invalid');
    const pinned = image.pinned_digest;
    if (build?.kind === 'nession_snapshot_build_source') {
      const identity = components?.find((entry) => entry.role === roleName) ?? build;
      if (declaredRepository !== GHCR || !DIGEST.test(pinned) || tag !== snapshotTag(roleName, identity)) {
        fail(roleName + ' snapshot attestation has invalid pinned image identity');
      }
    } else if (pinned !== undefined) {
      fail(roleName + ' legacy attestation has an unexpected pinned digest');
    }
    images.set(roleName, { repository, declared_repository: declaredRepository, tag, digest,
      ...(pinned ? { pinned_digest: pinned } : {}) });
  }
  for (const roleName of roles) {
    if (!images.has(roleName)) fail('attestation is missing the ' + roleName + ' image');
  }
  if (images.size !== roles.length) {
    fail('attestation contains an image outside the role contract');
  }
  const workloads = new Map();
  for (const workload of receipt.workloads) {
    const roleName = role(workload?.role, 'attestation workload role');
    if (!roles.includes(roleName)) fail(roleName + ' attestation workload is not part of the role contract');
    if (workloads.has(roleName)) fail('attestation contains duplicate ' + roleName + ' workload');
    if (workload.namespace !== namespace) fail(roleName + ' workload namespace disagrees with attestation');
    const name = singleLine(workload.name, roleName + ' workload name');
    if (snapshotRoute && name !== 'nession-' + roleName + snapshotRoute.name_suffix) {
      fail(roleName + ' workload name disagrees with the registered snapshot route');
    }
    const uid = singleLine(workload.uid, roleName + ' workload UID');
    const generation = workload.generation;
    const observedGeneration = workload.observed_generation;
    if (!Number.isSafeInteger(generation) || generation < 1) {
      fail(roleName + ' workload generation is invalid');
    }
    if (!Number.isSafeInteger(observedGeneration) || observedGeneration < generation) {
      fail(roleName + ' workload observed generation is stale');
    }
    if (workload.ready !== true) fail(roleName + ' workload is not ready');
    const image = images.get(roleName);
    if (workload.image !== declaredImage({
      repository: image.declared_repository, tag: image.tag, digest: image.pinned_digest,
    })) {
      fail(roleName + ' workload image disagrees with attestation image');
    }
    if (workload.image_id !== image.repository + '@' + image.digest) {
      fail(roleName + ' workload imageID disagrees with attestation digest');
    }
    if (workload.digest !== image.digest) {
      fail(roleName + ' workload digest disagrees with attestation image');
    }
    workloads.set(roleName, {
      role: roleName,
      name,
      namespace,
      uid,
      generation,
      observed_generation: observedGeneration,
      ready: true,
      image: workload.image,
      image_id: workload.image_id,
      declared_repository: image.declared_repository,
      repository: image.repository,
      digest: image.digest,
    });
  }
  for (const roleName of roles) {
    if (!workloads.has(roleName)) fail('attestation is missing the ' + roleName + ' workload');
  }
  if (workloads.size !== roles.length) {
    fail('attestation contains a workload outside the role contract');
  }
  // A role-selective rollout on the managed Issue lane is only meaningful
  // together with the storage it shares and the sampled rollout that actually
  // happened, so the trusted receipt carries both. They are not optional
  // extras that a producer could silently omit.
  const issueLane = Boolean(roleContract) &&
    lookupIssueEnvironmentTopology(environmentId)?.overlay_path === roleContract.overlays?.[0];
  if (issueLane && components && receipt.storage === undefined) {
    fail('role-selective attestation requires the shared storage identity');
  }
  if (issueLane && components && receipt.rollout_observation === undefined) {
    fail('role-selective attestation requires the sampled rollout observation');
  }
  const item = {
    schema_version: schemaVersion,
    kind: 'nession_deployment_attestation',
    status: 'Attested',
    environment_id: environmentId,
    namespace,
    cluster_context: clusterContext,
    gitops_revision: gitopsRevision,
    observed_at: new Date(Date.parse(observedAt)).toISOString(),
    source_sha: sourceSha,
    ...(roleContract ? { role_contract: roleContract } : {}),
    ...(build ? { build } : {}),
    ...(components ? { components } : {}),
    images: roles.map((roleName) => ({ role: roleName, ...images.get(roleName) })),
    workloads: roles.map((roleName) => workloads.get(roleName)),
    ...(receipt.remote_observation === undefined ? {} : {
      remote_observation: validateRemoteStagingObservation(receipt.remote_observation, {
        environment_id: environmentId,
        source_sha: sourceSha,
        gitops_revision: gitopsRevision,
        observed_at: new Date(Date.parse(observedAt)).toISOString(),
        role_contract: roleContract,
        workloads: roles.map((roleName) => workloads.get(roleName)),
      }),
    }),
  };
  if (receipt.storage !== undefined) {
    item.storage = validateStorageObservation(receipt.storage, {
      environment_id: environmentId, namespace,
    });
  }
  if (receipt.rollout_observation !== undefined) {
    item.rollout_observation = validateRolloutObservation(receipt.rollout_observation, item);
  }
  if (receipt.issue_deployment !== undefined) {
    item.issue_deployment = validateIssueDeploymentEvidence(receipt.issue_deployment, item);
  }
  return item;
}

function overlayFixture({ environmentId = 'staging', namespace = 'nession', suffix = '-staging', tags } = {}) {  const path = 'environments/' + environmentId + '/nession/kustomization.yaml';
  const image = (roleName) => 'ghcr.io/bestnathan/nession-' + roleName;
  const tag = (roleName) => (tags ? tags[roleName] : roleName + '-abcdef1');
  return {
    path,
    text: [
      'apiVersion: kustomize.config.k8s.io/v1beta1',
      'kind: Kustomization',
      'namespace: ' + namespace,
      'nameSuffix: ' + suffix,
      'commonLabels:',
      '  env: ' + environmentId,
      'resources:',
      '- ../../../base/nession',
      'images:',
      '- name: ' + image('agent'),
      '  newName: ghcr.io/bestnathan/nession',
      '  newTag: ' + tag('agent'),
      '- name: ' + image('server'),
      '  newName: ghcr.io/bestnathan/nession',
      '  newTag: ' + tag('server'),
      '- name: ' + image('ui'),
      '  newName: ghcr.io/bestnathan/nession',
      '  newTag: ' + tag('ui'),
      'patchesStrategicMerge:',
      '- patch-imagepullsecrets.yaml',
    ].join('\n'),
  };
}

function provenanceFixture(sourceSha, tags) {
  return {
    schema_version: 1,
    kind: 'nession_build_provenance',
    source_sha: sourceSha,
    images: Object.fromEntries(ROLES.map((roleName, index) => [roleName, {
      tag: tags ? tags[roleName] : roleName + '-' + sourceSha.slice(0, 7),
      digest: 'sha256:' + String(index + 1).repeat(64),
    }])),
  };
}

function observationFixture(overlay, provenance, { environmentId = 'staging', mutate } = {}) {
  const roles = overlay.roles ?? ROLES;
  const observation = {
    environment_id: environmentId,
    namespace: overlay.namespace,
    cluster_context: 'home-k8s',
    observed_at: '2026-10-24T16:00:00Z',
    workloads: roles.map((roleName) => ({
      role: roleName,
      name: overlay.expected_workloads[roleName],
      namespace: overlay.namespace,
      uid: 'uid-' + roleName,
      generation: 7,
      observed_generation: 7,
      ready: true,
      image: overlay.images[roleName].repository + ':' + overlay.images[roleName].tag,
      image_id: overlay.images[roleName].repository + '@' + provenance.images[roleName].digest,
      labels: { env: environmentId },
    })),
  };
  if (mutate) mutate(observation);
  return observation;
}

function mcpOverlayFixture({
  environmentId = 'staging', namespace = 'nession', tag = 'mcp-abcdef1',
  workload = 'nession-mcp-staging', envLabel = environmentId,
} = {}) {
  return {
    kustomizationPath: 'environments/' + environmentId + '/mcp/kustomization.yaml',
    deploymentPath: 'environments/' + environmentId + '/mcp/deployment.yaml',
    kustomizationText: [
      'apiVersion: kustomize.config.k8s.io/v1beta1',
      'kind: Kustomization',
      'namespace: ' + namespace,
      'commonLabels:',
      '  app: nession',
      '  env: ' + envLabel,
      'resources:',
      '- deployment.yaml',
      'images:',
      '- name: ghcr.io/bestnathan/nession-mcp',
      '  newName: ghcr.io/bestnathan/nession',
      '  newTag: ' + tag,
    ].join('\n'),
    deploymentText: [
      'apiVersion: apps/v1',
      'kind: Deployment',
      'metadata:',
      '  name: ' + workload,
      '  namespace: ' + namespace,
      '  labels:',
      '    app: nession',
      '    component: mcp',
      '    env: ' + envLabel,
      'spec:',
      '  replicas: 1',
    ].join('\n'),
  };
}

function stagingContractFixture(overrides = {}) {
  const mcp = mcpOverlayFixture(overrides);
  return parseEnvironmentContract({
    coreOverlayPath: 'environments/staging/nession/kustomization.yaml',
    coreOverlayText: overlayFixture().text,
    supplementalOverlays: [{
      role: 'mcp',
      kustomizationPath: mcp.kustomizationPath,
      kustomizationText: mcp.kustomizationText,
      deploymentPath: mcp.deploymentPath,
      deploymentText: mcp.deploymentText,
    }],
  });
}

function fourRoleProvenanceFixture(sourceSha) {
  const provenance = provenanceFixture(sourceSha);
  provenance.images.mcp = {
    tag: 'mcp-' + sourceSha.slice(0, 7), digest: 'sha256:' + '4'.repeat(64),
  };
  return provenance;
}

function buildSourceFixture(sourceSha) {
  return {
    schema_version: 1,
    kind: 'nession_staging_build_source',
    repository: 'BestNathan/nession',
    run_id: 46442568175,
    run_attempt: 1,
    workflow_id: 42,
    event: 'push',
    head_branch: 'staging',
    head_sha: sourceSha,
    path: '.github/workflows/release-staging.yml',
    artifact_id: 123456,
    artifact_name: 'nession-build-provenance',
    artifact_digest: 'sha256:' + 'e'.repeat(64),
  };
}

function snapshotManifestFixture(sourceSha, { recipe = 'a'.repeat(64), runId = 501, configSeed = 0 } = {}) {
  const identity = buildIdentity(sourceSha, 80 + configSeed, 16, 'sha256:' + recipe);
  return {
    schema_version: 2,
    kind: 'nession_build_provenance',
    repository: 'BestNathan/nession',
    ...identity,
    producer: { workflow_sha: 'c'.repeat(40), run_id: runId, run_attempt: 1 },
    images: Object.fromEntries(PUBLISHED_ROLES.map((roleName, index) => [roleName, {
      tag: snapshotTag(roleName, identity),
      digests: { [GHCR]: 'sha256:' + String(index + 1).repeat(64) },
      platform_digests: {
        [GHCR]: {
          amd64: 'sha256:' + String(index + 1).repeat(64),
          arm64: 'sha256:' + String(index + 5).repeat(64),
        },
      },
    }])),
  };
}

function snapshotBuildSourceFixture(manifest, artifactId, artifactDigest, manifestSha256) {
  return {
    schema_version: 1,
    kind: 'nession_snapshot_build_source',
    repository: 'BestNathan/nession',
    source_sha: manifest.source_sha,
    build_config_digest: manifest.build_config_digest,
    run_id: manifest.producer.run_id,
    run_attempt: manifest.producer.run_attempt,
    workflow_id: 42,
    head_sha: manifest.producer.workflow_sha,
    event: 'workflow_dispatch',
    head_branch: 'main',
    path: SNAPSHOT_WORKFLOW,
    artifact_id: artifactId,
    artifact_name: artifactName(manifest),
    artifact_digest: artifactDigest,
    provenance_sha256: manifestSha256,
  };
}

function componentProvenanceFixture({ updatedSha, retainedSha, updatedRoles = ['server'], rollback = false }) {
  // A rollback returns the updated role to the authenticated artifact the
  // retained roles still hold: the "updated" component is the prior build
  // identity, not a new one.
  const updatedManifest = rollback
    ? snapshotManifestFixture(retainedSha, { recipe: 'b'.repeat(64), runId: 401 })
    : snapshotManifestFixture(updatedSha, { recipe: 'a'.repeat(64), runId: 501 });
  const retainedManifest = snapshotManifestFixture(retainedSha, { recipe: 'b'.repeat(64), runId: 401 });
  const components = {};
  for (const roleName of CORE_ROLES) {
    const updated = updatedRoles.includes(roleName);
    const fresh = updated && !rollback;
    const manifest = fresh ? updatedManifest : retainedManifest;
    const artifactId = fresh ? 900 : 800;
    const artifactDigest = 'sha256:' + (fresh ? 'd' : 'e').repeat(64);
    const manifestSha256 = (fresh ? '1' : '2').repeat(64);
    components[roleName] = {
      artifact_id: artifactId,
      artifact_digest: artifactDigest,
      manifest_sha256: manifestSha256,
      manifest,
      build_source: snapshotBuildSourceFixture(manifest, artifactId, artifactDigest, manifestSha256),
    };
  }
  return {
    schema_version: 1,
    kind: 'nession_component_build_provenance',
    source_sha: rollback ? retainedSha : updatedSha,
    components,
  };
}

function componentOverlayFixture({
  updatedSha, retainedSha, updatedRoles = ['server'], rollback = false,
  namespace = 'nession-staging-01', suffix = '-staging-01', envLabel = 'staging-01',
  path = 'environments/staging-01/isolated/kustomization.yaml',
}) {
  const updatedManifest = rollback
    ? snapshotManifestFixture(retainedSha, { recipe: 'b'.repeat(64), runId: 401 })
    : snapshotManifestFixture(updatedSha, { recipe: 'a'.repeat(64), runId: 501 });
  const retainedManifest = snapshotManifestFixture(retainedSha, { recipe: 'b'.repeat(64), runId: 401 });
  const updated = new Set(updatedRoles);
  const image = (roleName) => {
    const manifest = updated.has(roleName) ? updatedManifest : retainedManifest;
    return [
      '  - name: ghcr.io/bestnathan/nession-' + roleName,
      '    newName: ghcr.io/bestnathan/nession',
      '    newTag: ' + manifest.images[roleName].tag,
      '    digest: ' + manifest.images[roleName].digests[GHCR],
    ];
  };
  const lines = [
    'apiVersion: kustomize.config.k8s.io/v1beta1',
    'kind: Kustomization',
    'namespace: ' + namespace,
    'nameSuffix: ' + suffix,
    'labels:',
    '  - pairs:',
    '      env: ' + envLabel,
    'resources:',
    '- ../../../base/nession',
    'images:',
    ...CORE_ROLES.flatMap(image),
  ];
  const annotation = (key, value) => lines.push('  ' + key + ': ' + value);
  lines.push('commonAnnotations:');
  annotation('nession.dev/snapshot-artifact-id', rollback ? '"800"' : '"900"');
  for (const roleName of CORE_ROLES) {
    if (updated.has(roleName)) continue;
    annotation('nession.dev/snapshot-artifact-id-' + roleName, '"800"');
  }
  annotation('nession.dev/updated-roles', updatedRoles.join(','));
  return { path, text: lines.join('\n') };
}

function componentObservationFixture(overlay, provenance) {
  return {
    environment_id: overlay.environment_id,
    namespace: overlay.namespace,
    cluster_context: 'home-k8s',
    observed_at: '2026-10-24T16:00:00Z',
    workloads: CORE_ROLES.map((roleName) => {
      const component = provenance.components[roleName];
      return {
        role: roleName,
        name: overlay.expected_workloads[roleName],
        namespace: overlay.namespace,
        uid: 'uid-' + roleName,
        generation: 7,
        observed_generation: 7,
        ready: true,
        image: overlay.images[roleName].repository + ':' + overlay.images[roleName].tag +
          '@' + overlay.images[roleName].digest,
        image_id: overlay.images[roleName].repository + '@' + component.manifest.images[roleName].digests[GHCR],
        labels: { env: overlay.env_label },
      };
    }),
  };
}

function selfTest() {
  const sourceSha = 'abcdef1' + 'a'.repeat(33);
  const overlayFixtureObject = overlayFixture();
  const overlay = parseEnvironmentOverlay(overlayFixtureObject.path, overlayFixtureObject.text);
  assert.equal(overlay.environment_id, 'staging');
  assert.equal(overlay.namespace, 'nession');
  assert.equal(overlay.name_suffix, '-staging');
  assert.equal(overlay.env_label, 'staging');
  assert.deepEqual(overlay.expected_workloads, {
    agent: 'nession-agent-staging', server: 'nession-server-staging', ui: 'nession-ui-staging',
  });
  assert.equal(overlay.images.server.tag, 'server-abcdef1');

  const provenance = provenanceFixture(sourceSha);
  const observation = observationFixture(overlay, provenance);
  const receipt = attestDeployment({
    overlay, provenance, gitopsRevision: 'b'.repeat(40), observation,
  });
  assert.equal(receipt.status, 'Attested');
  assert.equal(receipt.source_sha, sourceSha);
  assert.equal(receipt.images.length, 3);
  assert.equal(receipt.workloads.length, 3);
  assert.equal(receipt.images.find((image) => image.role === 'server').digest,
    provenance.images.server.digest);

  // #3953: four published images may authenticate only the three actual
  // workloads. The optional MCP record is verified, not silently discarded.
  const publishedProvenance = structuredClone(provenance);
  publishedProvenance.images.mcp = {
    tag: 'mcp-abcdef1', digest: 'sha256:' + '4'.repeat(64),
  };
  assert.deepEqual(Object.keys(validateProvenance(publishedProvenance).images).sort(),
    ['agent', 'mcp', 'server', 'ui']);
  const publishedReceipt = attestDeployment({
    overlay, provenance: publishedProvenance, gitopsRevision: 'b'.repeat(40), observation,
  });
  assert.deepEqual(publishedReceipt, receipt);

  // Durable-store validation must preserve the same binding without the
  // original overlay/provenance/cluster inputs.
  const validated = validateAttestation(receipt);
  assert.equal(validated.source_sha, sourceSha);
  assert.equal(validated.workloads[1].digest, provenance.images.server.digest);
  const badReceipt = (mutate, pattern) => {
    const copy = structuredClone(receipt);
    mutate(copy);
    assert.throws(() => validateAttestation(copy), pattern);
  };
  badReceipt((copy) => { copy.kind = 'other'; }, /unsupported deployment attestation schema/);
  badReceipt((copy) => { copy.status = 'Pending'; }, /not Attested/);
  badReceipt((copy) => { copy.environment_id = 'Bad_Env'; }, /environment id is invalid/);
  badReceipt((copy) => { copy.gitops_revision = 'x'.repeat(40); }, /GitOps revision/);
  badReceipt((copy) => { copy.source_sha = 'x'.repeat(40); }, /source SHA is invalid/);
  badReceipt((copy) => { copy.observed_at = 'not-a-time'; }, /ISO-8601/);
  badReceipt((copy) => { copy.images.pop(); }, /missing the ui image/);
  badReceipt((copy) => { copy.images.push({ ...copy.images[1] }); }, /duplicate server image/);
  badReceipt((copy) => { copy.images[1].digest = 'sha256:' + 'f'.repeat(64); },
    /workload imageID disagrees/);
  badReceipt((copy) => { copy.workloads.pop(); }, /missing the ui workload/);
  badReceipt((copy) => { copy.workloads[1].ready = false; }, /not ready/);
  badReceipt((copy) => { copy.workloads[1].observed_generation = 1; }, /stale/);
  badReceipt((copy) => { copy.workloads[1].namespace = 'nession-staging-01'; }, /namespace disagrees/);
  badReceipt((copy) => { copy.workloads[2].role = 'server'; }, /duplicate server workload/);

  // A version tag is valid only when trusted provenance binds it to a source SHA.
  const productionOverlay = parseEnvironmentOverlay(
    'environments/production/nession/kustomization.yaml',
    overlayFixture({ environmentId: 'production', namespace: 'nession', suffix: '', tags: {
      agent: 'agent-0.35.0', server: 'server-0.35.0', ui: 'ui-0.35.0',
    } }).text);
  const productionProvenance = provenanceFixture(sourceSha, {
    agent: 'agent-0.35.0', server: 'server-0.35.0', ui: 'ui-0.35.0',
  });
  const productionReceipt = attestDeployment({
    overlay: productionOverlay,
    provenance: productionProvenance,
    gitopsRevision: 'b'.repeat(40),
    observation: observationFixture(productionOverlay, productionProvenance, { environmentId: 'production' }),
  });
  assert.equal(productionReceipt.environment_id, 'production');

  // A registry mirror may publish a different index digest than the build
  // registry. Provenance lists both, and the observed imageID selects the
  // repository that is actually running.
  const MIRROR = 'crpi-ck06yio90i1ttwlz.cn-beijing.personal.cr.aliyuncs.com/n_public/nession';
  const mirrorProvenance = provenanceFixture(sourceSha);
  ROLES.forEach((roleName, index) => {
    mirrorProvenance.images[roleName] = {
      tag: roleName + '-abcdef1',
      digests: {
        'ghcr.io/bestnathan/nession': mirrorProvenance.images[roleName].digest,
        [MIRROR]: 'sha256:' + String(index + 4).repeat(64),
      },
    };
  });
  const mirrorObservation = structuredClone(observation);
  for (const workload of mirrorObservation.workloads) {
    workload.image_id = MIRROR + '@' +
      mirrorProvenance.images[workload.role].digests[MIRROR];
  }
  const mirrorReceipt = attestDeployment({
    overlay, provenance: mirrorProvenance, gitopsRevision: 'b'.repeat(40),
    observation: mirrorObservation,
  });
  assert.equal(mirrorReceipt.images[0].repository, MIRROR);
  assert.equal(mirrorReceipt.images[0].declared_repository, 'ghcr.io/bestnathan/nession');
  assert.equal(validateAttestation(mirrorReceipt).source_sha, sourceSha);

  const unknownRegistry = structuredClone(mirrorObservation);
  unknownRegistry.workloads[1].image_id = 'unknown.example.com/x@sha256:' + '7'.repeat(64);
  assert.throws(() => attestDeployment({
    overlay, provenance: mirrorProvenance, gitopsRevision: 'b'.repeat(40),
    observation: unknownRegistry,
  }), /registry is not part of the trusted provenance/);
  const wrongMirrorDigest = structuredClone(mirrorObservation);
  wrongMirrorDigest.workloads[1].image_id = MIRROR + '@sha256:' + '8'.repeat(64);
  assert.throws(() => attestDeployment({
    overlay, provenance: mirrorProvenance, gitopsRevision: 'b'.repeat(40),
    observation: wrongMirrorDigest,
  }), /does not match the immutable provenance digest/);
  const mixedProvenance = structuredClone(mirrorProvenance);
  mixedProvenance.images.ui.digest = 'sha256:' + '9'.repeat(64);
  assert.throws(() => validateProvenance(mixedProvenance), /must not mix digest and digests/);

  const clone = (value) => structuredClone(value);
  const reject = (mutate, pattern) => {
    const nextOverlay = clone(overlay);
    const nextProvenance = clone(provenance);
    const nextObservation = clone(observation);
    mutate({ overlay: nextOverlay, provenance: nextProvenance, observation: nextObservation });
    assert.throws(() => attestDeployment({
      overlay: nextOverlay, provenance: nextProvenance,
      gitopsRevision: 'b'.repeat(40), observation: nextObservation,
    }), pattern);
  };

  assert.throws(() => resolveEnvironment('staging-02', ['staging', 'staging-01']), /not registered/);
  assert.throws(() => resolveEnvironment('staging', []), /inventory is required/);
  assert.equal(resolveEnvironment('staging-01', ['staging', 'staging-01']), 'staging-01');
  assert.throws(() => environmentOverlayPath('Staging_01'), /invalid/);
  assert.equal(environmentOverlayPath('staging-01'), 'environments/staging-01/nession/kustomization.yaml');
  const isolatedPath = 'environments/staging-01/isolated/kustomization.yaml';
  assert.equal(snapshotEnvironmentOverlayPath('staging-01', 'staging-01'), issueEnvironmentOverlayPath('staging-01'));
  assert.equal(snapshotEnvironmentOverlayPath('staging', 'staging-01'), environmentOverlayPath('staging'));
  assert.throws(() => snapshotEnvironmentOverlayPath('staging-01', ''), /approved isolated staging-01/);
  assert.throws(() => snapshotEnvironmentOverlayPath('staging-02', 'staging-01'), /registered/);
  assert.throws(() => snapshotEnvironmentOverlayPath('production', 'staging-01'), /registered/);
  const isolatedOverlay = overlayFixture({
    environmentId: 'staging-01', namespace: 'nession-staging-01', suffix: '-staging-01',
  });
  const isolatedContract = parseEnvironmentContract({
    coreOverlayPath: isolatedPath,
    coreOverlayText: isolatedOverlay.text.replace('commonLabels:\n  env:', 'labels:\n  - pairs:\n      env:'),
  });
  assert.equal(isolatedContract.namespace, 'nession-staging-01');
  assert.equal(isolatedContract.env_label, 'staging-01');
  assert.deepEqual(validateRoleContract(isolatedContract.role_contract, 'staging-01').overlays, [isolatedPath]);
  assert.throws(() => validateRoleContract(isolatedContract.role_contract, 'staging'), /registered staging role/);
  assert.throws(() => parseEnvironmentContract({
    coreOverlayPath: isolatedPath, coreOverlayText: isolatedOverlay.text.replace('namespace: nession-staging-01', 'namespace: nession'),
  }), /registered namespace/);
  assert.throws(() => parseEnvironmentContract({
    coreOverlayPath: 'environments/staging/isolated/kustomization.yaml', coreOverlayText: isolatedOverlay.text,
  }), /not the registered overlay/);
  assert.throws(() => parseEnvironmentOverlay('environments/staging/other.yaml', overlayFixtureObject.text),
    /not a trusted environment/);
  assert.throws(() => parseEnvironmentOverlay(overlayFixtureObject.path,
    overlayFixtureObject.text.replace('- name: ghcr.io/bestnathan/nession-ui\n  newName: ghcr.io/bestnathan/nession\n  newTag: ui-abcdef1\n', '')),
  /missing the ui image/);
  assert.throws(() => parseEnvironmentOverlay(overlayFixtureObject.path,
    overlayFixtureObject.text.replace('newTag: server-abcdef1', 'newTag: agent-abcdef1')),
  /not role-scoped/);

  reject(({ observation: next }) => { next.environment_id = 'staging-01'; }, /environment does not match/);
  reject(({ observation: next }) => { next.namespace = 'nession-staging-01'; }, /namespace does not match/);
  reject(({ observation: next }) => { next.cluster_context = ''; }, /cluster context/);
  reject(({ observation: next }) => { next.observed_at = 'not-a-time'; }, /ISO-8601/);
  reject(({ observation: next }) => { next.workloads.pop(); }, /missing the ui workload/);
  reject(({ observation: next }) => { next.workloads[1].name = 'nession-server'; }, /name does not match/);
  reject(({ observation: next }) => { next.workloads[1].namespace = 'nession-staging-01'; }, /namespace does not match/);
  reject(({ observation: next }) => { next.workloads[1].labels.env = 'staging-01'; }, /env label/);
  reject(({ observation: next }) => { next.workloads[1].ready = false; }, /not ready/);
  reject(({ observation: next }) => { next.workloads[1].observed_generation = 6; }, /stale/);
  reject(({ observation: next }) => { next.workloads[1].uid = ''; }, /UID/);
  reject(({ observation: next }) => { next.workloads[1].image = next.workloads[1].image.replace('abcdef1', 'abcdef2'); },
    /image tag does not match/);
  reject(({ observation: next }) => { next.workloads[1].image_id = 'ghcr.io/bestnathan/nession@sha256:' + 'f'.repeat(64); },
    /imageID does not match/);
  reject(({ observation: next }) => { next.workloads[2].role = 'server'; }, /duplicate server workload/);
  reject(({ provenance: next }) => { next.source_sha = 'a'.repeat(39); }, /40-character hex SHA/);
  reject(({ provenance: next }) => { delete next.images.ui; }, /missing the ui image/);
  reject(({ provenance: next }) => { next.images.ui.digest = 'sha256:short'; }, /immutable sha256 digest/);
  reject(({ provenance: next }) => { next.images.ui.tag = 'ui-deadbee'; }, /does not match the provenance source SHA/);
  reject(({ overlay: next }) => { next.images.ui.tag = 'ui-abcdef2'; }, /disagrees with build provenance/);
  reject(({ provenance: next }) => {
    next.images.mcp = { tag: 'mcp-abcdef1', digest: 'sha256:' + '4'.repeat(64) };
    next.images.unapproved = { tag: 'unapproved-abcdef1', digest: 'sha256:' + '5'.repeat(64) };
  }, /unknown image role/);
  reject(({ provenance: next }) => { next.images.mcp = null; }, /invalid mcp image/);
  reject(({ provenance: next }) => {
    next.images.mcp = { tag: 'mcp-abcdef1', digest: 'sha256:short' };
  }, /mcp provenance digest is not an immutable sha256 digest/);
  reject(({ provenance: next }) => {
    next.images.mcp = { tag: 'mcp-deadbee', digest: 'sha256:' + '4'.repeat(64) };
  }, /mcp tag does not match the provenance source SHA/);
  reject(({ provenance: next }) => { next.kind = 'unknown'; }, /unsupported build provenance schema/);

  assert.throws(() => attestDeployment({
    overlay, provenance, gitopsRevision: 'not-a-sha', observation,
  }), /GitOps revision/);

  // #4798: Staging is a separately registered core + MCP role contract. A
  // versioned receipt binds both overlays at one GitOps revision and all four
  // live workloads; legacy three-role receipts remain readable but cannot
  // satisfy this contract.
  const stagingContract = stagingContractFixture();
  assert.deepEqual(stagingContract.roles, ['agent', 'server', 'ui', 'mcp']);
  assert.equal(stagingContract.expected_workloads.mcp, 'nession-mcp-staging');
  assert.deepEqual(stagingContract.role_contract.overlays, [
    'environments/staging/nession/kustomization.yaml',
    'environments/staging/mcp/kustomization.yaml',
    'environments/staging/mcp/deployment.yaml',
  ]);
  const fourProvenance = fourRoleProvenanceFixture(sourceSha);
  const fourObservation = observationFixture(stagingContract, fourProvenance);
  const fourReceipt = attestDeployment({
    overlay: stagingContract,
    provenance: fourProvenance,
    gitopsRevision: 'b'.repeat(40),
    observation: fourObservation,
    buildSource: buildSourceFixture(sourceSha),
    provenanceSha256: 'f'.repeat(64),
  });
  assert.equal(fourReceipt.schema_version, 2);
  assert.deepEqual(fourReceipt.role_contract.roles, ['agent', 'server', 'ui', 'mcp']);
  assert.equal(fourReceipt.images.length, 4);
  assert.equal(fourReceipt.workloads.length, 4);
  assert.equal(fourReceipt.build.artifact_name, 'nession-build-provenance');
  assert.equal(fourReceipt.build.provenance_sha256, 'f'.repeat(64));
  const validatedFour = validateAttestation(fourReceipt);
  assert.deepEqual(validatedFour.role_contract.roles, ['agent', 'server', 'ui', 'mcp']);
  assert.throws(() => validateAttestation({
    ...fourReceipt, environment_id: 'staging-01', role_contract: isolatedContract.role_contract,
  }), /requires the registered namespace and authenticated snapshot/);
  assert.equal(validatedFour.images.length, 4);
  assert.equal(validatedFour.workloads.length, 4);
  assert.equal(validatedFour.build.artifact_digest, fourReceipt.build.artifact_digest);
  assert.equal(validateAttestation(receipt).role_contract, undefined,
    'legacy three-role receipts stay readable without a four-role contract');

  const fourReject = (mutate, pattern) => {
    const nextOverlay = structuredClone(stagingContract);
    const nextProvenance = structuredClone(fourProvenance);
    const nextObservation = structuredClone(fourObservation);
    const nextBuild = structuredClone(buildSourceFixture(sourceSha));
    mutate({
      overlay: nextOverlay, provenance: nextProvenance,
      observation: nextObservation, build: nextBuild,
    });
    assert.throws(() => attestDeployment({
      overlay: nextOverlay, provenance: nextProvenance,
      gitopsRevision: 'b'.repeat(40), observation: nextObservation,
      buildSource: nextBuild, provenanceSha256: 'f'.repeat(64),
    }), pattern);
  };
  fourReject(({ provenance: next }) => { delete next.images.mcp; },
    /build provenance is missing the mcp image/);
  fourReject(({ overlay: next }) => { next.images.mcp.tag = 'mcp-abcdef2'; },
    /mcp deployed tag disagrees with build provenance/);
  fourReject(({ observation: next }) => { next.workloads.pop(); },
    /missing the mcp workload/);
  fourReject(({ observation: next }) => { next.workloads[3].name = 'nession-mcp'; },
    /mcp workload name does not match/);
  fourReject(({ observation: next }) => {
    next.workloads.push(structuredClone(next.workloads[3]));
  }, /duplicate mcp workload/);
  fourReject(({ observation: next }) => {
    next.workloads[3].image_id = 'ghcr.io/bestnathan/nession@sha256:' + '9'.repeat(64);
  }, /mcp workload imageID does not match/);
  fourReject(({ observation: next }) => { next.workloads[3].ready = false; },
    /mcp workload is not ready/);
  fourReject(({ observation: next }) => {
    next.workloads[3].role = 'worker';
  }, /not an approved workload role/);
  fourReject(({ build: next }) => { next.head_sha = 'a'.repeat(40); },
    /build source SHA disagrees/);
  fourReject(({ build: next }) => { next.path = '.github/workflows/other.yml'; },
    /build source workflow path/);
  fourReject(({ build: next }) => { next.artifact_name = 'other'; },
    /build source artifact/);
  fourReject(({ build: next }) => { next.artifact_digest = 'sha256:short'; },
    /artifact digest/);
  fourReject(({ build: next }) => { next.run_id = 0; }, /build source run_id/);
  assert.throws(() => attestDeployment({
    overlay: stagingContract, provenance: fourProvenance,
    gitopsRevision: 'b'.repeat(40), observation: fourObservation,
  }), /requires trusted build provenance/);
  assert.throws(() => attestDeployment({
    overlay: stagingContract, provenance: fourProvenance,
    gitopsRevision: 'b'.repeat(40), observation: fourObservation,
    buildSource: buildSourceFixture(sourceSha), provenanceSha256: 'short',
  }), /build provenance digest is invalid/);

  // A staging contract cannot be resolved from the core overlay alone, and a
  // supplemental overlay cannot widen a lane whose contract has no MCP role.
  assert.throws(() => parseEnvironmentContract({
    coreOverlayPath: overlayFixture().path,
    coreOverlayText: overlayFixture().text,
  }), /requires exactly 1 supplemental/);
  const staging01 = overlayFixture({
    environmentId: 'staging-01', namespace: 'nession', suffix: '-staging-01',
  });
  const staging01Contract = parseEnvironmentContract({
    coreOverlayPath: staging01.path, coreOverlayText: staging01.text,
  });
  assert.deepEqual(staging01Contract.roles, ['agent', 'server', 'ui']);
  assert.equal(staging01Contract.role_contract.roles.length, 3);
  const mcpFixture = mcpOverlayFixture();
  assert.throws(() => parseEnvironmentContract({
    coreOverlayPath: staging01.path,
    coreOverlayText: staging01.text,
    supplementalOverlays: [{
      role: 'mcp',
      kustomizationPath: mcpFixture.kustomizationPath,
      kustomizationText: mcpFixture.kustomizationText,
      deploymentPath: mcpFixture.deploymentPath,
      deploymentText: mcpFixture.deploymentText,
    }],
  }), /requires exactly 0 supplemental/);
  assert.throws(() => parseEnvironmentContract({
    coreOverlayPath: overlayFixture().path,
    coreOverlayText: overlayFixture().text,
    supplementalOverlays: [{
      role: 'mcp',
      kustomizationPath: 'environments/staging/mcp/other.yaml',
      kustomizationText: mcpFixture.kustomizationText,
      deploymentPath: mcpFixture.deploymentPath,
      deploymentText: mcpFixture.deploymentText,
    }],
  }), /registered contract path/);
  const badMcpNamespace = mcpOverlayFixture({ namespace: 'nession-staging-01' });
  assert.throws(() => parseEnvironmentContract({
    coreOverlayPath: overlayFixture().path,
    coreOverlayText: overlayFixture().text,
    supplementalOverlays: [{
      role: 'mcp',
      kustomizationPath: badMcpNamespace.kustomizationPath,
      kustomizationText: badMcpNamespace.kustomizationText,
      deploymentPath: badMcpNamespace.deploymentPath,
      deploymentText: badMcpNamespace.deploymentText,
    }],
  }), /namespace disagrees with the core overlay/);
  assert.throws(() => parseMcpOverlay({
    kustomizationPath: mcpOverlayFixture({ tag: 'agent-abcdef1' }).kustomizationPath,
    kustomizationText: mcpOverlayFixture({ tag: 'agent-abcdef1' }).kustomizationText,
    deploymentPath: mcpOverlayFixture({ tag: 'agent-abcdef1' }).deploymentPath,
    deploymentText: mcpOverlayFixture({ tag: 'agent-abcdef1' }).deploymentText,
  }), /not role-scoped/);
  assert.throws(() => validateRoleContract(
    { ...fourReceipt.role_contract, roles: ['agent', 'server', 'ui'] }, 'staging'),
  /does not match the registered staging role inventory/);
  assert.throws(() => validateRoleContract(fourReceipt.role_contract, 'staging-01'),
  /does not match the registered staging-01 role inventory/);
  const threeRoleV2 = structuredClone(fourReceipt);
  threeRoleV2.role_contract.roles = ['agent', 'server', 'ui'];
  threeRoleV2.images = threeRoleV2.images.slice(0, 3);
  threeRoleV2.workloads = threeRoleV2.workloads.slice(0, 3);
  assert.throws(() => validateAttestation(threeRoleV2),
    /does not match the registered staging role inventory/);
  const legacyWithContract = structuredClone(receipt);
  legacyWithContract.role_contract = stagingContract.role_contract;
  assert.throws(() => validateAttestation(legacyWithContract),
    /legacy deployment attestation must not declare a role contract/);

  // #5169: role-selective component identity. The updated Server is
  // authenticated from a new snapshot artifact while Agent/UI retain the prior
  // artifact and are never restarted. Every role keeps its own immutable
  // source/config/artifact identity in both the overlay annotation and the
  // receipt; the global annotation stays the primary (updated) artifact.
  const retainedSha = '0'.repeat(7) + 'd'.repeat(33);
  const componentOverlayObject = componentOverlayFixture({ updatedSha: sourceSha, retainedSha });
  const componentProvenance = componentProvenanceFixture({ updatedSha: sourceSha, retainedSha });
  const componentOverlay = parseEnvironmentContract({
    coreOverlayPath: componentOverlayObject.path,
    coreOverlayText: componentOverlayObject.text,
  });
  const componentReference = snapshotOverlayReference(componentOverlay, componentOverlayObject.text);
  assert.equal(componentReference.selective, true);
  assert.deepEqual(componentReference.updated_roles, ['server']);
  assert.equal(componentReference.artifact_id, 900);
  assert.equal(componentReference.source_sha, sourceSha);
  assert.equal(componentReference.build_config_digest.length, 71);
  assert.deepEqual(
    Object.fromEntries(Object.entries(componentReference.roles).map(([role, entry]) => [role, entry.artifact_id])),
    { agent: 800, server: 900, ui: 800 });
  assert.equal(componentReference.roles.agent.source_sha, retainedSha);

  const componentObservation = componentObservationFixture(componentOverlay, componentProvenance);
  const componentReceipt = attestDeployment({
    overlay: componentOverlay,
    provenance: componentProvenance,
    gitopsRevision: 'b'.repeat(40),
    observation: componentObservation,
    updatedRoles: componentReference.updated_roles,
  });
  assert.equal(componentReceipt.schema_version, 2);
  assert.equal(componentReceipt.source_sha, sourceSha);
  assert.equal(componentReceipt.build.artifact_id, 900);
  assert.deepEqual(componentReceipt.components.map((entry) => [entry.role, entry.retained]),
    [['agent', true], ['server', false], ['ui', true]]);
  assert.equal(componentReceipt.components[0].source_sha, retainedSha);
  assert.equal(componentReceipt.components[0].build.artifact_id, 800);
  assert.equal(componentReceipt.components[1].artifact_id, 900);
  const validatedComponent = validateAttestation(componentReceipt);
  assert.deepEqual(validatedComponent.components, componentReceipt.components);
  assert.equal(validatedComponent.source_sha, sourceSha);
  assert.equal(validatedComponent.build.artifact_id, 900);

  // Rollback: the Server returns to the authenticated artifact the retained
  // Agent/UI still hold. The overlay is still role-selective even though every
  // role now pins one artifact, and the receipt records the Server's own prior
  // component identity instead of inferring it from the retained Agent's
  // source SHA.
  const rollbackOverlayObject = componentOverlayFixture({
    updatedSha: sourceSha, retainedSha, rollback: true,
  });
  const rollbackProvenance = componentProvenanceFixture({
    updatedSha: sourceSha, retainedSha, rollback: true,
  });
  const rollbackOverlay = parseEnvironmentContract({
    coreOverlayPath: rollbackOverlayObject.path,
    coreOverlayText: rollbackOverlayObject.text,
  });
  const rollbackReference = snapshotOverlayReference(rollbackOverlay, rollbackOverlayObject.text);
  assert.equal(rollbackReference.selective, true);
  assert.deepEqual(rollbackReference.updated_roles, ['server']);
  assert.equal(rollbackReference.artifact_id, 800);
  assert.equal(rollbackReference.source_sha, retainedSha);
  assert.deepEqual(
    Object.fromEntries(Object.entries(rollbackReference.roles).map(([role, entry]) => [role, entry.artifact_id])),
    { agent: 800, server: 800, ui: 800 });
  const rollbackObservation = componentObservationFixture(rollbackOverlay, rollbackProvenance);
  const rollbackReceipt = attestDeployment({
    overlay: rollbackOverlay,
    provenance: rollbackProvenance,
    gitopsRevision: 'b'.repeat(40),
    observation: rollbackObservation,
    updatedRoles: rollbackReference.updated_roles,
  });
  assert.equal(rollbackReceipt.schema_version, 2);
  assert.equal(rollbackReceipt.source_sha, retainedSha);
  assert.equal(rollbackReceipt.build.artifact_id, 800);
  assert.deepEqual(rollbackReceipt.components.map((entry) => [entry.role, entry.retained, entry.artifact_id]),
    [['agent', true, 800], ['server', false, 800], ['ui', true, 800]]);
  const validatedRollback = validateAttestation(rollbackReceipt);
  assert.deepEqual(validatedRollback.components, rollbackReceipt.components);

  // The managed Issue lane binds the measured shared claim and every rollout
  // sample. Durable re-validation must require both and refuse any retained
  // pod that changed or stopped being ready inside the series.
  const issueOverlayObject = componentOverlayFixture({
    updatedSha: sourceSha, retainedSha,
    namespace: 'nession', suffix: '-staging-01-isolated', envLabel: 'staging-01-isolated',
    path: 'environments/staging-01/shared-rwx/kustomization.yaml',
  });
  const issueOverlay = parseEnvironmentContract({
    coreOverlayPath: issueOverlayObject.path,
    coreOverlayText: issueOverlayObject.text,
  });
  const issueObservation = componentObservationFixture(issueOverlay, componentProvenance);
  const issueStorage = {
    schema_version: 1, kind: 'nession_issue_storage_observation',
    claim: 'nession-server-data-staging',
    claim_uid: '1db5c367-f619-4795-b7d8-70230c39c4f7',
    volume_name: 'nession-nfs-staging-server',
    volume_uid: '5bb28700-da22-4469-90d7-e304acd2e09e',
    phase: 'Bound', access_modes: ['ReadWriteMany'],
  };
  const issueWorkloads = () => CORE_ROLES.map((roleName) => {
    const workload = issueObservation.workloads.find((entry) => entry.role === roleName);
    return {
      role: roleName, name: workload.name, uid: workload.uid,
      generation: 7, observed_generation: 7, replicas: 1, ready_replicas: 1,
      available_replicas: 1, updated_replicas: 1,
      strategy: { type: 'RollingUpdate', max_surge: '1', max_unavailable: '0' },
      pods: [{
        name: 'pod-' + roleName, uid: 'pod-' + roleName,
        created_at: '2026-10-24T15:59:00.000Z', deleted_at: null,
        ready: true, phase: 'Running', reason: null,
        digest: workload.image_id.split('@')[1],
      }],
    };
  });
  const issueSample = (at, attempt, workloads = issueWorkloads()) => ({ at, attempt, workloads });
  const issueRollout = (samples) => ({
    schema_version: 1, kind: 'nession_rollout_observation', samples,
  });
  const issueReceipt = attestDeployment({
    overlay: issueOverlay, provenance: componentProvenance, gitopsRevision: 'b'.repeat(40),
    observation: issueObservation, updatedRoles: ['server'],
    storage: issueStorage,
    rolloutObservation: issueRollout([issueSample('2026-10-24T15:59:30.000Z', 1)]),
  });
  assert.equal(issueReceipt.storage.claim_uid, issueStorage.claim_uid);
  assert.equal(issueReceipt.rollout_observation.samples.length, 1);
  assert.deepEqual(validateAttestation(issueReceipt).rollout_observation.samples[0].workloads
    .map((entry) => entry.role), CORE_ROLES);
  // The additive contract stays closed: a stored selective receipt cannot drop
  // either live evidence document.
  const missingStorage = structuredClone(issueReceipt);
  delete missingStorage.storage;
  assert.throws(() => validateAttestation(missingStorage),
    /role-selective attestation requires the shared storage identity/);
  const missingRollout = structuredClone(issueReceipt);
  delete missingRollout.rollout_observation;
  assert.throws(() => validateAttestation(missingRollout),
    /role-selective attestation requires the sampled rollout observation/);
  // A retained pod restart anywhere in the series refuses the receipt.
  const restartedAgent = issueWorkloads();
  restartedAgent.find((entry) => entry.role === 'agent').pods[0].uid = 'pod-agent-new';
  assert.throws(() => validateAttestation({
    ...issueReceipt,
    rollout_observation: issueRollout([
      issueSample('2026-10-24T15:59:30.000Z', 1),
      issueSample('2026-10-24T15:59:50.000Z', 2, restartedAgent),
    ]),
  }), /agent retained pod identity changed/);
  assert.throws(() => attestDeployment({
    overlay: issueOverlay, provenance: componentProvenance, gitopsRevision: 'b'.repeat(40),
    observation: issueObservation, updatedRoles: ['server'],
    rolloutObservation: issueRollout([issueSample('2026-10-24T15:59:30.000Z', 1)]),
  }), /requires the storage identity and sampled rollout/);
  assert.throws(() => attestDeployment({
    overlay: issueOverlay, provenance: componentProvenance, gitopsRevision: 'b'.repeat(40),
    observation: issueObservation, updatedRoles: ['server'],
    storage: { ...issueStorage, claim_uid: '00000000-0000-4000-8000-000000000000' },
    rolloutObservation: issueRollout([issueSample('2026-10-24T15:59:30.000Z', 1)]),
  }), /disagrees with the registered shared claim/);

  // A baseline single-snapshot receipt stays additive-compatible: no
  // components, unchanged validation, unchanged execution identity inputs.
  assert.equal(validateAttestation(fourReceipt).components, undefined);

  const componentReject = (mutate, pattern, options = {}) => {
    const nextOverlay = structuredClone(componentOverlay);
    const nextProvenance = structuredClone(componentProvenance);
    const nextObservation = structuredClone(componentObservation);
    mutate({ overlay: nextOverlay, provenance: nextProvenance, observation: nextObservation });
    assert.throws(() => attestDeployment({
      overlay: nextOverlay,
      provenance: nextProvenance,
      gitopsRevision: 'b'.repeat(40),
      observation: nextObservation,
      updatedRoles: options.updatedRoles ?? componentReference.updated_roles,
    }), pattern);
  };
  assert.throws(() => attestDeployment({
    overlay: componentOverlay, provenance: componentProvenance,
    gitopsRevision: 'b'.repeat(40), observation: componentObservation,
  }), /explicit updated-role selection/);
  assert.throws(() => attestDeployment({
    overlay: componentOverlay, provenance: componentProvenance,
    gitopsRevision: 'b'.repeat(40), observation: componentObservation,
    updatedRoles: CORE_ROLES,
  }), /at least one retained role/);
  assert.throws(() => attestDeployment({
    overlay: componentOverlay, provenance: componentProvenance,
    gitopsRevision: 'b'.repeat(40), observation: componentObservation,
    updatedRoles: ['server'], buildSource: buildSourceFixture(sourceSha),
  }), /must not be combined with a single build source/);
  componentReject(({ provenance: next }) => { next.source_sha = retainedSha; },
    /primary source disagrees with the updated roles/);
  componentReject(({ provenance: next }) => {
    next.components.agent.build_source.artifact_id = 777;
  }, /agent component artifact identity disagrees/);
  componentReject(({ observation: next }) => {
    next.workloads[1].image_id = 'ghcr.io/bestnathan/nession@sha256:' + '9'.repeat(64);
  }, /imageID does not match/);
  componentReject(({ overlay: next }) => {
    next.images.server.digest = 'sha256:' + '9'.repeat(64);
  }, /overlay digest disagrees with build provenance/);
  assert.throws(() => attestDeployment({
    overlay: componentOverlay, provenance: componentProvenance,
    gitopsRevision: 'b'.repeat(40), observation: componentObservation,
    updatedRoles: ['server', 'agent'],
  }), /updated roles must share one primary component identity/);

  // Overlay parser negatives: the annotation is the only authority for which
  // artifact each role runs, so an ambiguous or contradictory selection must
  // never be attested.
  const overlayText = componentOverlayObject.text;
  const reparse = (text) => snapshotOverlayReference(
    parseEnvironmentContract({ coreOverlayPath: componentOverlayObject.path, coreOverlayText: text }), text);
  assert.throws(() => reparse(overlayText.replace('  nession.dev/updated-roles: server', '')),
    /per-role snapshot overrides require an updated-roles annotation/);
  assert.throws(() => reparse(overlayText.replace(
    '  nession.dev/updated-roles: server', '  nession.dev/updated-roles: agent')),
  /updated roles must not declare a per-role snapshot override/);
  assert.throws(() => reparse(overlayText.replace(
    '  nession.dev/snapshot-artifact-id: "900"',
    '  nession.dev/snapshot-artifact-id: "900"\n  nession.dev/snapshot-artifact-id-extra: "1"')),
  /override names an unknown role/);
  assert.throws(() => reparse(overlayText.replace(
    '  nession.dev/updated-roles: server', '  nession.dev/updated-roles: server,server')),
  /updated-role annotation is invalid/);
  const uniformOverlay = componentOverlayFixture({
    updatedSha: sourceSha, retainedSha: sourceSha, updatedRoles: [...CORE_ROLES],
  });
  assert.throws(() => snapshotOverlayReference(
    parseEnvironmentContract({ coreOverlayPath: uniformOverlay.path, coreOverlayText: uniformOverlay.text }),
    uniformOverlay.text), /at least one retained role/);
  const quotedReference = reparse(overlayText.replace(
    '  nession.dev/updated-roles: server', '  nession.dev/updated-roles: "server"'));
  assert.deepEqual(quotedReference.updated_roles, ['server']);
  const roleOverrideRemoved = overlayText.replace('  nession.dev/snapshot-artifact-id-agent: "800"', '');
  assert.throws(() => reparse(roleOverrideRemoved),
    /does not pin one snapshot identity across its roles/);
  // A retained role must name its own artifact explicitly. It may name the
  // same artifact as the (rollback) primary, but an implicit default would
  // let a retained role silently ride a newly built primary artifact.
  const retainedOnPrimary = overlayText
    .replace('  nession.dev/snapshot-artifact-id-agent: "800"', '')
    .replace(/newTag: agent-snapshot-[a-f0-9]{40}-[a-f0-9]{64}/,
      'newTag: ' + componentProvenance.components.server.manifest.images.agent.tag);
  assert.throws(() => reparse(retainedOnPrimary),
    /retained roles require an explicit snapshot artifact annotation/);
  const agentTagMoved = overlayText.replace(
    /newTag: agent-snapshot-[a-f0-9]{40}-[a-f0-9]{64}/,
    'newTag: ' + componentProvenance.components.server.manifest.images.agent.tag);
  assert.throws(() => reparse(agentTagMoved), /does not pin one snapshot identity across its roles/);

  // Receipt negatives: durable-store validation must re-derive the same
  // per-role chain and reject a forged or ambiguous component selection.
  const componentReceiptReject = (mutate, pattern) => {
    const next = structuredClone(componentReceipt);
    mutate(next);
    assert.throws(() => validateAttestation(next), pattern);
  };
  componentReceiptReject((next) => { next.components = undefined; },
    /invalid pinned image identity/);
  componentReceiptReject((next) => { next.components.pop(); },
    /must name every registered role/);
  componentReceiptReject((next) => { next.components[0].retained = 'yes'; },
    /retained flag is invalid/);
  componentReceiptReject((next) => {
    next.components[0].artifact_id = 900;
    next.components[0].build.artifact_id = 900;
  }, /does not pin one component identity across its roles/);
  componentReceiptReject((next) => { next.components[1].artifact_id = 800; },
    /component identity disagrees with its build source/);
  componentReceiptReject((next) => {
    const component = next.components[1];
    component.source_sha = retainedSha;
    component.build = {
      ...component.build,
      source_sha: retainedSha,
      artifact_name: artifactName({
        source_sha: retainedSha, build_config_digest: component.build_config_digest,
      }),
    };
  }, /source SHA disagrees with the updated component/);
  componentReceiptReject((next) => { next.build = { ...next.build, run_id: 999 }; },
    /build disagrees with the updated component/);
  componentReceiptReject((next) => { next.components[1].retained = true; },
    /requires both updated and retained roles/);
  componentReceiptReject((next) => {
    next.schema_version = 1;
    delete next.role_contract;
  }, /legacy deployment attestation must not declare components/);

  console.log('deployment-identity-policy: overlay, provenance and observed-workload scenarios passed');
}

if (process.argv[1]?.endsWith('deployment-identity-policy.mjs')) {
  if (process.argv[2] === 'self-test') {
    selfTest();
  } else if (['snapshot-overlay-path', 'issue-environment-overlay-path', 'identity-route'].includes(process.argv[2])) {
    try {
      const [, , command, environmentId, approvedLane] = process.argv;
      if (command === 'snapshot-overlay-path' && process.argv.length === 5) {
        console.log(snapshotEnvironmentOverlayPath(environmentId, approvedLane));
      } else if (command === 'issue-environment-overlay-path' && process.argv.length === 4) {
        console.log(issueEnvironmentOverlayPath(environmentId));
      } else if (command === 'identity-route' && process.argv.length === 3) {
        console.log(JSON.stringify(deploymentIdentityRoute(process.env)));
      } else {
        fail('invalid route command arguments');
      }
    } catch (error) {
      console.error(error.message);
      process.exitCode = 1;
    }
  } else if (['check-snapshot-route', 'check-snapshot-overlay'].includes(process.argv[2]) && process.argv.length === 5) {
    try {
      const [, , command, path, file] = process.argv;
      const environmentId = OVERLAY_PATH.exec(path)?.[1];
      if (lookupIssueEnvironmentTopology(environmentId)?.overlay_path !== path) {
        fail('snapshot write requires the current registered isolated overlay');
      }
      const text = readFileSync(file, 'utf8');
      if (command === 'check-snapshot-route') {
        parseOverlayFields(path, text);
      } else {
        const overlay = parseEnvironmentContract({ coreOverlayPath: path, coreOverlayText: text });
        if (!snapshotOverlayReference(overlay, text)) fail('snapshot write requires an authenticated snapshot pin');
      }
    } catch (error) {
      console.error(error.message);
      process.exitCode = 1;
    }
  } else {
    console.error('usage: deployment-identity-policy.mjs self-test | snapshot-overlay-path ENV APPROVED_LANE | issue-environment-overlay-path ENV | identity-route | check-snapshot-route OVERLAY FILE | check-snapshot-overlay OVERLAY FILE');
    process.exitCode = 2;
  }
}
