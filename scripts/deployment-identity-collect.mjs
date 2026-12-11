#!/usr/bin/env node
// Owner: #1616 (deployment identity) consumed by #2323 lane acceptance and
// Staging Full scheduling. This adapter turns trusted read-only Kubernetes
// observations plus trusted build provenance into the canonical attestation
// owned by scripts/deployment-identity-policy.mjs.
//
// It never talks to a cluster, registry or GitHub itself. A trusted workflow
// must supply exact-SHA provenance from the trusted build run and raw
// `kubectl get deployments/pods -o json` output from the environment it
// intends to attest. Any ambiguity fails closed.
import fs from 'node:fs';
import crypto from 'node:crypto';
import assert from 'node:assert/strict';

import {
  SHARED_RWX_STAGING_01, lookupIssueEnvironmentTopology, requireIssueEnvironmentTopology,
} from './development-environment-topology.mjs';
import { verifyIssueStorageClaim } from './issue-environment-contract.mjs';
import { artifactName, buildIdentity, GHCR, SNAPSHOT_WORKFLOW, snapshotTag } from './ci/snapshot-provenance.mjs';

import {
  CORE_ROLES,
  ROLES,
  STAGING_ROLES,
  attestDeployment,
  parseEnvironmentContract,
  declaredImage,
  snapshotOverlayReference,
  parseEnvironmentOverlay,
  requiredRolesForEnvironment,
  rolloutReason,
  validateProvenance,
  validateRoleContract,
} from './deployment-identity-policy.mjs';

class MissingIssueDeployment extends Error {}

// The live runner may observe an ordinary rolling Deployment before the new
// pod is ready. The canonical observer still requires all three immutable
// identities to match; only known readiness/mid-rollout states are retryable.
// Never retry malformed provenance, wrong environment, cross-lane pods,
// mismatched registry digests, ambiguous authority or hostile inputs.
export function deploymentReadinessRetryable(error) {
  const message = String(error instanceof Error ? error.message : error ?? '');
  return error instanceof MissingIssueDeployment ||
    /^(agent|server|ui|mcp) (deployment observed generation is stale|deployment is not Available|deployment has no available replica|deployment rollout has not converged to the desired template|deployment image does not match the trusted overlay tag|pod is not Running|pod container is not ready|pods disagree on the running imageID)$/.test(message) ||
    /^missing running pod for (agent|server|ui|mcp) deployment$/.test(message) ||
    /^no ready pod reports the (agent|server|ui|mcp) deployment image$/.test(message) ||
    /^missing (agent|server|ui|mcp) deployment nession-(agent|server|ui|mcp)-(staging|staging-01)$/.test(message);
}

// #3318: a failed attestation previously surfaced only a generic workflow
// message, because the collector's stderr was redirected to a runner-local
// file. This bounded receipt lets the trusted workflow print the *rejection
// class* and its already-sanitized message without dumping arbitrary stderr.
// Only messages produced by this collector/policy (bounded charset, bounded
// length, known owner prefix) are disclosed; anything else is withheld.
export const DEPLOYMENT_IDENTITY_REJECTION_LOG_PREFIX = 'DEPLOYMENT_IDENTITY_REJECTION_V1 ';
const SAFE_REJECTION_MESSAGE = /^[A-Za-z0-9 .,_:/@()-]{1,160}$/;
const SAFE_REJECTION_PREFIXES = [
  /^(agent|server|ui|mcp) /,
  /^build provenance /,
  /^cluster observation /,
  /^observation /,
  /^overlay /,
  /^trusted GitOps overlay /,
  /^trusted environment inventory /,
  /^environment [a-z][a-z0-9-]{0,62} /,
  /^GitOps revision /,
  /^duplicate (agent|server|ui|mcp) /,
  /^missing running pod for (agent|server|ui|mcp) deployment$/,
  /^no ready pod reports the (agent|server|ui|mcp) deployment image$/,
  /^missing (agent|server|ui|mcp) deployment nession-(agent|server|ui|mcp)-(staging|staging-01)$/,
  /^missing --[a-z-]+$/,
  /^missing --provenance or --component-provenance$/,
  /^a role-selective snapshot /,
  /^role-selective snapshot /,
  /^component provenance /,
  /^component attestation /,
  /^a component attestation /,
  // #5169 role-selective Issue lanes validate the shared claim and the
  // sampled rollout; these bounded collector/policy messages must stay
  // visible in the rejection receipt instead of degrading to "unclassified".
  /^storage observation /,
  /^unsupported storage observation$/,
  /^registered Issue storage claim /,
  /^rollout observation /,
  /^unsupported rollout observation$/,
  /^rollout sample /,
  /^updated roles /,
  /^explicit updated roles /,
  /^usage: attest /,
  /^(provenance|deployments|pods) is (not valid JSON|unreadable)$/,
  /^deployment attestation receipt /,
  /^invalid attested /,
  /^invalid attestation /,
  /^attestation receipt /,
  /^only an Attested deployment may emit a receipt$/,
  /^missing or ambiguous deployment attestation receipt$/,
  /^invalid deployment attestation receipt /,
];
const WITHHELD_REJECTION_MESSAGE = 'unclassified deployment identity rejection';

function safeRejectionMessage(error) {
  const message = String(error instanceof Error ? error.message : error ?? '');
  if (!SAFE_REJECTION_MESSAGE.test(message)) return null;
  return error instanceof MissingIssueDeployment ||
    SAFE_REJECTION_PREFIXES.some((pattern) => pattern.test(message)) ? message : null;
}

function rejectionClass(message, retryable) {
  if (retryable) return 'readiness';
  if (/(namespace|env label|environment does not match)/.test(message)) return 'namespace';
  if (/(source_sha|source SHA|deployed tag disagrees)/.test(message)) return 'source';
  if (/(imageID|digest|workload image tag|image does not match the trusted overlay tag)/.test(message)) {
    return 'digest';
  }
  if (/(is unreadable|is not valid JSON|missing --|usage:)/.test(message)) return 'input';
  if (/(overlay|GitOps revision|kustomization)/.test(message)) return 'overlay';
  if (/provenance/.test(message)) return 'provenance';
  if (/(observation|timestamp|rollout|storage|must be an array|container statuses)/.test(message)) return 'observation';
  if (/environment/.test(message)) return 'environment';
  return 'unknown';
}

// Deterministic, sanitized view of one rejected attestation attempt. The
// omitted raw message must never be reconstructed by callers: this object is
// the only diagnostic the workflow may print.
export function deploymentIdentityRejection(error) {
  const retryable = deploymentReadinessRetryable(error);
  const safe = safeRejectionMessage(error);
  const message = safe ?? WITHHELD_REJECTION_MESSAGE;
  return Object.freeze({
    schema_version: 1,
    kind: 'nession_deployment_identity_rejection',
    class: safe ? rejectionClass(message, retryable) : 'unknown',
    retryable,
    message,
  });
}

export function formatDeploymentIdentityRejection(error) {
  return DEPLOYMENT_IDENTITY_REJECTION_LOG_PREFIX +
    JSON.stringify(deploymentIdentityRejection(error));
}

// #3686: a failure-only, read-only diagnostic. Never an attestation or a
// basis for retrying permanent source/digest/namespace mismatches. Log only
// fixed roles, trusted SHA/tags and bounded allowlisted Kubernetes metadata.
export const DEPLOYMENT_IDENTITY_OBSERVATION_LOG_PREFIX =
  'DEPLOYMENT_IDENTITY_OBSERVATION_V1 ';
const DIAGNOSTIC_DIGEST = /^sha256:[0-9a-f]{64}$/;
function nonNegative(value) {
  return Number.isSafeInteger(value) && value >= 0 ? value : null;
}
export function deploymentIdentityFailureObservation({
  overlayPath, overlayText, supplementalOverlays = [], gitopsRevision, provenance,
  deployments, pods, error,
}) {
  const overlay = parseEnvironmentContract({
    coreOverlayPath: overlayPath,
    coreOverlayText: overlayText,
    supplementalOverlays,
  });
  const binding = validateProvenance(provenance);
  if (!/^[0-9a-f]{40}$/.test(gitopsRevision) ||
      !Array.isArray(deployments?.items) || deployments.items.length > 100 ||
      !Array.isArray(pods?.items) || pods.items.length > 500) {
    throw Error('unbounded or invalid read-only identity observation');
  }
  const reason = deploymentIdentityRejection(error);
  const roles = overlay.roles.map(role => {
    const name = overlay.expected_workloads[role];
    const matches = deployments.items.filter(d => d?.metadata?.name === name);
    const d = matches.length === 1 && matches[0]?.metadata?.namespace === overlay.namespace
      ? matches[0] : null;
    const declared = binding.images[role];
    const expectedDigests = [...new Set(Object.values(
      declared.digests ?? {declared: declared.digest}
    ))].filter(value => DIAGNOSTIC_DIGEST.test(value)).sort().slice(0, 8);
    // Exact owned ReplicaSet avoids borrowing a sibling staging-01 lane's Pods.
    const owned = pods.items.filter(p => {
      const owner = p?.metadata?.ownerReferences?.[0];
      return p?.metadata?.namespace === overlay.namespace &&
        owner?.kind === 'ReplicaSet' &&
        typeof owner.name === 'string' &&
        new RegExp('^' + name + '-[^-]+$').test(owner.name);
    });
    const liveDigests = new Set();
    let readyContainers = 0;
    for (const pod of owned) {
      for (const status of Array.isArray(pod?.status?.containerStatuses)
        ? pod.status.containerStatuses.slice(0, 20) : []) {
        if (status?.ready === true) readyContainers++;
        const digest = typeof status?.imageID === 'string'
          ? status.imageID.match(/@(sha256:[0-9a-f]{64})$/)?.[1] : null;
        if (digest) liveDigests.add(digest);
      }
    }
    // The Kubernetes container name need not equal the Nession image role.
    // Diagnose only a role-scoped image from the expected Deployment, not a
    // pod's runtime-rewritten status.image display reference.
    const roleImagePrefix = overlay.images[role].repository + ':' + role + '-';
    const actualImage = d?.spec?.template?.spec?.containers?.find(
      c => typeof c?.image === 'string' && c.image.startsWith(roleImagePrefix))?.image;
    const observedTag = typeof actualImage === 'string'
      ? actualImage.match(/:([a-z]+-[a-f0-9]{7,40})$/)?.[1] ?? null : null;
    return {
      role,
      expected_workload: name,
      deployed_workload_present: Boolean(d),
      expected_tag: overlay.images[role].tag,
      observed_tag: observedTag,
      generation: nonNegative(d?.metadata?.generation),
      observed_generation: nonNegative(d?.status?.observedGeneration),
      available_replicas: nonNegative(d?.status?.availableReplicas),
      // #4354: bounded rollout facts let a failure log distinguish an
      // unconverged desired revision from a genuine digest disagreement.
      desired_replicas: d ? nonNegative(d.spec?.replicas ?? 1) : null,
      updated_replicas: nonNegative(d?.status?.updatedReplicas),
      status_replicas: nonNegative(d?.status?.replicas),
      matching_pods: owned.length,
      ready_containers: Math.min(readyContainers, 1000),
      expected_digests: expectedDigests,
      observed_digests: [...liveDigests].sort().slice(0, 8),
      observed_digests_truncated: liveDigests.size > 8,
    };
  });
  return Object.freeze({
    schema_version: 1,
    kind: 'nession_deployment_identity_failure_observation',
    source_sha: binding.source_sha,
    gitops_revision: gitopsRevision,
    environment_id: overlay.environment_id,
    rejection_class: reason.class,
    retryable: reason.retryable,
    reason: reason.message,
    roles,
  });
}

// A bounded, single-line log receipt for the trusted Acceptance collector.
// The Acceptance harness never reads artifacts or step summaries; the job log
// is the channel it can attest. The receipt carries only identity that is
// already part of the canonical attestation, never overlay/pod/provenance
// bodies. #2323 SC-02/SC-10/SC-11 need this lane identity in ci_evidence.
export const DEPLOYMENT_ATTESTATION_LOG_PREFIX = 'DEPLOYMENT_ATTESTATION_V1 ';
const SHA = /^[a-f0-9]{40}$/;
const DIGEST = /^sha256:[a-f0-9]{64}$/;
const LANE = /^[a-z][a-z0-9-]{0,62}$/;

function fail(message) {
  throw new Error(message);
}

// Validate the bounded receipt itself. The Acceptance collector parses the
// line back from a job log, so this must reject a forged/short/extended shape
// without access to the canonical attestation.
export function validateDeploymentAttestationReceipt(receipt) {
  if (!receipt || typeof receipt !== 'object' || Array.isArray(receipt)) {
    fail('deployment attestation receipt must be an object');
  }
  if (receipt.schema_version !== 1 || receipt.kind !== 'nession_deployment_attestation_receipt') {
    fail('invalid deployment attestation receipt kind');
  }
  const environment = String(receipt.environment_id ?? '');
  if (!LANE.test(environment)) fail('invalid attested environment');
  if (receipt.status !== 'Attested') fail('only an Attested deployment may emit a receipt');
  const sourceSha = String(receipt.source_sha ?? '');
  if (!SHA.test(sourceSha)) fail('invalid attested source SHA');
  const gitopsRevision = String(receipt.gitops_revision ?? '');
  if (!SHA.test(gitopsRevision)) fail('invalid attested GitOps revision');
  const clusterContext = nonEmptyLine(receipt.cluster_context, 'attested cluster context');
  const observedAt = String(receipt.observed_at ?? '');
  if (!Number.isFinite(Date.parse(observedAt))) fail('invalid attestation timestamp');
  const roleContract = receipt.role_contract === undefined
    ? null : validateRoleContract(receipt.role_contract, environment);
  const roles = roleContract ? [...roleContract.roles] : [...CORE_ROLES];
  const images = Array.isArray(receipt.images) ? receipt.images.map((image) => {
    const role = String(image?.role ?? '');
    if (!roles.includes(role)) fail('invalid attestation image role');
    const digest = String(image?.digest ?? '');
    if (!DIGEST.test(digest)) fail('invalid attestation image digest');
    return { role, digest };
  }) : [];
  if (images.length !== roles.length || new Set(images.map((image) => image.role)).size !== images.length) {
    fail('attestation receipt must name every image role exactly once');
  }
  return Object.freeze({
    schema_version: 1,
    kind: 'nession_deployment_attestation_receipt',
    environment_id: environment,
    source_sha: sourceSha,
    status: receipt.status,
    gitops_revision: gitopsRevision,
    observed_at: observedAt,
    cluster_context: clusterContext,
    ...(roleContract ? { role_contract: roleContract } : {}),
    images: Object.freeze(images),
  });
}

export function deploymentAttestationReceipt(receipt) {
  if (!receipt || typeof receipt !== 'object' || Array.isArray(receipt)) {
    fail('attestation receipt source must be an object');
  }
  return validateDeploymentAttestationReceipt({
    schema_version: 1,
    kind: 'nession_deployment_attestation_receipt',
    environment_id: receipt.environment_id,
    source_sha: receipt.source_sha,
    status: receipt.status,
    gitops_revision: receipt.gitops_revision,
    observed_at: receipt.observed_at,
    cluster_context: receipt.cluster_context,
    ...(receipt.role_contract === undefined ? {} : { role_contract: receipt.role_contract }),
    images: Array.isArray(receipt.images)
      ? receipt.images.map((image) => ({ role: image?.role, digest: image?.digest }))
      : [],
  });
}

export function formatDeploymentAttestationReceipt(receipt) {
  return DEPLOYMENT_ATTESTATION_LOG_PREFIX + JSON.stringify(deploymentAttestationReceipt(receipt));
}

export function parseDeploymentAttestationReceipt(text) {
  // GitHub Actions echoes the step's `run:` script into the job log. The
  // Deploy / Identity attest step extracts its own receipt with
  // `grep '^DEPLOYMENT_ATTESTATION_V1 '`, so the echoed command line also
  // contains the prefix inside quotes. Only a line whose payload after the
  // prefix begins with the receipt JSON object is an emitted receipt; a
  // script-source echo is not evidence and must not turn one real receipt
  // into an ambiguous/malformed pair.
  const receiptLine = (line) => {
    const at = line.indexOf(DEPLOYMENT_ATTESTATION_LOG_PREFIX);
    if (at < 0) return false;
    return /^\s*\{/.test(line
      .slice(at + DEPLOYMENT_ATTESTATION_LOG_PREFIX.length)
      .replace(/\u001b\[[0-9;]*m/g, ''));
  };
  const lines = String(text ?? '').split(/\r?\n/).filter(receiptLine);
  if (lines.length !== 1) fail('missing or ambiguous deployment attestation receipt');
  const line = lines[0];
  const raw = line
    .slice(line.indexOf(DEPLOYMENT_ATTESTATION_LOG_PREFIX) + DEPLOYMENT_ATTESTATION_LOG_PREFIX.length)
    .replace(/\u001b\[[0-9;]*m/g, '');
  let parsed;
  try {
    parsed = JSON.parse(raw);
  } catch {
    fail('invalid deployment attestation receipt JSON');
  }
  return validateDeploymentAttestationReceipt(parsed);
}

function nonEmptyLine(value, label) {
  const text = String(value ?? '').trim();
  if (!text || /[\r\n]/.test(text)) fail(label + ' must be a non-empty single line');
  return text;
}

function list(items, label) {
  if (!Array.isArray(items)) fail(label + ' must be an array');
  return items;
}

function workloadImage(container, overlay, roleName) {
  const expected = declaredImage(overlay.images[roleName]);
  if (container?.image !== expected) {
    fail(roleName + ' deployment image does not match the trusted overlay tag');
  }
  return expected;
}

function roleContainer(deployment, overlay, roleName) {
  const containers = list(deployment.spec?.template?.spec?.containers, roleName + ' deployment containers');
  const expected = overlay.images[roleName].repository + ':';
  const roleContainers = containers.filter((container) => {
    return String(container?.image ?? '').startsWith(expected);
  });
  if (roleContainers.length !== 1) {
    fail(roleName + ' deployment must have exactly one role container');
  }
  return roleContainers[0];
}

function podsForDeployment(deploymentName, pods) {
  // A deployment's ReplicaSet is `<deployment-name>-<pod-template-hash>`, and
  // the hash never contains a dash. Matching by plain prefix adopted a sibling
  // lane whose name extends this one (nession-agent-staging vs
  // nession-agent-staging-01), and the sibling's env label then rejected this
  // lane's attestation (#2523).
  const escapedName = deploymentName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const replicaSetName = new RegExp('^' + escapedName + '-[^-]+$');
  return pods.filter((pod) => {
    const owner = pod?.metadata?.ownerReferences?.[0];
    return owner?.kind === 'ReplicaSet' &&
      typeof owner.name === 'string' && replicaSetName.test(owner.name);
  });
}

function deploymentFor(overlay, roleName, deployments, requireIssueProbes, verifyStorage) {
  const expectedName = overlay.expected_workloads[roleName];
  const matches = deployments.filter((deployment) => deployment?.metadata?.name === expectedName);
  if (matches.length === 0) {
    const message = 'missing ' + roleName + ' deployment ' + expectedName;
    const topology = lookupIssueEnvironmentTopology(overlay.environment_id);
    if (topology && overlay.core_overlay_path === topology.overlay_path && CORE_ROLES.includes(roleName) &&
        expectedName === 'nession-' + roleName + topology.name_suffix) {
      throw new MissingIssueDeployment(message);
    }
    fail(message);
  }
  if (matches.length > 1) fail('duplicate ' + roleName + ' deployment ' + expectedName);
  const deployment = matches[0];
  if (deployment.metadata.namespace !== overlay.namespace) {
    fail(roleName + ' deployment namespace does not match the trusted overlay');
  }
  const roleContainerSpec = roleContainer(deployment, overlay, roleName);
  if (verifyStorage) verifyStorage(deployment.spec.template.spec, roleContainerSpec, roleName);
  if (requireIssueProbes && (!roleContainerSpec.startupProbe || !roleContainerSpec.readinessProbe)) {
    fail(roleName + ' deployment is missing its startup or readiness probe');
  }
  const image = workloadImage(roleContainerSpec, overlay, roleName);
  const generation = deployment.metadata?.generation;
  const observedGeneration = deployment.status?.observedGeneration;
  if (!Number.isSafeInteger(generation) || generation < 1) fail(roleName + ' deployment generation is invalid');
  if (!Number.isSafeInteger(observedGeneration) || observedGeneration < generation) {
    fail(roleName + ' deployment observed generation is stale');
  }
  const available = (deployment.status?.conditions ?? [])
    .find((condition) => condition?.type === 'Available');
  if (available?.status !== 'True') fail(roleName + ' deployment is not Available');
  if (!Number.isSafeInteger(deployment.status?.availableReplicas) || deployment.status.availableReplicas < 1) {
    fail(roleName + ' deployment has no available replica');
  }
  // #4354: Available/availableReplicas describe the OLD revision during a
  // RollingUpdate: the previous ReplicaSet's ready pod keeps them satisfied
  // while the desired template has not rolled out. Binding that pod's imageID
  // would reject the trusted provenance digest as a permanent mismatch.
  // Require the full desired-revision rollout (the `kubectl rollout status`
  // completion semantics) before any identity binding; a non-converged
  // rollout is a bounded retryable state, never a digest verdict.
  const desiredReplicas = deployment.spec?.replicas ?? 1;
  if (!Number.isSafeInteger(desiredReplicas) || desiredReplicas < 1 ||
      deployment.status?.updatedReplicas !== desiredReplicas ||
      deployment.status?.replicas !== desiredReplicas ||
      deployment.status.availableReplicas !== desiredReplicas) {
    fail(roleName + ' deployment rollout has not converged to the desired template');
  }
  return {
    deployment,
    image,
    containerName: nonEmptyLine(roleContainerSpec.name, roleName + ' deployment container name'),
    generation,
    observedGeneration,
    replicas: desiredReplicas,
    uid: nonEmptyLine(deployment.metadata?.uid, roleName + ' deployment UID'),
  };
}

function imageIdFor(overlay, roleName, deploymentName, containerName, desiredReplicas, pods, requireIssueProbes, verifyStorage) {
  // The trusted Deployment spec names the precise role container and pins
  // its image repository/tag. Match this container by Kubernetes status.name,
  // NOT by status.image: containerd/registry mirrors may render that display
  // string as an alias or digest. The immutable imageID digest is independently
  // bound to the verified release provenance by attestDeployment().

  const matching = podsForDeployment(deploymentName, pods);
  if (matching.length === 0) fail('missing running pod for ' + roleName + ' deployment');
  // #4354: cross-check the observed pod set against the converged replica
  // count. A surge or terminating straggler owned by the previous ReplicaSet
  // — including one whose role-container status is not yet reported and would
  // otherwise be skipped below — must never leave the old revision as the
  // sole identity witness.
  if (matching.length !== desiredReplicas) {
    fail(roleName + ' deployment rollout has not converged to the desired template');
  }
  const imageIds = new Set();
  for (const pod of matching) {
    if (pod.metadata?.namespace !== overlay.namespace) {
      fail(roleName + ' pod namespace does not match the trusted overlay');
    }
    if (overlay.env_label && pod.metadata?.labels?.env !== overlay.env_label) {
      fail(roleName + ' pod env label does not match the trusted overlay');
    }
    if (pod.status?.phase !== 'Running') fail(roleName + ' pod is not Running');
    const statuses = list(pod.status?.containerStatuses, roleName + ' pod container statuses');
    const matchingStatuses = statuses.filter((entry) => entry?.name === containerName);
    if (matchingStatuses.length > 1) {
      fail(roleName + ' pod has duplicate role container statuses');
    }
    const status = matchingStatuses[0];
    if (requireIssueProbes || verifyStorage) {
      const container = (pod.spec?.containers ?? []).find(item => item?.name === containerName);
      if (requireIssueProbes && (!container?.startupProbe || !container.readinessProbe || status?.started !== true)) {
        fail(roleName + ' pod has no successful startup and readiness probe identity');
      }
      if (verifyStorage) verifyStorage(pod.spec, container, roleName);
    }
    if (status && status.ready !== true) fail(roleName + ' pod container is not ready');
    if (!status) continue;
    const imageId = nonEmptyLine(status.imageID, roleName + ' pod imageID');
    imageIds.add(imageId);
  }
  if (imageIds.size === 0) fail('no ready pod reports the ' + roleName + ' deployment image');
  // A rollout can leave old and new pods side by side. Two different immutable
  // identities mean the environment is mid-change and must not be attested.
  if (imageIds.size > 1) fail(roleName + ' pods disagree on the running imageID');
  return [...imageIds][0];
}

// Map raw `kubectl get deployments` / `kubectl get pods` JSON to the policy's
// observation shape. Every field is derived from the exact deployment/pod the
// trusted overlay names; no caller-supplied workload identity is trusted.
export function observationFromKubernetes({
  overlay, environmentId, clusterContext, observedAt, deployments, pods, requireIssueProbes = false,
  verifyStorage,
}) {
  if (environmentId !== overlay.environment_id) {
    fail('observation environment does not match the trusted overlay');
  }
  const deploymentItems = list(deployments?.items, 'deployment items');
  const podItems = list(pods?.items, 'pod items');
  const roles = Array.isArray(overlay.roles) ? overlay.roles : CORE_ROLES;
  const workloads = roles.map((roleName) => {
    const selected = deploymentFor(overlay, roleName, deploymentItems, requireIssueProbes, verifyStorage);
    const imageId = imageIdFor(
      overlay, roleName, selected.deployment.metadata.name, selected.containerName,
      selected.replicas, podItems, requireIssueProbes, verifyStorage);
    return {
      role: roleName,
      name: selected.deployment.metadata.name,
      namespace: overlay.namespace,
      uid: selected.uid,
      generation: selected.generation,
      observed_generation: selected.observedGeneration,
      ready: true,
      image: selected.image,
      image_id: imageId,
      labels: { env: overlay.env_label },
    };
  });
  return {
    environment_id: overlay.environment_id,
    namespace: overlay.namespace,
    cluster_context: nonEmptyLine(clusterContext, 'cluster context'),
    observed_at: nonEmptyLine(observedAt, 'observation timestamp'),
    workloads,
  };
}

// The approved shared claim as measured by kubectl. The claim must be the
// registered Bound ReadWriteMany claim; its live UIDs/names are projected into
// the receipt and re-bound to the topology by the policy.
export function storageObservationFromClaim(claims, environmentId) {
  const topology = requireIssueEnvironmentTopology(environmentId);
  verifyIssueStorageClaim(claims, topology);
  const claim = claims.items.find((entry) => entry?.metadata?.name === topology.claim);
  return {
    schema_version: 1,
    kind: 'nession_issue_storage_observation',
    claim: claim.metadata.name,
    claim_uid: claim.metadata.uid,
    volume_name: claim.spec?.volumeName,
    volume_uid: topology.volume_uid,
    phase: claim.status?.phase,
    access_modes: [...(claim.status?.accessModes ?? [])],
  };
}

function canonicalObservationTime(value) {
  const text = nonEmptyLine(value, 'observation timestamp');
  const parsed = Date.parse(text);
  if (!Number.isFinite(parsed)) fail('observation timestamp is not ISO-8601');
  return new Date(parsed).toISOString();
}

function boundedCount(value, label) {
  if (value === undefined || value === null) return 0;
  if (!Number.isSafeInteger(value) || value < 0 || value > 10) {
    fail(label + ' is not a bounded replica count');
  }
  return value;
}

function rolloutStrategy(deployment, roleName) {
  const strategy = deployment.spec?.strategy ?? {};
  const type = strategy.type ?? 'RollingUpdate';
  if (!['RollingUpdate', 'Recreate'].includes(type)) {
    fail(roleName + ' deployment strategy is invalid');
  }
  const limit = (value) => (value === undefined || value === null ? null : String(value));
  return {
    type,
    max_surge: limit(strategy.rollingUpdate?.maxSurge),
    max_unavailable: limit(strategy.rollingUpdate?.maxUnavailable),
  };
}

// A mid-rollout Deployment is deliberately not required to be converged or
// Available: the sample must capture exactly those states. Only the stable
// object identity (name, namespace, UID, generation) and the role container
// are required.
function sampleDeploymentFor(overlay, roleName, deployments) {
  const expectedName = overlay.expected_workloads[roleName];
  const matches = deployments.filter((entry) => entry?.metadata?.name === expectedName);
  if (matches.length === 0) return null;
  if (matches.length > 1) fail('duplicate ' + roleName + ' deployment ' + expectedName);
  const deployment = matches[0];
  if (deployment.metadata.namespace !== overlay.namespace) {
    fail(roleName + ' deployment namespace does not match the trusted overlay');
  }
  const generation = deployment.metadata?.generation;
  if (!Number.isSafeInteger(generation) || generation < 1) {
    fail(roleName + ' deployment generation is invalid');
  }
  return {
    deployment,
    container: roleContainer(deployment, overlay, roleName),
    generation,
    uid: nonEmptyLine(deployment.metadata?.uid, roleName + ' deployment UID'),
  };
}

// One read-only sample of every registered Deployment and its pods. Missing
// deployments mean the lane has not been created yet; the caller skips the
// sample instead of inventing a state. Pods are matched by the ReplicaSet
// owner, so a surge candidate and the terminating incumbent both appear.
export function rolloutSampleFromKubernetes({ overlay, observedAt, attempt, deployments, pods }) {
  if (!Number.isSafeInteger(attempt) || attempt < 1 || attempt > 64) {
    fail('rollout sample attempt is invalid');
  }
  const deploymentItems = list(deployments?.items, 'deployment items');
  const podItems = list(pods?.items, 'pod items');
  const roles = Array.isArray(overlay.roles) ? overlay.roles : CORE_ROLES;
  for (const roleName of roles) {
    if (sampleDeploymentFor(overlay, roleName, deploymentItems) === null) return null;
  }
  const at = canonicalObservationTime(observedAt);
  return {
    at,
    attempt,
    workloads: roles.map((roleName) => {
      const selected = sampleDeploymentFor(overlay, roleName, deploymentItems);
      const container = selected.container;
      const matching = podsForDeployment(selected.deployment.metadata.name, podItems);
      const seen = new Set();
      const sampledPods = matching.map((pod) => {
        const uid = nonEmptyLine(pod.metadata?.uid, roleName + ' sample pod UID');
        if (seen.has(uid)) fail(roleName + ' sample contains a duplicate pod');
        seen.add(uid);
        if (pod.metadata?.namespace !== overlay.namespace) {
          fail(roleName + ' sample pod namespace does not match the trusted overlay');
        }
        const status = (pod.status?.containerStatuses ?? []).find((entry) => entry?.name === container.name);
        const state = status?.state ?? {};
        const imageId = String(status?.imageID ?? '');
        const digest = imageId.match(/@(sha256:[0-9a-f]{64})$/)?.[1] ?? null;
        const deletedAt = pod.metadata?.deletionTimestamp;
        return {
          name: nonEmptyLine(pod.metadata?.name, roleName + ' sample pod name'),
          uid,
          created_at: canonicalObservationTime(
            pod.metadata?.creationTimestamp ?? fail(roleName + ' sample pod has no creation timestamp')),
          deleted_at: deletedAt === undefined || deletedAt === null
            ? null : canonicalObservationTime(deletedAt),
          ready: status?.ready === true,
          phase: pod.status?.phase ?? 'Unknown',
          reason: rolloutReason(state.waiting?.reason ?? state.terminated?.reason ?? null),
          digest,
        };
      });
      return {
        role: roleName,
        name: selected.deployment.metadata.name,
        uid: selected.uid,
        generation: selected.generation,
        observed_generation: selected.deployment.status?.observedGeneration ?? 0,
        replicas: boundedCount(selected.deployment.status?.replicas, roleName + ' replicas'),
        ready_replicas: boundedCount(selected.deployment.status?.readyReplicas, roleName + ' ready replicas'),
        available_replicas: boundedCount(
          selected.deployment.status?.availableReplicas, roleName + ' available replicas'),
        updated_replicas: boundedCount(
          selected.deployment.status?.updatedReplicas, roleName + ' updated replicas'),
        strategy: rolloutStrategy(selected.deployment, roleName),
        pods: sampledPods,
      };
    }),
  };
}

export function attestFromObservations({
  overlayPath, overlayText, supplementalOverlays = [], gitopsRevision, provenance,
  componentProvenance = null, buildSource = null, provenanceSha256 = null, environmentId,
  clusterContext, observedAt, deployments, pods, requireIssueProbes = false, verifyStorage,
  storage = null, rolloutObservation = null,
}) {
  const overlay = parseEnvironmentContract({
    coreOverlayPath: overlayPath,
    coreOverlayText: overlayText,
    supplementalOverlays,
  });
  const snapshot = snapshotOverlayReference(overlay, overlayText);
  if (snapshot?.selective) {
    // A role-selective overlay declares an explicit updated/retained split and
    // one authenticated snapshot identity per role. The single build source
    // cannot represent that, so the trusted caller must supply the component
    // provenance document instead, and the overlay's per-role
    // artifact/source/config must agree with it exactly.
    if (componentProvenance === null) {
      fail('a role-selective snapshot requires component build provenance');
    }
    if (buildSource !== null || provenance !== null) {
      fail('component provenance must not be combined with a single build source');
    }
    const binding = validateProvenance(componentProvenance);
    if (binding.schema_version !== 3) fail('role-selective snapshot requires component build provenance');
    for (const [roleName, reference] of Object.entries(snapshot.roles)) {
      const component = binding.components?.[roleName];
      if (!component || component.source_sha !== reference.source_sha ||
          component.build_config_digest !== reference.build_config_digest ||
          component.artifact_id !== reference.artifact_id) {
        fail(roleName + ' overlay snapshot does not match the authenticated component');
      }
    }
    if (binding.source_sha !== snapshot.source_sha) {
      fail('overlay snapshot does not match the authenticated component primary source');
    }
    const observation = observationFromKubernetes({
      overlay, environmentId, clusterContext, observedAt, deployments, pods, requireIssueProbes, verifyStorage,
    });
    const issueLane = lookupIssueEnvironmentTopology(environmentId)?.overlay_path === overlay.core_overlay_path;
    if (issueLane && (storage === null || rolloutObservation === null)) {
      fail('a role-selective Issue lane requires the verified claim and sampled rollout');
    }
    return attestDeployment({
      overlay, provenance: componentProvenance, gitopsRevision, observation,
      updatedRoles: snapshot.updated_roles, storage, rolloutObservation,
    });
  }
  if (componentProvenance !== null) {
    fail('component build provenance requires a role-selective snapshot overlay');
  }
  if (storage !== null || rolloutObservation !== null) {
    fail('storage and rollout evidence require a role-selective snapshot overlay');
  }
  if (snapshot && (buildSource?.artifact_id !== snapshot.artifact_id ||
      buildSource.source_sha !== snapshot.source_sha ||
      buildSource.build_config_digest !== snapshot.build_config_digest)) {
    fail('overlay snapshot does not match the authenticated manifest');
  }
  const observation = observationFromKubernetes({
    overlay, environmentId, clusterContext, observedAt, deployments, pods, requireIssueProbes, verifyStorage,
  });
  return attestDeployment({
    overlay, provenance, gitopsRevision, observation, buildSource, provenanceSha256,
  });
}

function readJson(path, label) {
  let text;
  try {
    text = fs.readFileSync(path, 'utf8');
  } catch (error) {
    fail(label + ' is unreadable: ' + error.message);
  }
  try {
    return JSON.parse(text);
  } catch {
    fail(label + ' is not valid JSON');
  }
}

function arg(args, name) {
  const index = args.indexOf('--' + name);
  if (index < 0 || index === args.length - 1) fail('missing --' + name);
  return args[index + 1];
}

function optionalArg(args, name) {
  const index = args.indexOf('--' + name);
  return index < 0 || index === args.length - 1 ? null : args[index + 1];
}

function supplementalArgs(args, environmentId) {
  const requiredRoles = requiredRolesForEnvironment(environmentId);
  if (!requiredRoles.includes('mcp')) {
    for (const key of ['mcp-overlay-path', 'mcp-overlay', 'mcp-deployment-path', 'mcp-deployment']) {
      if (args.includes('--' + key)) {
        fail('MCP supplemental overlay is not registered for environment ' + environmentId);
      }
    }
    return [];
  }
  return [{
    role: 'mcp',
    kustomizationPath: arg(args, 'mcp-overlay-path'),
    kustomizationText: fs.readFileSync(arg(args, 'mcp-overlay'), 'utf8'),
    deploymentPath: arg(args, 'mcp-deployment-path'),
    deploymentText: fs.readFileSync(arg(args, 'mcp-deployment'), 'utf8'),
  }];
}

function main(args) {
  if (args[0] === 'self-test') {
    selfTest();
    return;
  }
  if (args[0] === 'snapshot-reference') {
    const environmentId = arg(args, 'environment');
    const overlayText = fs.readFileSync(arg(args, 'overlay'), 'utf8');
    const overlay = parseEnvironmentContract({
      coreOverlayPath: arg(args, 'overlay-path'),
      coreOverlayText: overlayText,
      supplementalOverlays: supplementalArgs(args, environmentId),
    });
    process.stdout.write(JSON.stringify(snapshotOverlayReference(overlay, overlayText)) + '\n');
    return;
  }
  if (args[0] === 'rollout-sample') {
    const environmentId = arg(args, 'environment');
    const overlayText = fs.readFileSync(arg(args, 'overlay'), 'utf8');
    const overlay = parseEnvironmentContract({
      coreOverlayPath: arg(args, 'overlay-path'),
      coreOverlayText: overlayText,
      supplementalOverlays: supplementalArgs(args, environmentId),
    });
    if (!snapshotOverlayReference(overlay, overlayText)?.selective) {
      fail('rollout sampling requires a role-selective snapshot overlay');
    }
    const sample = rolloutSampleFromKubernetes({
      overlay,
      observedAt: arg(args, 'observed-at'),
      attempt: Number(arg(args, 'attempt')),
      deployments: readJson(arg(args, 'deployments'), 'deployments'),
      pods: readJson(arg(args, 'pods'), 'pods'),
    });
    if (sample === null) {
      process.stdout.write('ROLLOUT_SAMPLE_SKIPPED_V1 missing deployment\n');
      return;
    }
    const samplesPath = arg(args, 'samples');
    let samples = [];
    if (fs.existsSync(samplesPath)) {
      samples = readJson(samplesPath, 'rollout samples');
      if (!Array.isArray(samples)) fail('rollout samples are not an array');
    }
    if (samples.length >= 64) fail('rollout sample series is full');
    samples.push(sample);
    fs.writeFileSync(samplesPath, JSON.stringify(samples, null, 2) + '\n');
    process.stdout.write('ROLLOUT_SAMPLE_V1 attempt=' + sample.attempt +
      ' at=' + sample.at + ' count=' + samples.length + '\n');
    return;
  }
  if (args[0] !== 'attest') fail('usage: attest --overlay-path ... --overlay ... [--mcp-overlay-path ... --mcp-overlay ... --mcp-deployment-path ... --mcp-deployment ...] --gitops-revision ... (--provenance ... [--build-source ...] | --component-provenance ... [--persistentvolumeclaims ... --rollout-samples ...]) --deployments ... --pods ... --cluster-context ... --observed-at ... [--out ...]');
  const environmentId = arg(args, 'environment');
  const provenancePath = optionalArg(args, 'provenance');
  const componentProvenancePath = optionalArg(args, 'component-provenance');
  if (provenancePath === null && componentProvenancePath === null) {
    fail('missing --provenance or --component-provenance');
  }
  let provenance = null;
  if (provenancePath !== null) {
    const provenanceText = fs.readFileSync(provenancePath, 'utf8');
    try {
      provenance = JSON.parse(provenanceText);
    } catch {
      fail('provenance is not valid JSON');
    }
  }
  const componentProvenance = componentProvenancePath === null
    ? null : readJson(componentProvenancePath, 'component-provenance');
  const buildSourcePath = optionalArg(args, 'build-source');
  const buildSource = buildSourcePath ? readJson(buildSourcePath, 'build-source') : null;
  const claimsPath = optionalArg(args, 'persistentvolumeclaims');
  const samplesPath = optionalArg(args, 'rollout-samples');
  if ((claimsPath === null) !== (samplesPath === null)) {
    fail('storage and sampled rollout evidence must be supplied together');
  }
  let storage = null;
  let rolloutObservation = null;
  if (claimsPath !== null) {
    storage = storageObservationFromClaim(
      readJson(claimsPath, 'persistentvolumeclaims'), environmentId);
    const samples = readJson(samplesPath, 'rollout samples');
    if (!Array.isArray(samples) || samples.length === 0) fail('rollout samples are empty');
    rolloutObservation = {
      schema_version: 1, kind: 'nession_rollout_observation', samples,
    };
  }
  const receipt = attestFromObservations({
    overlayPath: arg(args, 'overlay-path'),
    overlayText: fs.readFileSync(arg(args, 'overlay'), 'utf8'),
    supplementalOverlays: supplementalArgs(args, environmentId),
    gitopsRevision: arg(args, 'gitops-revision'),
    provenance,
    componentProvenance,
    buildSource,
    provenanceSha256: buildSource && provenancePath
      ? crypto.createHash('sha256').update(fs.readFileSync(provenancePath, 'utf8')).digest('hex') : null,
    environmentId,
    clusterContext: arg(args, 'cluster-context'),
    observedAt: arg(args, 'observed-at'),
    deployments: readJson(arg(args, 'deployments'), 'deployments'),
    pods: readJson(arg(args, 'pods'), 'pods'),
    storage,
    rolloutObservation,
  });
  const json = JSON.stringify(receipt, null, 2) + '\n';
  const outIndex = args.indexOf('--out');
  if (outIndex >= 0) fs.writeFileSync(args[outIndex + 1], json);
  process.stdout.write(json);
  process.stdout.write(formatDeploymentAttestationReceipt(receipt) + '\n');
}

const OVERLAY_TEXT = [
  'apiVersion: kustomize.config.k8s.io/v1beta1',
  'kind: Kustomization',
  'namespace: nession',
  'nameSuffix: -staging',
  'commonLabels:',
  '  env: staging',
  'images:',
  '- name: ghcr.io/bestnathan/nession-agent',
  '  newName: ghcr.io/bestnathan/nession',
  '  newTag: agent-abcdef1',
  '- name: ghcr.io/bestnathan/nession-server',
  '  newName: ghcr.io/bestnathan/nession',
  '  newTag: server-abcdef1',
  '- name: ghcr.io/bestnathan/nession-ui',
  '  newName: ghcr.io/bestnathan/nession',
  '  newTag: ui-abcdef1',
].join('\n');
const OVERLAY_PATH = 'environments/staging/nession/kustomization.yaml';
const MCP_OVERLAY_PATH = 'environments/staging/mcp/kustomization.yaml';
const MCP_DEPLOYMENT_PATH = 'environments/staging/mcp/deployment.yaml';
const MCP_OVERLAY_TEXT = [
  'apiVersion: kustomize.config.k8s.io/v1beta1',
  'kind: Kustomization',
  'namespace: nession',
  'commonLabels:',
  '  app: nession',
  '  env: staging',
  'resources:',
  '- deployment.yaml',
  'images:',
  '- name: ghcr.io/bestnathan/nession-mcp',
  '  newName: ghcr.io/bestnathan/nession',
  '  newTag: mcp-abcdef1',
].join('\n');
const MCP_DEPLOYMENT_TEXT = [
  'apiVersion: apps/v1',
  'kind: Deployment',
  'metadata:',
  '  name: nession-mcp-staging',
  '  namespace: nession',
  '  labels:',
  '    app: nession',
  '    component: mcp',
  '    env: staging',
  'spec:',
  '  replicas: 1',
].join('\n');
const MCP_SUPPLEMENTAL = {
  role: 'mcp',
  kustomizationPath: MCP_OVERLAY_PATH,
  kustomizationText: MCP_OVERLAY_TEXT,
  deploymentPath: MCP_DEPLOYMENT_PATH,
  deploymentText: MCP_DEPLOYMENT_TEXT,
};
const SOURCE_SHA = 'abcdef1' + 'a'.repeat(33);
const PROVENANCE_SHA = 'f'.repeat(64);
const DIGESTS = { agent: '1', server: '2', ui: '3', mcp: '4' };
const BUILD_SOURCE = {
  schema_version: 1,
  kind: 'nession_staging_build_source',
  repository: 'BestNathan/nession',
  run_id: 46442568175,
  run_attempt: 1,
  workflow_id: 42,
  event: 'push',
  head_branch: 'staging',
  head_sha: SOURCE_SHA,
  path: '.github/workflows/release-staging.yml',
  artifact_id: 123456,
  artifact_name: 'nession-build-provenance',
  artifact_digest: 'sha256:' + 'e'.repeat(64),
};

function provenanceFixture() {
  return {
    schema_version: 1,
    kind: 'nession_build_provenance',
    source_sha: SOURCE_SHA,
    images: Object.fromEntries(STAGING_ROLES.map((roleName) => [roleName, {
      tag: roleName + '-abcdef1', digest: 'sha256:' + DIGESTS[roleName].repeat(64),
    }])),
  };
}

function workloadName(roleName, suffix = '-staging') {
  return 'nession-' + roleName + suffix;
}

function containerName(roleName) {
  return roleName === 'mcp' ? 'nession-mcp' : roleName;
}

function kubernetesFixtures({ roles = STAGING_ROLES, suffix = '-staging', environment = 'staging',
  names = null, mutateDeployments, mutatePods } = {}) {
  const namespace = 'nession';
  const workload = (roleName) => names?.[roleName] ?? workloadName(roleName, suffix);
  const deployments = {
    items: roles.map((roleName) => ({
      metadata: {
        name: workload(roleName),
        namespace,
        uid: 'uid-' + roleName,
        generation: 9,
        labels: { app: 'nession', env: environment },
      },
      spec: { replicas: 1, template: { spec: { containers: [{
        name: containerName(roleName),
        image: 'ghcr.io/bestnathan/nession:' + roleName + '-abcdef1',
      }] } } },
      status: {
        observedGeneration: 9,
        replicas: 1,
        updatedReplicas: 1,
        availableReplicas: 1,
        conditions: [{ type: 'Available', status: 'True' }],
      },
    })),
  };
  const pods = {
    items: roles.map((roleName) => ({
      metadata: {
        name: workload(roleName) + '-abc12',
        namespace,
        labels: { app: 'nession', env: environment },
        ownerReferences: [{ kind: 'ReplicaSet', name: workload(roleName) + '-abc12' }],
      },
      status: {
        phase: 'Running',
        containerStatuses: [{
          name: containerName(roleName),
          image: 'ghcr.io/bestnathan/nession:' + roleName + '-abcdef1',
          imageID: 'ghcr.io/bestnathan/nession@sha256:' + DIGESTS[roleName].repeat(64),
          ready: true,
        }],
      },
    })),
  };
  if (mutateDeployments) mutateDeployments(deployments);
  if (mutatePods) mutatePods(pods);
  return { deployments, pods };
}

function staging01Fixtures(options = {}) {
  return kubernetesFixtures({
    roles: CORE_ROLES, suffix: '-staging-01', environment: 'staging-01', ...options,
  });
}

// Role-selective staging-01 fixture: the Server moves to a new snapshot
// artifact while Agent/UI keep the prior artifact. The overlay and the
// component provenance carry the same per-role identity.
function componentSnapshotManifest(sourceSha, recipe, runId) {
  const identity = buildIdentity(sourceSha, 80, 16, 'sha256:' + recipe);
  return {
    schema_version: 2,
    kind: 'nession_build_provenance',
    repository: 'BestNathan/nession',
    ...identity,
    producer: { workflow_sha: 'c'.repeat(40), run_id: runId, run_attempt: 1 },
    images: Object.fromEntries([...CORE_ROLES, 'mcp'].map((roleName, index) => [roleName, {
      tag: snapshotTag(roleName, identity),
      digests: { [GHCR]: 'sha256:' + String(index + 1).repeat(64) },
      platform_digests: { [GHCR]: {
        amd64: 'sha256:' + String(index + 1).repeat(64),
        arm64: 'sha256:' + String(index + 5).repeat(64),
      } },
    }])),
  };
}

function componentSnapshotBuildSource(manifest, artifactId, artifactDigest, manifestSha256) {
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

function componentProvenanceFixture(updatedSha, retainedSha) {
  const updatedManifest = componentSnapshotManifest(updatedSha, 'a'.repeat(64), 501);
  const retainedManifest = componentSnapshotManifest(retainedSha, 'b'.repeat(64), 401);
  const components = {};
  for (const roleName of CORE_ROLES) {
    const updated = roleName === 'server';
    const manifest = updated ? updatedManifest : retainedManifest;
    const artifactId = updated ? 900 : 800;
    const artifactDigest = 'sha256:' + (updated ? 'd' : 'e').repeat(64);
    const manifestSha256 = (updated ? '1' : '2').repeat(64);
    components[roleName] = {
      artifact_id: artifactId,
      artifact_digest: artifactDigest,
      manifest_sha256: manifestSha256,
      manifest,
      build_source: componentSnapshotBuildSource(manifest, artifactId, artifactDigest, manifestSha256),
    };
  }
  return {
    schema_version: 1,
    kind: 'nession_component_build_provenance',
    source_sha: updatedSha,
    components,
  };
}

function componentOverlayText(provenance, {
  namespace = 'nession-staging-01', suffix = '-staging-01', envLabel = 'staging-01',
} = {}) {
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
  ];
  for (const roleName of CORE_ROLES) {
    const image = provenance.components[roleName].manifest.images[roleName];
    lines.push(
      '  - name: ghcr.io/bestnathan/nession-' + roleName,
      '    newName: ghcr.io/bestnathan/nession',
      '    newTag: ' + image.tag,
      '    digest: ' + image.digests[GHCR],
    );
  }
  lines.push(
    'commonAnnotations:',
    '  nession.dev/snapshot-artifact-id: "900"',
    '  nession.dev/snapshot-artifact-id-agent: "800"',
    '  nession.dev/snapshot-artifact-id-ui: "800"',
    '  nession.dev/updated-roles: server',
  );
  return lines.join('\n');
}

function componentKubernetesFixtures(provenance, {
  namespace = 'nession-staging-01', suffix = '-staging-01', envLabel = 'staging-01',
} = {}) {
  const deployments = { items: [] };
  const pods = { items: [] };
  for (const roleName of CORE_ROLES) {
    const image = provenance.components[roleName].manifest.images[roleName];
    const name = workloadName(roleName, suffix);
    const imageId = 'ghcr.io/bestnathan/nession@' + image.digests[GHCR];
    deployments.items.push({
      metadata: {
        name, namespace, uid: 'uid-' + roleName,
        generation: 9, labels: { app: 'nession', env: envLabel },
      },
      spec: { replicas: 1, template: { spec: { containers: [{
        name: roleName, image: 'ghcr.io/bestnathan/nession:' + image.tag + '@' + image.digests[GHCR],
      }] } } },
      status: {
        observedGeneration: 9, replicas: 1, updatedReplicas: 1, availableReplicas: 1,
        conditions: [{ type: 'Available', status: 'True' }],
      },
    });
    pods.items.push({
      metadata: {
        name: name + '-abc12', namespace,
        uid: 'pod-uid-' + roleName, creationTimestamp: '2026-10-24T15:00:00Z',
        labels: { app: 'nession', env: envLabel },
        ownerReferences: [{ kind: 'ReplicaSet', name: name + '-abc12' }],
      },
      status: {
        phase: 'Running',
        containerStatuses: [{
          name: roleName, image: 'ghcr.io/bestnathan/nession:' + image.tag + '@' + image.digests[GHCR],
          imageID: imageId, ready: true,
        }],
      },
    });
  }
  return { deployments, pods };
}

function selfTest() {
  const base = {
    overlayPath: OVERLAY_PATH,
    overlayText: OVERLAY_TEXT,
    supplementalOverlays: [MCP_SUPPLEMENTAL],
    gitopsRevision: 'b'.repeat(40),
    provenance: provenanceFixture(),
    buildSource: BUILD_SOURCE,
    provenanceSha256: PROVENANCE_SHA,
    environmentId: 'staging',
    clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:00Z',
  };
  const probe = { tcpSocket: { port: 8080 } };
  const issueProbeFixtures = kubernetesFixtures({
    mutateDeployments: ({ items }) => {
      for (const { spec } of items) Object.assign(spec.template.spec.containers[0],
        { startupProbe: probe, readinessProbe: probe });
    },
    mutatePods: ({ items }) => {
      for (const pod of items) {
        const status = pod.status.containerStatuses[0];
        pod.spec = { containers: [{ name: status.name, startupProbe: probe, readinessProbe: probe }] };
        status.started = true;
      }
    },
  });
  const issueProbe = () => attestFromObservations({ ...base, ...issueProbeFixtures, requireIssueProbes: true });
  assert.ok(issueProbe().workloads.every(workload => workload.ready));
  issueProbeFixtures.pods.items[0].status.containerStatuses[0].started = false;
  assert.throws(issueProbe, /no successful startup and readiness probe/);
  issueProbeFixtures.pods.items[0].status.containerStatuses[0].started = true;
  delete issueProbeFixtures.pods.items[0].spec.containers[0].readinessProbe;
  assert.throws(issueProbe, /no successful startup and readiness probe/);
  issueProbeFixtures.pods.items[0].spec.containers[0].readinessProbe = probe;
  delete issueProbeFixtures.deployments.items[0].spec.template.spec.containers[0].startupProbe;
  assert.throws(issueProbe, /missing its startup or readiness probe/);
  const positive = attestFromObservations({ ...base, ...kubernetesFixtures() });
  const stagingOverlay = parseEnvironmentContract({
    coreOverlayPath: OVERLAY_PATH,
    coreOverlayText: OVERLAY_TEXT,
    supplementalOverlays: [MCP_SUPPLEMENTAL],
  });
  assert.equal(positive.source_sha, SOURCE_SHA);
  assert.equal(positive.schema_version, 2);
  assert.deepEqual(positive.role_contract.roles, STAGING_ROLES);
  assert.equal(positive.workloads.length, 4);
  assert.equal(positive.workloads[0].image_id,
    'ghcr.io/bestnathan/nession@sha256:' + '1'.repeat(64));
  assert.equal(positive.workloads[3].role, 'mcp');
  assert.equal(positive.workloads[3].image_id,
    'ghcr.io/bestnathan/nession@sha256:' + '4'.repeat(64));

  // A core-only lane remains a versioned three-role contract; it cannot be
  // confused with Staging's four-role contract.
  const staging01 = attestFromObservations({
    ...base,
    overlayPath: 'environments/staging-01/nession/kustomization.yaml',
    overlayText: OVERLAY_TEXT.replace(/staging/g, 'staging-01'),
    supplementalOverlays: [],
    environmentId: 'staging-01',
    ...staging01Fixtures(),
  });
  assert.equal(staging01.schema_version, 2);
  assert.deepEqual(staging01.role_contract.roles, CORE_ROLES);
  assert.equal(staging01.workloads.length, 3);
  const staging01Receipt = deploymentAttestationReceipt(staging01);
  assert.equal(staging01Receipt.images.length, 3);
  assert.deepEqual(staging01Receipt.role_contract.roles, CORE_ROLES);

  // #5169: role-selective component attestation through the collector. The
  // selective overlay must be bound to authenticated component provenance; a
  // missing or mismatched component fails closed before any receipt.
  const componentUpdatedSha = 'abcdef1' + 'a'.repeat(33);
  const componentRetainedSha = '0'.repeat(7) + 'd'.repeat(33);
  const componentProvenance = componentProvenanceFixture(componentUpdatedSha, componentRetainedSha);
  const componentOverlay = componentOverlayText(componentProvenance);
  const componentBase = {
    overlayPath: 'environments/staging-01/isolated/kustomization.yaml',
    overlayText: componentOverlay,
    gitopsRevision: 'b'.repeat(40),
    provenance: null,
    componentProvenance,
    environmentId: 'staging-01',
    clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:00Z',
    ...componentKubernetesFixtures(componentProvenance),
  };
  const componentReceipt = attestFromObservations(componentBase);
  assert.equal(componentReceipt.schema_version, 2);
  assert.equal(componentReceipt.source_sha, componentUpdatedSha);
  assert.deepEqual(componentReceipt.components.map((entry) => [entry.role, entry.retained]),
    [['agent', true], ['server', false], ['ui', true]]);
  assert.equal(componentReceipt.components[0].source_sha, componentRetainedSha);
  assert.equal(componentReceipt.components[1].artifact_id, 900);
  assert.throws(() => attestFromObservations({ ...componentBase, componentProvenance: null }),
    /role-selective snapshot requires component build provenance/);
  assert.throws(() => attestFromObservations({
    ...componentBase,
    overlayText: componentOverlay.replace(
      'nession.dev/snapshot-artifact-id-agent: "800"', 'nession.dev/snapshot-artifact-id-agent: "801"'),
  }), /agent overlay snapshot does not match the authenticated component/);
  assert.throws(() => attestFromObservations({
    ...componentBase,
    overlayText: componentOverlay.replace(
      /newTag: server-snapshot-[a-f0-9]{40}-[a-f0-9]{64}/,
      'newTag: ' + componentProvenance.components.agent.manifest.images.server.tag),
  }), /server overlay snapshot does not match the authenticated component/);
  assert.throws(() => attestFromObservations({
    overlayPath: OVERLAY_PATH,
    overlayText: OVERLAY_TEXT,
    supplementalOverlays: [MCP_SUPPLEMENTAL],
    gitopsRevision: 'b'.repeat(40),
    provenance: provenanceFixture(),
    componentProvenance,
    environmentId: 'staging',
    clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:00Z',
    ...kubernetesFixtures(),
  }), /component build provenance requires a role-selective snapshot overlay/);

  // #5169: the managed Issue lane adds the measured live evidence. The
  // collector samples every Deployment and pod on every attempt, verifies the
  // registered shared claim, and the policy re-binds both to the topology and
  // refuses any retained-pod restart or storage drift.
  const issueOverlayText = componentOverlayText(componentProvenance, {
    namespace: 'nession', suffix: '-staging-01-isolated', envLabel: 'staging-01-isolated',
  });
  const issueLanePath = 'environments/staging-01/shared-rwx/kustomization.yaml';
  const issueContract = parseEnvironmentContract({
    coreOverlayPath: issueLanePath, coreOverlayText: issueOverlayText,
  });
  const issueFixtures = (provenance = componentProvenance) => componentKubernetesFixtures(provenance, {
    namespace: 'nession', suffix: '-staging-01-isolated', envLabel: 'staging-01-isolated',
  });
  const issueClaims = () => ({ items: [{
    metadata: {
      name: SHARED_RWX_STAGING_01.claim, namespace: SHARED_RWX_STAGING_01.namespace,
      uid: SHARED_RWX_STAGING_01.claim_uid,
    },
    spec: { volumeName: SHARED_RWX_STAGING_01.volume_name, accessModes: ['ReadWriteMany'] },
    status: { phase: 'Bound', accessModes: ['ReadWriteMany'] },
  }] });
  const firstIssueState = issueFixtures();
  const firstIssueSample = rolloutSampleFromKubernetes({
    overlay: issueContract, observedAt: '2026-10-24T16:00:00Z', attempt: 1,
    deployments: firstIssueState.deployments, pods: firstIssueState.pods,
  });
  assert.deepEqual(firstIssueSample.workloads.map((entry) => entry.role), CORE_ROLES);
  // A lane whose Deployment does not exist yet is skipped, never invented.
  assert.equal(rolloutSampleFromKubernetes({
    overlay: issueContract, observedAt: '2026-10-24T16:00:01Z', attempt: 2,
    deployments: { items: firstIssueState.deployments.items.slice(1) },
    pods: firstIssueState.pods,
  }), null);
  // Mid-rollout: a surge candidate is present and not yet ready. Sampling must
  // accept it even though attestation-time convergence would reject it.
  const midRollout = structuredClone(firstIssueState);
  midRollout.pods.items.push({
    metadata: {
      name: 'nession-server-staging-01-isolated-def34', namespace: 'nession',
      uid: 'pod-uid-server-candidate', creationTimestamp: '2026-10-24T16:00:05Z',
      labels: { app: 'nession', env: 'staging-01-isolated' },
      ownerReferences: [{ kind: 'ReplicaSet', name: 'nession-server-staging-01-isolated-def34' }],
    },
    status: {
      phase: 'Pending',
      containerStatuses: [{
        name: 'server', ready: false, state: { waiting: { reason: 'ContainerCreating' } },
      }],
    },
  });
  const midRolloutSample = rolloutSampleFromKubernetes({
    overlay: issueContract, observedAt: '2026-10-24T16:00:06Z', attempt: 2,
    deployments: midRollout.deployments, pods: midRollout.pods,
  });
  const midServer = midRolloutSample.workloads.find((entry) => entry.role === 'server');
  assert.equal(midServer.pods.length, 2);
  assert.equal(midServer.pods.find((pod) => pod.uid === 'pod-uid-server-candidate').reason,
    'ContainerCreating');
  assert.equal(midServer.pods.find((pod) => pod.uid === 'pod-uid-server-candidate').ready, false);
  const secondIssueState = structuredClone(firstIssueState);
  const serverPod = secondIssueState.pods.items.find(
    (pod) => pod.metadata.name.startsWith('nession-server-staging-01-isolated-'));
  serverPod.metadata.uid = 'pod-uid-server-forward';
  serverPod.metadata.creationTimestamp = '2026-10-24T16:00:07Z';
  const secondIssueSample = rolloutSampleFromKubernetes({
    overlay: issueContract, observedAt: '2026-10-24T16:00:10Z', attempt: 3,
    deployments: secondIssueState.deployments, pods: secondIssueState.pods,
  });
  const issueStorage = storageObservationFromClaim(issueClaims(), 'staging-01');
  const issueReceipt = attestFromObservations({
    overlayPath: issueLanePath, overlayText: issueOverlayText,
    gitopsRevision: 'b'.repeat(40), provenance: null, componentProvenance,
    environmentId: 'staging-01', clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:10Z',
    ...secondIssueState, storage: issueStorage,
    rolloutObservation: { schema_version: 1, kind: 'nession_rollout_observation',
      samples: [firstIssueSample, secondIssueSample] },
  });
  assert.equal(issueReceipt.storage.claim_uid, SHARED_RWX_STAGING_01.claim_uid);
  assert.equal(issueReceipt.storage.volume_uid, SHARED_RWX_STAGING_01.volume_uid);
  assert.equal(issueReceipt.rollout_observation.samples.length, 2);
  assert.equal(issueReceipt.rollout_observation.samples[1].workloads
    .find((entry) => entry.role === 'server').pods[0].uid, 'pod-uid-server-forward');
  const issueBase = {
    overlayPath: issueLanePath, overlayText: issueOverlayText,
    gitopsRevision: 'b'.repeat(40), provenance: null, componentProvenance,
    environmentId: 'staging-01', clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:10Z', ...secondIssueState,
  };
  assert.throws(() => attestFromObservations({ ...issueBase }), /verified claim and sampled rollout/);
  const driftedAgent = structuredClone(secondIssueSample);
  driftedAgent.workloads.find((entry) => entry.role === 'agent').pods[0].uid = 'pod-uid-agent-other';
  assert.throws(() => attestFromObservations({
    ...issueBase, storage: issueStorage,
    rolloutObservation: { schema_version: 1, kind: 'nession_rollout_observation',
      samples: [firstIssueSample, driftedAgent] },
  }), /agent retained pod identity changed/);
  const unreadyAgent = structuredClone(secondIssueSample);
  unreadyAgent.workloads.find((entry) => entry.role === 'agent').pods[0].ready = false;
  assert.throws(() => attestFromObservations({
    ...issueBase, storage: issueStorage,
    rolloutObservation: { schema_version: 1, kind: 'nession_rollout_observation',
      samples: [firstIssueSample, unreadyAgent] },
  }), /agent retained pod was not continuously ready/);
  const wrongClaim = structuredClone(issueStorage);
  wrongClaim.claim_uid = '00000000-0000-4000-8000-000000000000';
  assert.throws(() => attestFromObservations({
    ...issueBase, storage: wrongClaim,
    rolloutObservation: { schema_version: 1, kind: 'nession_rollout_observation',
      samples: [firstIssueSample, secondIssueSample] },
  }), /disagrees with the registered shared claim/);

  // A failed role-selective observation still emits the bounded, sanitized
  // diagnostic with each role's own component identity.
  const componentDiagnostic = deploymentIdentityFailureObservation({
    overlayPath: componentBase.overlayPath,
    overlayText: componentBase.overlayText,
    gitopsRevision: componentBase.gitopsRevision,
    provenance: componentProvenance,
    deployments: componentBase.deployments,
    pods: componentBase.pods,
    error: new Error('server workload is not ready'),
  });
  assert.equal(componentDiagnostic.source_sha, componentUpdatedSha);
  assert.deepEqual(componentDiagnostic.roles.map((entry) => entry.role), CORE_ROLES);
  assert.equal(componentDiagnostic.roles[1].expected_tag,
    componentProvenance.components.server.manifest.images.server.tag);
  assert.equal(componentDiagnostic.roles[0].expected_tag,
    componentProvenance.components.agent.manifest.images.agent.tag);

  // A legacy schema-v1 three-role receipt (no role contract) remains readable
  // as historical evidence and is never upgraded into four-role proof.
  const legacyOverlay = parseEnvironmentOverlay(OVERLAY_PATH, OVERLAY_TEXT);
  const legacyObservation = observationFromKubernetes({
    overlay: legacyOverlay,
    environmentId: 'staging',
    clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:00Z',
    ...kubernetesFixtures(),
  });
  const legacyReceipt = attestDeployment({
    overlay: legacyOverlay,
    provenance: provenanceFixture(),
    gitopsRevision: 'b'.repeat(40),
    observation: legacyObservation,
  });
  assert.equal(legacyReceipt.schema_version, 1);
  assert.equal(legacyReceipt.role_contract, undefined);
  assert.equal(legacyReceipt.workloads.length, 3);
  const legacyLogReceipt = deploymentAttestationReceipt(legacyReceipt);
  assert.equal(legacyLogReceipt.images.length, 3);
  assert.equal(legacyLogReceipt.role_contract, undefined);

  // The bounded log receipt carries the canonical identity the Acceptance
  // collector attests; it must reject anything the canonical attestation
  // itself could not have produced.
  const receipt = deploymentAttestationReceipt(positive);
  assert.equal(receipt.schema_version, 1);
  assert.equal(receipt.kind, 'nession_deployment_attestation_receipt');
  assert.equal(receipt.environment_id, positive.environment_id);
  assert.equal(receipt.source_sha, positive.source_sha);
  assert.equal(receipt.images.length, STAGING_ROLES.length);
  assert.deepEqual(receipt.role_contract.roles, STAGING_ROLES);
  assert.equal(
    formatDeploymentAttestationReceipt(positive).startsWith(DEPLOYMENT_ATTESTATION_LOG_PREFIX), true);
  assert.throws(() => deploymentAttestationReceipt({ ...positive, source_sha: 'main' }), /source SHA/);
  assert.throws(() => deploymentAttestationReceipt({ ...positive, status: 'Stale' }), /Attested/);
  assert.throws(() => deploymentAttestationReceipt({ ...positive, images: positive.images.slice(0, 2) }),
    /every image role/);
  assert.throws(() => deploymentAttestationReceipt({ ...positive, cluster_context: 'ci\nforged' }),
    /single line/);
  // The collector parses the line back from a job log; exactly one receipt is
  // admissible and a forged shape is rejected.
  const line = formatDeploymentAttestationReceipt(positive);
  // GitHub Actions echoes the attest step's `run:` script. The echoed
  // `grep '^DEPLOYMENT_ATTESTATION_V1 '` line contains the prefix but is not
  // an emitted receipt (#4259).
  const echoedScript = "          grep '^DEPLOYMENT_ATTESTATION_V1 ' \\";
  assert.deepEqual(parseDeploymentAttestationReceipt('step log\n' + line + '\nnext'), receipt);
  assert.deepEqual(parseDeploymentAttestationReceipt('\u001b[36;1m' + line + '\u001b[0m'), receipt);
  assert.deepEqual(parseDeploymentAttestationReceipt(echoedScript + '\n' + line), receipt);
  assert.throws(() => parseDeploymentAttestationReceipt(echoedScript), /missing or ambiguous/);
  assert.throws(() => parseDeploymentAttestationReceipt('no receipt'), /missing or ambiguous/);
  assert.throws(() => parseDeploymentAttestationReceipt(echoedScript + '\n' + line + '\n' + line),
    /missing or ambiguous/);
  assert.throws(() => parseDeploymentAttestationReceipt(echoedScript + '\n' +
    DEPLOYMENT_ATTESTATION_LOG_PREFIX + '{'), /invalid deployment attestation receipt JSON/);
  assert.throws(() => parseDeploymentAttestationReceipt(DEPLOYMENT_ATTESTATION_LOG_PREFIX + '{'),
    /invalid deployment attestation receipt JSON/);
  assert.throws(() => parseDeploymentAttestationReceipt(DEPLOYMENT_ATTESTATION_LOG_PREFIX +
    JSON.stringify({ ...receipt, kind: 'other' })), /invalid deployment attestation receipt kind/);
  assert.throws(() => parseDeploymentAttestationReceipt(DEPLOYMENT_ATTESTATION_LOG_PREFIX +
    JSON.stringify({ ...receipt, source_sha: 'main' })), /source SHA/);

  // #3964: Kubernetes/containerd may normalize the *display* status.image
  // to a digest reference. The trusted Deployment spec + exact container
  // name and immutable imageID still prove the real workload identity.
  const aliasFixtures = kubernetesFixtures({ mutatePods: pods => {
    for (const pod of pods.items) {
      const status = pod.status.containerStatuses[0];
      const roleName = pod.metadata.name.split('-')[1];
      status.image = 'mirror.example.com/nession@sha256:' +
        DIGESTS[roleName].repeat(64);
    }
  } });
  const aliased = attestFromObservations({ ...base, ...aliasFixtures });
  assert.deepEqual(aliased, positive);

  // #3953: a published MCP image may be present in trusted provenance for a
  // core-only lane. It is validated, but it never becomes an implicit workload
  // of a three-role contract.
  const published = attestDeployment({
    overlay: legacyOverlay,
    provenance: provenanceFixture(),
    gitopsRevision: 'b'.repeat(40),
    observation: legacyObservation,
  });
  assert.deepEqual(published, legacyReceipt);

  // A registry mirror may rewrite the pod status image reference while the
  // immutable role tag stays the same. The observer matches the tag suffix;
  // attestation still binds the digest to trusted provenance.
  const mirrorFixtures = kubernetesFixtures();
  for (const pod of mirrorFixtures.pods.items) {
    const roleName = pod.metadata.name.split('-')[1];
    pod.status.containerStatuses[0].image =
      'mirror.example.com/nession:' + roleName + '-abcdef1';
  }
  const mirrorObservation = observationFromKubernetes({
    overlay: stagingOverlay,
    environmentId: 'staging',
    clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:00Z',
    deployments: mirrorFixtures.deployments,
    pods: mirrorFixtures.pods,
  });
  assert.equal(mirrorObservation.workloads.length, 4);
  // #4304: the observer binds the immutable imageID digest reported by the ready
  // role container, not the mutable image tag (a mirror tag rewrite is covered by
  // mirrorFixtures above). A pod that reports no matching role container status
  // cannot attest the deployment image and must fail closed.
  const noRoleStatusFixtures = kubernetesFixtures();
  noRoleStatusFixtures.pods.items[0].status.containerStatuses[0].name = 'unrelated-sidecar';
  assert.throws(() => observationFromKubernetes({
    overlay: stagingOverlay,
    environmentId: 'staging',
    clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:00Z',
    deployments: noRoleStatusFixtures.deployments,
    pods: noRoleStatusFixtures.pods,
  }), /no ready pod reports the agent deployment image/);

  // #2523: lanes share one namespace, so a sibling whose name extends this
  // deployment (nession-agent-staging vs nession-agent-staging-01) has pods in
  // the same list. They must never be adopted by the shorter lane; the old
  // startsWith match did exactly that and then failed on the env label.
  const siblingFixtures = kubernetesFixtures();
  for (const roleName of STAGING_ROLES) {
    const sibling = structuredClone(
      siblingFixtures.pods.items.find((pod) => pod.metadata.name.includes('-' + roleName + '-')));
    sibling.metadata.name = workloadName(roleName, '-staging-01') + '-zz999';
    sibling.metadata.labels.env = 'staging-01';
    sibling.metadata.ownerReferences[0].name = workloadName(roleName, '-staging-01') + '-zz999';
    siblingFixtures.pods.items.push(sibling);
  }
  const siblingObservation = observationFromKubernetes({
    overlay: stagingOverlay,
    environmentId: 'staging',
    clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:00Z',
    deployments: siblingFixtures.deployments,
    pods: siblingFixtures.pods,
  });
  assert.equal(siblingObservation.workloads.length, 4);
  const onlySibling = kubernetesFixtures();
  onlySibling.pods.items = siblingFixtures.pods.items.filter(
    (pod) => pod.metadata.labels.env === 'staging-01');
  assert.throws(() => observationFromKubernetes({
    overlay: stagingOverlay,
    environmentId: 'staging',
    clusterContext: 'home-k8s',
    observedAt: '2026-10-24T16:00:00Z',
    deployments: onlySibling.deployments,
    pods: onlySibling.pods,
  }), /missing running pod for agent/);

  const reject = (mutations, pattern) => {
    const fixtures = kubernetesFixtures(mutations);
    try {
      attestFromObservations({ ...base, ...fixtures });
    } catch (error) {
      if (pattern.test(error.message)) return;
      throw new Error('unexpected rejection ' + pattern + ': ' + error.message);
    }
    throw new Error('missing rejection ' + pattern);
  };
  assert.throws(() => attestFromObservations({ ...base, ...kubernetesFixtures(), environmentId: 'staging-01' }),
    /environment does not match/);
  assert.throws(() => attestFromObservations({ ...base, ...kubernetesFixtures(), observedAt: '' }),
    /observation timestamp/);
  reject({ mutateDeployments: (d) => { d.items.splice(2, 1); } }, /missing ui deployment/);
  reject({ mutateDeployments: (d) => { d.items.splice(3, 1); } }, /missing mcp deployment/);
  reject({ mutateDeployments: (d) => { d.items.push(structuredClone(d.items[1])); } },
    /duplicate server deployment/);
  reject({ mutateDeployments: (d) => { d.items[1].metadata.namespace = 'nession-staging-01'; } },
    /namespace does not match/);
  reject({ mutateDeployments: (d) => { d.items[1].status.observedGeneration = 8; } },
    /observed generation is stale/);
  reject({ mutateDeployments: (d) => { d.items[1].status.conditions[0].status = 'False'; } },
    /not Available/);
  reject({ mutateDeployments: (d) => { d.items[1].status.availableReplicas = 0; } },
    /no available replica/);
  reject({ mutateDeployments: (d) => {
    d.items[1].spec.template.spec.containers.push({
      name: 'duplicate', image: 'ghcr.io/bestnathan/nession:server-abcdef1',
    });
  } }, /exactly one role container/);
  reject({ mutateDeployments: (d) => {
    d.items[1].spec.template.spec.containers[0].image = 'ghcr.io/bestnathan/nession:server-abcdef2';
  } }, /image does not match/);
  reject({ mutatePods: (p) => { p.items.splice(2, 1); } }, /missing running pod for ui/);
  reject({ mutatePods: (p) => { p.items.splice(3, 1); } }, /missing running pod for mcp/);
  reject({ mutatePods: (p) => { p.items[1].status.phase = 'Pending'; } }, /not Running/);
  reject({ mutatePods: (p) => { p.items[1].status.containerStatuses[0].ready = false; } },
    /container is not ready/);
  reject({ mutatePods: (p) => { p.items[3].status.containerStatuses[0].ready = false; } },
    /mcp pod container is not ready/);
  reject({ mutatePods: (p) => {
    p.items[1].status.containerStatuses[0].name = 'unknown-container';
  } }, /no ready pod reports the server deployment image/);
  reject({ mutatePods: (p) => {
    p.items[1].status.containerStatuses.push(
      structuredClone(p.items[1].status.containerStatuses[0]));
  } }, /duplicate role container statuses/);
  reject({ mutatePods: (p) => { p.items[1].metadata.labels.env = 'staging-01'; } },
    /env label does not match/);
  reject({ mutatePods: (p) => {
    p.items[1].status.containerStatuses[0].imageID = 'ghcr.io/bestnathan/nession@sha256:' + 'f'.repeat(64);
  } }, /pods disagree|imageID does not match/);
  reject({ mutateDeployments: (d) => {
    d.items[1].spec.replicas = 2;
    d.items[1].status.replicas = 2;
    d.items[1].status.updatedReplicas = 2;
    d.items[1].status.availableReplicas = 2;
  }, mutatePods: (p) => {
    p.items.push(structuredClone(p.items[1]));
    p.items.at(-1).metadata.name = 'nession-server-staging-def34';
    p.items.at(-1).metadata.ownerReferences[0].name = 'nession-server-staging-def34';
    p.items.at(-1).status.containerStatuses[0].imageID = 'ghcr.io/bestnathan/nession@sha256:' + 'f'.repeat(64);
  } }, /pods disagree on the running imageID/);

  // #4354: incident regression. The desired template already pins the new tag
  // while the previous ReplicaSet's ready pod is the only witness
  // (updatedReplicas has not reached spec.replicas). The old collector bound
  // that stale imageID and rejected the trusted provenance digest as permanent
  // (class=digest, retryable=false, exit 2 on attempt 1/18). The converged
  // rollout invariant must instead surface a bounded retryable rollout state,
  // and attest the same provenance once the desired revision has rolled out.
  const staleRevision = kubernetesFixtures({ mutateDeployments: (d) => {
    d.items[2].status.updatedReplicas = 0;
  }, mutatePods: (p) => {
    p.items[2].metadata.name = 'nession-ui-staging-old11';
    p.items[2].metadata.ownerReferences[0].name = 'nession-ui-staging-old11';
    p.items[2].status.containerStatuses[0].image = 'ghcr.io/bestnathan/nession:ui-abcdef0';
    p.items[2].status.containerStatuses[0].imageID =
      'ghcr.io/bestnathan/nession@sha256:' + 'e'.repeat(64);
  }});
  let staleError;
  try {
    attestFromObservations({ ...base, ...staleRevision });
  } catch (error) {
    staleError = error;
  }
  assert.ok(staleError, 'an unconverged desired revision must not attest');
  assert.match(staleError.message, /ui deployment rollout has not converged to the desired template/);
  assert.equal(deploymentReadinessRetryable(staleError), true);
  const staleRejection = deploymentIdentityRejection(staleError);
  assert.equal(staleRejection.class, 'readiness');
  assert.equal(staleRejection.retryable, true);
  const rolloutObservation = deploymentIdentityFailureObservation({
    ...base, ...staleRevision, error: staleError,
  });
  assert.equal(rolloutObservation.rejection_class, 'readiness');
  assert.equal(rolloutObservation.retryable, true);
  assert.equal(rolloutObservation.roles[2].desired_replicas, 1);
  assert.equal(rolloutObservation.roles[2].updated_replicas, 0);
  assert.equal(rolloutObservation.roles[2].status_replicas, 1);
  assert.equal(rolloutObservation.roles[2].matching_pods, 1);
  // Negative-then-positive: the identical provenance attests once the desired
  // revision's pod is the sole ready witness.
  const rolledOut = structuredClone(staleRevision);
  rolledOut.deployments.items[2].status.updatedReplicas = 1;
  rolledOut.pods.items[2].metadata.name = 'nession-ui-staging-abc12';
  rolledOut.pods.items[2].metadata.ownerReferences[0].name = 'nession-ui-staging-abc12';
  rolledOut.pods.items[2].status.containerStatuses[0].image =
    'ghcr.io/bestnathan/nession:ui-abcdef1';
  rolledOut.pods.items[2].status.containerStatuses[0].imageID =
    'ghcr.io/bestnathan/nession@sha256:' + '3'.repeat(64);
  const rolledAttestation = attestFromObservations({ ...base, ...rolledOut });
  assert.equal(rolledAttestation.source_sha, SOURCE_SHA);
  assert.equal(rolledAttestation.workloads[2].image_id,
    'ghcr.io/bestnathan/nession@sha256:' + '3'.repeat(64));

  // Surge window: the new pod exists but its role-container status is not yet
  // reported; the old ready pod must not become the sole identity witness.
  const surge = kubernetesFixtures({ mutateDeployments: (d) => {
    d.items[2].status.replicas = 2;
    d.items[2].status.updatedReplicas = 1;
  }, mutatePods: (p) => {
    const old = structuredClone(p.items[2]);
    old.metadata.name = 'nession-ui-staging-old11';
    old.metadata.ownerReferences[0].name = 'nession-ui-staging-old11';
    old.status.containerStatuses[0].imageID = 'ghcr.io/bestnathan/nession@sha256:' + 'e'.repeat(64);
    p.items[2].status.containerStatuses = [];
    p.items.push(old);
  }});
  assert.throws(() => attestFromObservations({ ...base, ...surge }),
    /ui deployment rollout has not converged to the desired template/);
  assert.equal(deploymentReadinessRetryable(
    Error('ui deployment rollout has not converged to the desired template')), true);

  // A status snapshot claiming convergence while a previous-revision pod
  // lingers is inconsistent; the observed pod count must agree with the
  // converged replica count before any imageID is bound.
  const straggler = kubernetesFixtures({ mutatePods: (p) => {
    const old = structuredClone(p.items[2]);
    old.metadata.name = 'nession-ui-staging-old11';
    old.metadata.ownerReferences[0].name = 'nession-ui-staging-old11';
    old.status.containerStatuses[0].imageID = 'ghcr.io/bestnathan/nession@sha256:' + 'e'.repeat(64);
    p.items.push(old);
  }});
  assert.throws(() => attestFromObservations({ ...base, ...straggler }),
    /ui deployment rollout has not converged to the desired template/);

  // An unknown rollout state fails closed as retryable, never as a permanent
  // digest verdict.
  const unknownRollout = kubernetesFixtures({ mutateDeployments: (d) => {
    delete d.items[2].status.updatedReplicas;
  }});
  assert.throws(() => attestFromObservations({ ...base, ...unknownRollout }),
    /ui deployment rollout has not converged to the desired template/);


  // Only finite-lived readiness conditions qualify for a bounded rerun.
  for (const transient of [
    'agent pod is not Running',
    'server pod container is not ready',
    'ui deployment is not Available',
    'agent deployment observed generation is stale',
    'ui deployment rollout has not converged to the desired template',
    'server pods disagree on the running imageID',
    'missing running pod for agent deployment',
    'no ready pod reports the ui deployment image',
    'missing server deployment nession-server-staging',
  ]) assert.equal(deploymentReadinessRetryable(Error(transient)), true, transient);
  for (const critical of [
    'agent pod env label does not match the trusted overlay',
    'agent workload imageID does not match the immutable provenance digest',
    'server deployment namespace does not match the trusted overlay',
    'build provenance source_sha must be a 40-character hex SHA',
    'duplicate agent deployment nession-agent-staging',
    'unexpected parameter',
  ]) assert.equal(deploymentReadinessRetryable(Error(critical)), false, critical);

  // #3686: rolling readiness includes actual source/revision/role evidence;
  // nonretryable integrity problems remain nonretryable and hostile data hidden.
  const observed = deploymentIdentityFailureObservation({
    ...base, ...kubernetesFixtures(), error: Error('server pod is not Running'),
  });
  assert.equal(observed.source_sha, SOURCE_SHA);
  assert.equal(observed.gitops_revision, 'b'.repeat(40));
  assert.equal(observed.retryable, true);
  assert.equal(observed.rejection_class, 'readiness');
  assert.equal(observed.roles.length, 4);
  assert.equal(observed.roles[0].expected_tag, 'agent-abcdef1');
  assert.equal(observed.roles[0].observed_tag, 'agent-abcdef1');
  assert.equal(observed.roles[3].expected_tag, 'mcp-abcdef1');
  assert.equal(observed.roles[3].observed_tag, 'mcp-abcdef1');
  assert.equal(observed.roles[0].observed_tag, 'agent-abcdef1');
  assert.deepEqual(observed.roles[0].observed_digests, ['sha256:' + '1'.repeat(64)]);
  const stale = kubernetesFixtures({mutateDeployments: d => {
    d.items[1].status.observedGeneration = 2;
    d.items[1].status.availableReplicas = 0;
  }});
  const staleObservation = deploymentIdentityFailureObservation({
    ...base, ...stale, error: Error('server deployment observed generation is stale'),
  });
  assert.equal(staleObservation.roles[1].generation, 9);
  assert.equal(staleObservation.roles[1].observed_generation, 2);
  assert.equal(staleObservation.roles[1].available_replicas, 0);
  assert.equal(staleObservation.retryable, true);
  const permanent = deploymentIdentityFailureObservation({
    ...base, ...kubernetesFixtures(),
    error: Error('agent workload imageID does not match the immutable provenance digest'),
  });
  assert.equal(permanent.retryable, false);
  assert.equal(permanent.rejection_class, 'digest');
  const malicious = kubernetesFixtures({mutatePods: p => {
    p.items[0].metadata.name = 'secret=ghs_sensitive';
    p.items[0].status.containerStatuses[0].imageID =
      'ghcr.io/unsafe@sha256:' + 'f'.repeat(64) + '\nsecret=ghs_sensitive';
  }});
  const redacted = deploymentIdentityFailureObservation({
    ...base, ...malicious, error: Error('agent pod is not Running'),
  });
  assert.equal(JSON.stringify(redacted).includes('ghs_sensitive'), false);
  assert.deepEqual(redacted.roles[0].observed_digests, []);
  assert.throws(() => deploymentIdentityFailureObservation({
    ...base, ...kubernetesFixtures(), gitopsRevision: 'invalid',
    error: Error('agent pod is not Running'),
  }), /invalid read-only identity observation/);
  assert.throws(() => deploymentIdentityFailureObservation({
    ...base, ...kubernetesFixtures(), provenance: {...provenanceFixture(), source_sha: 'invalid'},
    error: Error('agent pod is not Running'),
  }), /source_sha/);

  // #3318: the workflow may print only this bounded rejection receipt.
  // Known collector/policy messages keep their class and exact text; a
  // hostile or unexpected message is withheld without leaking its body.
  const digestRejection = deploymentIdentityRejection(
    Error('agent workload imageID does not match the immutable provenance digest'));
  assert.deepEqual(digestRejection, {
    schema_version: 1,
    kind: 'nession_deployment_identity_rejection',
    class: 'digest',
    retryable: false,
    message: 'agent workload imageID does not match the immutable provenance digest',
  });
  const namespaceRejection = deploymentIdentityRejection(
    Error('server deployment namespace does not match the trusted overlay'));
  assert.equal(namespaceRejection.class, 'namespace');
  const readinessRejection = deploymentIdentityRejection(Error('server pod is not Running'));
  assert.equal(readinessRejection.class, 'readiness');
  assert.equal(readinessRejection.retryable, true);
  // #5169: the role-selective storage/rollout invariants are bounded collector
  // messages, not hostile input. Keep their exact text in the rejection
  // receipt so a failed observation never degrades to "unclassified".
  for (const known of [
    'rollout sample is unordered, stale, or after the attestation',
    'rollout sample must cover every registered workload',
    'storage observation requires a bound claim',
    'registered Issue storage claim is not Bound RWX to its approved PV',
  ]) {
    const rejection = deploymentIdentityRejection(Error(known));
    assert.equal(rejection.class, 'observation', known);
    assert.equal(rejection.message, known);
  }
  for (const known of [
    'no ready pod reports the server deployment image',
    'missing running pod for agent deployment',
    'missing ui deployment nession-ui-staging',
  ]) {
    const rejection = deploymentIdentityRejection(Error(known));
    assert.equal(rejection.class, 'readiness', known);
    assert.equal(rejection.message, known);
  }
  assert.equal(deploymentIdentityRejection(Error(
    'no ready pod reports the secret=ghs_sensitive deployment image')).message,
    WITHHELD_REJECTION_MESSAGE);
  const sourceRejection = deploymentIdentityRejection(
    Error('build provenance source_sha must be a 40-character hex SHA'));
  assert.equal(sourceRejection.class, 'source');
  const inputRejection = deploymentIdentityRejection(Error('missing --overlay'));
  assert.equal(inputRejection.class, 'input');
  for (const hostile of [
    'token=ghs_secretvalue',
    'first line\nsecond line',
    'unexpected TypeError: cannot read properties of undefined',
    'agent ' + 'x'.repeat(200),
  ]) {
    const rejection = deploymentIdentityRejection(Error(hostile));
    assert.equal(rejection.class, 'unknown', hostile);
    assert.equal(rejection.message, WITHHELD_REJECTION_MESSAGE, hostile);
    assert.equal(JSON.stringify(rejection).includes('secretvalue'), false, hostile);
    assert.equal(formatDeploymentIdentityRejection(Error(hostile)).split('\n').length, 1, hostile);
  }
  assert.equal(
    formatDeploymentIdentityRejection(Error('agent pod is not Running'))
      .startsWith(DEPLOYMENT_IDENTITY_REJECTION_LOG_PREFIX),
    true);

  console.log('deployment-identity-collect: Kubernetes observation mapping scenarios passed');
}

if (process.argv[1]?.endsWith('deployment-identity-collect.mjs')) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    const rejection = deploymentIdentityRejection(error);
    if (process.argv[2] === 'attest') {
      try {
        const args = process.argv.slice(2);
        // A role-selective lane carries component provenance instead of one
        // build source; the diagnostic supports both shapes.
        const provenanceFile = optionalArg(args, 'provenance') ??
          optionalArg(args, 'component-provenance');
        const diagnostic = deploymentIdentityFailureObservation({
          overlayPath: arg(args, 'overlay-path'),
          overlayText: fs.readFileSync(arg(args, 'overlay'), 'utf8'),
          supplementalOverlays: supplementalArgs(args, arg(args, 'environment')),
          gitopsRevision: arg(args, 'gitops-revision'),
          provenance: readJson(provenanceFile, 'provenance'),
          deployments: readJson(arg(args, 'deployments'), 'deployments'),
          pods: readJson(arg(args, 'pods'), 'pods'),
          error,
        });
        console.error(DEPLOYMENT_IDENTITY_OBSERVATION_LOG_PREFIX +
          JSON.stringify(diagnostic));
      } catch {
        // No raw fallback on malformed/hostile observations or provenance.
      }
    }
    console.error('deployment-identity-collect: ' + error.message);
    // The structured line is the only diagnostic the trusted workflow may
    // surface; arbitrary stderr stays runner-local (#3318).
    console.error(DEPLOYMENT_IDENTITY_REJECTION_LOG_PREFIX + JSON.stringify(rejection));
    // EX_TEMPFAIL is handled only by the trusted workflow's bounded retry
    // loop. No retryable attempt writes an attestation or an Acceptance Pass.
    process.exitCode = process.argv[2] === 'attest' && rejection.retryable ? 75 : 2;
  }
}
