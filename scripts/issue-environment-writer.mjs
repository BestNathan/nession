// Plans and stages one transaction inside the existing GitOps writer checkout.
// Only gitops-commit.sh may commit or push it.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { constants, lstatSync, mkdirSync, readFileSync, unlinkSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { requiredRolesForEnvironment } from './deployment-identity-policy.mjs';
import { GHCR } from './ci/snapshot-provenance.mjs';
import { ISSUE_ALLOCATION_ID, compareRequests, planClosedIssueReleases, transitionPool, validatePool, validRequest } from './issue-environment-lifecycle.mjs';
import { ISSUE_ENVIRONMENT_REPO, readIssueLifecycleEpoch, readNativeIssue } from './issue-environment-command.mjs';
import { stageIssueSlotCredential } from './issue-environment-credential.mjs';
import { readTrustedIssueDeployments } from './issue-environment-proof.mjs';
import { verifyIssueEnvironmentSource } from './issue-environment-source.mjs';
import { githubFetcher } from './lib/agent/github-read.mjs';

import { ISSUE_POOL_PATH } from './issue-environment-contract.mjs';
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { CLEANUP_FENCE, verifyIssueCleanupEgress } from './issue-environment-cleanup-observe.mjs';

export const ISSUE_ENVIRONMENT_RUNTIME_PATCH = 'issue-environment-server-runtime.yaml';
const COOPERATIVE_HANDOFF_PATCHES = ['patch-agent-handoff.yaml', 'patch-server-handoff-rolling.yaml'];

// Pooled Issue environments start from a fresh data volume. The operator
// cooperative-handoff rehearsal patches assume an existing managed build root
// and a fixed predecessor/instance pair, so a fresh slot cannot become ready.
// Normalize only overlays that still carry those rehearsal patch entries to a
// single-writer Server with a truthful /api/ready probe behind nginx.
export const ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT = `# Single-writer Server runtime for pooled Issue environments.
# Removes the #5169 cooperative handoff rehearsal patch dependency while
# keeping readiness bound to the real Rust /api/ready endpoint behind nginx.
apiVersion: apps/v1
kind: Deployment
metadata:
  name: nession-server
spec:
  template:
    spec:
      containers:
        - name: nession-server
          readinessProbe:
            httpGet:
              path: /api/ready
              port: 10080
              scheme: HTTP
            initialDelaySeconds: 1
            periodSeconds: 2
            failureThreshold: 2
`;

function handoffPatchName(value) {
  const normalized = value.replace(/^\.\//, '');
  if (COOPERATIVE_HANDOFF_PATCHES.includes(normalized)) return normalized;
  return COOPERATIVE_HANDOFF_PATCHES.find(name => normalized.endsWith('/' + name)) ?? null;
}

function runtimePatchReference(value) {
  const normalized = value.replace(/^\.\//, '');
  return normalized === ISSUE_ENVIRONMENT_RUNTIME_PATCH ||
    normalized.endsWith('/' + ISSUE_ENVIRONMENT_RUNTIME_PATCH);
}

function overlayPatchPath(line) {
  const match = /^\s*(?:-\s+)?path:\s*(['"]?)([^'"\s#]+)\1\s*(?:#.*)?$/.exec(line);
  return match ? match[2] : null;
}

function overlayPatchEntryName(line) {
  if (!/^\s*-\s/.test(line)) return null;
  const path = overlayPatchPath(line);
  return path ? handoffPatchName(path) : null;
}

function overlayReferencesHandoffPatch(line) {
  const path = overlayPatchPath(line);
  if (path && handoffPatchName(path)) return true;
  const bare = /^\s*-\s+['"]?([^'"\s#]+)['"]?\s*(?:#.*)?$/.exec(line);
  return Boolean(bare && handoffPatchName(bare[1]));
}

export function normalizeIssueEnvironmentRuntimeKustomization(text) {
  if (typeof text !== 'string') throw new Error('Issue environment overlay must be text');
  const source = text.replace(/\r\n?/g, '\n');
  const lines = source.split('\n');
  let start = -1;
  let end = lines.length;
  for (let index = 0; index < lines.length; index += 1) {
    const key = /^([A-Za-z][A-Za-z0-9_-]*):/.exec(lines[index])?.[1];
    if (key === 'patches' && start === -1) start = index;
    else if (start !== -1 && index > start && key) { end = index; break; }
  }
  let handoff = false;
  let runtimeEntries = 0;
  if (start !== -1) {
    for (let index = start + 1; index < end; index += 1) {
      const path = overlayPatchPath(lines[index]);
      if (!path) continue;
      if (overlayReferencesHandoffPatch(lines[index])) handoff = true;
      if (runtimePatchReference(path)) runtimeEntries += 1;
    }
  }
  if (runtimeEntries > 1) throw new Error('duplicate Issue environment runtime patch entry');
  if (!handoff) {
    if (lines.some(overlayReferencesHandoffPatch))
      throw new Error('unhandled cooperative handoff patch reference in Issue environment overlay');
    return { changed: false, text: source };
  }
  const remaining = lines.slice(start + 1, end).filter(line => !overlayPatchEntryName(line));
  if (runtimeEntries === 0) {
    let insertAt = remaining.length;
    while (insertAt > 0 && remaining[insertAt - 1].trim() === '') insertAt -= 1;
    const indent = remaining
      .map(line => /^(\s*)-\s/.exec(line)?.[1])
      .find(value => value !== undefined) ?? '';
    remaining.splice(insertAt, 0, `${indent}- path: ${ISSUE_ENVIRONMENT_RUNTIME_PATCH}`);
  }
  const result = [...lines.slice(0, start + 1), ...remaining, ...lines.slice(end)].join('\n');
  if (result.split('\n').some(overlayReferencesHandoffPatch))
    throw new Error('cooperative handoff patch reference remains after overlay normalization');
  return { changed: true, text: result };
}

export function normalizeIssueEnvironmentRuntimeOverlay(checkout, environmentId) {
  const topology = requireIssueEnvironmentTopology(environmentId);
  const overlay = join(checkout, topology.overlay_path);
  if (!lstatSync(overlay).isFile()) throw new Error('Issue environment overlay must be a regular GitOps file');
  const normalized = normalizeIssueEnvironmentRuntimeKustomization(readFileSync(overlay, 'utf8'));
  if (!normalized.changed)
    return { changed: false, overlay_path: topology.overlay_path, runtime_patch_path: null };
  const patchPath = join(dirname(overlay), ISSUE_ENVIRONMENT_RUNTIME_PATCH);
  const existing = lstatSync(patchPath, { throwIfNoEntry: false });
  if (existing && !existing.isFile()) throw new Error('Issue environment runtime patch must be a regular GitOps file');
  const flags = constants.O_WRONLY | constants.O_TRUNC | constants.O_CREAT | constants.O_NOFOLLOW;
  writeFileSync(patchPath, ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT, { flag: flags });
  writeFileSync(overlay, normalized.text, { flag: flags });
  return {
    changed: true, overlay_path: topology.overlay_path,
    runtime_patch_path: dirname(topology.overlay_path) + '/' + ISSUE_ENVIRONMENT_RUNTIME_PATCH,
  };
}

export function assertIssueEnvironmentPool(value) {
  if (value?.schema_version !== 1 || !Array.isArray(value.slots) || !value.slots.length)
    throw new Error('explicit enabled GitOps slot inventory required');
  for (const slot of value.slots) {
    requireIssueEnvironmentTopology(slot?.environment_id);
    requiredRolesForEnvironment(slot.environment_id);
    if (slot.state !== 'free' && !/^sha256:[a-f0-9]{64}$/.test(slot.credential_digest ?? ''))
      throw new Error('owned Issue slot requires its allocation-specific credential');
  }
  validatePool(value.slots);
  if (value.last_requests !== undefined) {
    if (!value.last_requests || typeof value.last_requests !== 'object' || Array.isArray(value.last_requests))
      throw new Error('invalid Issue request watermarks');
    for (const [number, request] of Object.entries(value.last_requests)) {
      if (!/^[1-9][0-9]{0,15}$/.test(number) || !validRequest(request) ||
          !ISSUE_ALLOCATION_ID.test(request.allocation_id ?? '')) throw new Error('invalid Issue request watermark');
    }
  }
}

export function planCommentTransaction(slots, { plan, issue, issue_epoch }, execution = {}) {
  const status = () => transitionPool(slots, { action: 'status', issue });
  const acquire = () => transitionPool(slots, { action: 'acquire', issue, issue_epoch });
  const owned = slots.find(slot => slot.owner_issue === issue.number);
  if (owned?.state === 'allocated' && (owned.issue_epoch ?? null) !== (issue_epoch ?? null) &&
      plan.action !== 'status') {
    if (execution.snapshot) throw new Error('deployment belongs to a previous Issue lifecycle');
    if (plan.action === 'release' && plan.allocation_id !== owned.allocation_id) {
      throw new Error('stale allocation or wrong Issue');
    }
    return transitionPool(slots, { action: 'begin-release', issue, allocation_id: owned.allocation_id });
  }
  if (execution.snapshot) {
    if (plan.action !== 'deploy') throw new Error('snapshot only allowed for an exact deploy command');
    return transitionPool(slots, {
      action: 'apply-deploy', issue, allocation_id: execution.allocation_id, source_sha: plan.target_sha,
      request: { id: plan.request_id, created_at: plan.created_at }, snapshot: execution.snapshot,
      roles: plan.roles,
    });
  }
  switch (plan.action) {
    case 'status':
      return status();
    case 'release':
      return transitionPool(slots, { action: 'begin-release', issue, allocation_id: plan.allocation_id });
    case 'acquire':
      return acquire();
    case 'deploy': {
      const allocation = acquire();
      if (!allocation.slot || allocation.slot.state !== 'allocated') return allocation;
      return transitionPool(allocation.slots, {
        action: 'request-deploy', issue, allocation_id: allocation.slot.allocation_id, source_sha: plan.target_sha,
        request: { id: plan.request_id, created_at: plan.created_at }, roles: plan.roles,
      });
    }
    default:
      throw new Error('invalid Issue environment command');
  }
}

// A watermark survives freeing a slot so an authentic old comment cannot
// allocate again. Active replays still have to match their original fence.
export function planBoundCommentTransaction(pool, input, execution = {}) {
  const { plan, issue } = input;
  if (execution.snapshot || plan.action === 'status') {
    return { ...planCommentTransaction(pool.slots, input, execution), last_requests: pool.last_requests };
  }
  const request = { id: plan.request_id, created_at: plan.created_at };
  if (!validRequest(request)) throw new Error('authenticated Issue comment identity required');
  const previous = pool.last_requests?.[issue.number];
  if (previous) {
    const order = compareRequests(request, previous);
    if (order < 0 || (order === 0 && !pool.slots.some(slot =>
      slot.owner_issue === issue.number && slot.allocation_id === previous.allocation_id))) {
      throw new Error('stale Issue environment command');
    }
  }
  const result = planCommentTransaction(pool.slots, input);
  if (!result.slot || (previous && compareRequests(request, previous) === 0))
    return { ...result, last_requests: pool.last_requests };
  return {
    ...result, last_requests: { ...pool.last_requests, [issue.number]: {
      ...request, allocation_id: result.slot.allocation_id,
    } },
  };
}

export async function planReconcileTransaction(slots, readIssue = readNativeIssue, readEpoch = async () => null) {
  const candidates = await planClosedIssueReleases(slots, readIssue, readEpoch);
  let next = slots;
  for (const candidate of candidates) {
    const issue = await readIssue(candidate.owner_issue);
    if (issue?.number !== candidate.owner_issue) throw new Error('Issue changed during release verification');
    const current = next.find(slot => slot.allocation_id === candidate.allocation_id);
    const epochChanged = (await readEpoch(issue.number) ?? null) !== (current?.issue_epoch ?? null);
    if (issue.state === 'open' && current?.state !== 'releasing' && !epochChanged) continue;
    next = transitionPool(next, {
      action: 'begin-release', issue, allocation_id: candidate.allocation_id, closed_issue_only: !epochChanged,
    }).slots;
  }
  return { slots: next, result: candidates.length ? 'RELEASE_RECONCILED' : 'NO_RELEASES', slot: null };
}

export async function planQuiescence(slots, readDeployments) {
  const targets = [];
  for (const slot of slots) {
    if (slot.state !== 'releasing') continue;
    // Authenticate retained proof before cleanup. A failed or interrupted
    // deployment can have no successful receipt and still needs teardown.
    if (slot.desired) await readDeployments(slot);
    targets.push(slot.environment_id);
  }
  return targets;
}

// Stage fresh placeholders in the same transaction as desired quiescence.
// The observer must still prove revocation on the deployed Secret.
export function stageReleaseCredentialRevocations(slots, environments, stage) {
  const revocations = [];
  let next = slots;
  for (const environment_id of environments) {
    const slot = next.find(candidate => candidate.environment_id === environment_id);
    if (slot?.state !== 'releasing' || !/^sha256:[a-f0-9]{64}$/.test(slot.credential_digest ?? ''))
      throw new Error('credential revocation requires the exact releasing allocation');
    if (slot.revocation_digest) continue;
    const { allocation_id, credential_digest } = slot;
    const replacement = stage({ environmentId: environment_id, allocationId: allocation_id, revokeDigest: credential_digest });
    if (!/^sha256:[a-f0-9]{64}$/.test(replacement.digest ?? '') || replacement.digest === credential_digest)
      throw new Error('credential revocation requires a fresh placeholder');
    next = next.map(candidate => candidate === slot ? { ...slot, revocation_digest: replacement.digest } : candidate);
    revocations.push({ ...replacement, environment_id, allocation_id });
  }
  return { slots: next, revocations };
}

function readSnapshot(directory) {
  const source = JSON.parse(readFileSync(join(directory, 'build-source.json'), 'utf8'));
  return {
    artifact_id: source.artifact_id, artifact_digest: source.artifact_digest,
    manifest: JSON.parse(readFileSync(join(directory, 'nession-build-provenance.json'), 'utf8')),
  };
}

async function readRetainedIssueDeployments(slot, get) {
  if (!slot.desired) return [];
  const retained = [];
  for (const source of slot.applied_sources ?? [slot.desired.source_sha]) {
    const matches = await readTrustedIssueDeployments({
      repository: ISSUE_ENVIRONMENT_REPO, headSha: source, issueNumber: slot.owner_issue, get,
    });
    for (const { ownership, observation } of matches) {
      if (ownership.allocation_id === slot.allocation_id) retained.push({
        execution_id: observation.execution_id, source_sha: observation.source_sha, gitops_revision: observation.gitops_revision,
      });
    }
  }
  return retained;
}

function releaseJobPath(resource, environmentId) {
  const topology = requireIssueEnvironmentTopology(environmentId);
  if (!['cleanup', 'credential'].includes(resource)) throw new Error('invalid Issue release resource');
  return dirname(topology.overlay_path) + '/issue-environment-' + resource + '.json';
}

function verifyStagedReleaseJob(file, slot) {
  if (!lstatSync(file).isFile()) throw new Error('expected a regular Issue release manifest');
  const job = JSON.parse(readFileSync(file, 'utf8'));
  if (job.kind !== 'Job' || job.metadata?.annotations?.['nession.dev/allocation-id'] !== slot.allocation_id ||
      job.metadata.annotations['nession.dev/release-revision'] !== slot.release.revision ||
      job.metadata.annotations['argocd.argoproj.io/sync-options'] !== 'Prune=false' ||
      job.metadata.annotations['argocd.argoproj.io/compare-options'] !== 'IgnoreExtraneous') {
    throw new Error('cannot replace or archive an unrelated or prunable Issue release Job');
  }
}

function archiveReleaseJob(checkout, resource, slot) {
  const path = releaseJobPath(resource, slot.environment_id);
  const file = join(checkout, path);
  verifyStagedReleaseJob(file, slot);
  unlinkSync(file);
  return path;
}

// The release readback makes a long native Kubernetes scan between GitHub
// reads; a keep-alive socket the peer closed mid-response then fails the next
// GET as an undici transport error. Re-issue only fetch-level transport
// failures on a fresh connection, bounded, and never retry an HTTP result.
export function retryingGithubReader(read, { attempts = 3 } = {}) {
  if (typeof read !== 'function' || !Number.isSafeInteger(attempts) || attempts < 1)
    throw new Error('invalid GitHub read retry policy');
  const transient = error => error instanceof TypeError && error.message === 'fetch failed';
  return async endpoint => {
    for (let attempt = 1; ; attempt += 1) {
      try {
        return await read(endpoint);
      } catch (error) {
        if (attempt >= attempts || !transient(error)) throw error;
      }
    }
  };
}

async function advanceNativeRelease(checkout, pool, operatorProof) {
  const { planIssueEnvironmentReleaseStep } = await import('./issue-environment-release.mjs');
  const { readIssueEnvironmentReleaseObservations } = await import('./issue-environment-release-observe.mjs');
  const credentials = await import('./issue-environment-credential-proof.mjs');
  const get = retryingGithubReader(githubFetcher(process.env.GH_TOKEN || process.env.GITHUB_TOKEN));
  const gitopsRevision = execFileSync('git', ['rev-parse', 'HEAD'], { cwd: checkout, encoding: 'utf8' }).trim();
  let environmentId;
  let readPlatformScope;
  let platformProof;
  if (operatorProof) {
    const platform = await import('./issue-environment-platform-receipt.mjs');
    const event = JSON.parse(readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'));
    environmentId = platform.selectIssueEnvironmentPlatformReceiptEnvironment(event);
    readPlatformScope = async expected => {
      platformProof ??= await platform.authenticateIssueEnvironmentPlatformReceipt({ event, expected, get });
      return platformProof;
    };
  }
  const result = await planIssueEnvironmentReleaseStep({ pool, gitopsRevision, environmentId,
    attemptId: Number(process.env.GITHUB_RUN_ID) }, {
    observe: expected => readIssueEnvironmentReleaseObservations(expected, { readPlatformScope }),
    readIssue: readNativeIssue,
    readRetention: slot => readRetainedIssueDeployments(slot, get),
    credentialProof: {
      jobName: credentials.issueEnvironmentCredentialProofJobName,
      renderJob: credentials.renderIssueEnvironmentCredentialProofJob,
      verify: credentials.verifyIssueEnvironmentCredentialProof,
      transitionId: credentials.issueEnvironmentCredentialTransitionId,
    },
  });
  if ((result.job || result.receipt) && !platformProof) {
    throw new Error('Issue release mutation requires the authenticated operator receipt');
  }
  if (result.job || result.receipt) {
    result.platformProof = { observed_at: platformProof.scope.observed_at, dispatched_at: platformProof.source.dispatched_at };
  }
  if (result.job) {
    const path = releaseJobPath(result.resource, result.slot.environment_id);
    const file = join(checkout, path);
    const job = result.job;
    if (lstatSync(file, { throwIfNoEntry: false })) verifyStagedReleaseJob(file, result.slot);
    job.metadata.annotations['argocd.argoproj.io/sync-options'] = 'Prune=false';
    job.metadata.annotations['argocd.argoproj.io/compare-options'] = 'IgnoreExtraneous';
    const flags = constants.O_WRONLY | constants.O_TRUNC | constants.O_CREAT | constants.O_NOFOLLOW;
    writeFileSync(file, JSON.stringify(job, null, 2) + '\n', { flag: flags });
    result.addedReleaseResource = path;
  }
  if (result.receipt) {
    const current = pool.slots.find(slot => slot.allocation_id === result.receipt.allocation_id);
    const path = 'environments/issue-environment-releases/' + current.allocation_id + '.json';
    const directory = join(checkout, dirname(path));
    mkdirSync(directory, { recursive: true });
    if (!lstatSync(directory).isDirectory()) throw new Error('expected a regular Issue release archive directory');
    writeFileSync(join(checkout, path), JSON.stringify(result.receipt, null, 2) + '\n', { flag: 'wx' });
    result.retainedReleaseReceipt = path;
    result.removedReleaseResources = ['cleanup', 'credential'].map(resource => archiveReleaseJob(checkout, resource, current));
  }
  return result;
}

async function verifyRenderedRelease(checkout, pool, transaction) {
  const { slot, added_release_resource: path } = transaction;
  const topology = requireIssueEnvironmentTopology(slot.environment_id);
  const cleanupPath = releaseJobPath('cleanup', slot.environment_id);
  const credentialPath = releaseJobPath('credential', slot.environment_id);
  if (![cleanupPath, credentialPath].includes(path) || slot.state !== 'releasing') {
    throw new Error('render requires an exact staged Issue release Job');
  }
  const staged = JSON.parse(readFileSync(join(checkout, path), 'utf8'));
  const documents = JSON.parse(readFileSync(0, 'utf8'));
  const namespace = topology.namespace;
  const name = staged.metadata.name + topology.name_suffix;
  const matches = documents.filter(item => item?.kind === 'Job' && item.metadata?.name === name && item.metadata.namespace === namespace);
  assert.equal(matches.length, 1, 'require exactly one isolated release Job in the Kustomize overlay');
  const [job] = matches;
  const expectedSpec = structuredClone(staged.spec);
  expectedSpec.template.spec.serviceAccountName += topology.name_suffix;
  assert.deepEqual(job.spec.template.spec, expectedSpec.template.spec, 'Kustomize altered the isolated release Job Pod spec');
  for (const key of Object.values(CLEANUP_FENCE)) {
    assert.equal(job.metadata.annotations?.[key], staged.metadata.annotations[key]);
    assert.equal(job.spec.template.metadata.annotations?.[key], staged.spec.template.metadata.annotations[key]);
  }
  for (const field of ['activeDeadlineSeconds', 'backoffLimit', 'completions', 'parallelism']) {
    assert.equal(job.spec[field], expectedSpec[field], 'Kustomize altered the release Job execution limit');
  }
  assert.equal(job.spec.ttlSecondsAfterFinished, undefined, 'retain release Jobs until receipt and desired-state readback');
  for (const key of ['argocd.argoproj.io/sync-options', 'argocd.argoproj.io/compare-options']) {
    assert.equal(job.metadata.annotations[key], staged.metadata.annotations[key], 'require retained release execution');
  }
  const networkPolicies = documents.filter(item => item?.kind === 'NetworkPolicy');
  verifyIssueCleanupEgress(networkPolicies, { metadata: { namespace, labels: job.spec.template.metadata.labels } });
  if (path === credentialPath) {
    const { verifyIssueEnvironmentCredentialProofManifest } = await import('./issue-environment-credential-proof.mjs');
    const { issueEnvironmentReleaseFence, releaseIdentity } = await import('./issue-environment-release.mjs');
    const fence = issueEnvironmentReleaseFence(slot, slot.release.revision);
    const expected = releaseIdentity(fence);
    verifyIssueEnvironmentCredentialProofManifest({
      pool, gitops_revision: fence.release_revision, expected, job, networkPolicies,
      cleanup: { ...expected, ...slot.release.cleanup, workloads_removed: true, data_reset: true },
      credential_attempt_id: slot.release.credential_attempt,
    });
  }
}

// Kustomize `commonAnnotations` are applied to every rendered resource,
// including each workload's PodTemplate. On a role-selective apply the
// writer changes the snapshot identity annotations, so a propagating
// annotation would change every retained PodTemplate hash and restart the
// very pods the update must preserve. The overlay scopes them with a
// transformer; this check fails closed if any rendered PodTemplate still
// carries one.
const IDENTITY_ANNOTATION = /^nession\.dev\/(?:snapshot-artifact-id(?:-[a-z]+)?|updated-roles)$/;

function assertScopedIdentityAnnotations(documents, label) {
  if (!Array.isArray(documents)) throw new Error(label + ' render must be a list of Kubernetes documents');
  for (const document of documents) {
    const annotations = document?.spec?.template?.metadata?.annotations;
    if (!annotations) continue;
    for (const key of Object.keys(annotations)) {
      assert.equal(IDENTITY_ANNOTATION.test(key), false,
        label + ' ' + String(document.kind ?? 'resource') + ' PodTemplate carries the deployment '
        + 'identity annotation ' + key);
    }
  }
}

function renderedDeployments(documents, label) {
  if (!Array.isArray(documents)) throw new Error(label + ' render must be a list of Kubernetes documents');
  const deployments = new Map();
  for (const document of documents) {
    if (document?.kind !== 'Deployment') continue;
    const name = String(document.metadata?.name ?? '');
    if (!name) throw new Error(label + ' render has an unnamed Deployment');
    if (deployments.has(name)) throw new Error(label + ' render contains a duplicate Deployment ' + name);
    deployments.set(name, document);
  }
  return deployments;
}

function templateWithoutImages(template) {
  const copy = structuredClone(template);
  for (const container of copy?.spec?.containers ?? []) container.image = '<image>';
  return copy;
}

// Prove a role-selective apply moves only the selected roles' images. Every
// retained role's rendered PodTemplate must be byte-identical, and every
// updated role's template may differ only in the container image(s) the
// writer actually changed. Both renders are Kustomize output for the same
// overlay before and after the writer's edits.
export function verifyRenderInvariance(transaction, beforeDocuments, afterDocuments) {
  const slot = transaction?.slot;
  const updatedRoles = slot?.desired?.updated_roles;
  if (!Array.isArray(updatedRoles) || updatedRoles.length === 0) {
    throw new Error('render invariance requires a role-selective deploy');
  }
  const environmentId = String(slot.environment_id ?? '');
  const topology = requireIssueEnvironmentTopology(environmentId);
  const roles = requiredRolesForEnvironment(environmentId);
  if (!updatedRoles.every((roleName) => roles.includes(roleName))) {
    throw new Error('render invariance updated roles are not registered');
  }
  assertScopedIdentityAnnotations(beforeDocuments, 'before');
  assertScopedIdentityAnnotations(afterDocuments, 'after');
  const before = renderedDeployments(beforeDocuments, 'before');
  const after = renderedDeployments(afterDocuments, 'after');
  assert.deepEqual([...after.keys()].sort(), [...before.keys()].sort(),
    'selective apply changed the rendered Deployment inventory');
  for (const roleName of roles) {
    const name = 'nession-' + roleName + topology.name_suffix;
    assert.ok(before.has(name) && after.has(name), 'render is missing the ' + roleName + ' Deployment');
    const previous = before.get(name).spec?.template;
    const current = after.get(name).spec?.template;
    assert.ok(previous && current, roleName + ' Deployment has no PodTemplate');
    if (updatedRoles.includes(roleName)) {
      const component = slot.desired.components?.[roleName];
      assert.ok(component, 'transaction is missing the ' + roleName + ' desired component identity');
      const previousImages = (previous.spec?.containers ?? []).map((container) => container.image);
      const currentImages = (current.spec?.containers ?? []).map((container) => container.image);
      assert.equal(currentImages.length, previousImages.length,
        'updated ' + roleName + ' PodTemplate changed its container inventory');
      const changed = currentImages.filter((image, index) => image !== previousImages[index]);
      assert.equal(changed.length, 1,
        'updated ' + roleName + ' PodTemplate must change exactly one container image');
      assert.equal(changed[0], GHCR + ':' + component.image_tag + '@' + component.image_digest,
        'updated ' + roleName + ' PodTemplate image does not match the desired component');
      assert.deepEqual(templateWithoutImages(current), templateWithoutImages(previous),
        'updated ' + roleName + ' PodTemplate changed beyond its image');
    } else {
      assert.deepEqual(current, previous,
        'retained ' + roleName + ' PodTemplate changed during a selective apply');
    }
  }
}

async function run() {
  const [, , checkout, operation, output, directory] = process.argv;
  const poolFile = join(checkout, ISSUE_POOL_PATH);
  if (!lstatSync(poolFile).isFile()) throw new Error('slot inventory must be a regular GitOps file');
  const pool = JSON.parse(readFileSync(poolFile, 'utf8'));
  assertIssueEnvironmentPool(pool);
  if (operation === 'normalize-runtime') {
    writeFileSync(output, JSON.stringify(normalizeIssueEnvironmentRuntimeOverlay(checkout, directory)));
    return;
  }
  if (operation === 'verify-release-freshness') {
    const { assertIssueEnvironmentPlatformReceiptFresh } = await import('./issue-environment-platform-receipt.mjs');
    const proof = JSON.parse(readFileSync(output, 'utf8')).platform_proof;
    assertIssueEnvironmentPlatformReceiptFresh({ scope: proof, source: proof });
    return;
  }
  if (operation === 'verify-release-render') {
    await verifyRenderedRelease(checkout, pool, JSON.parse(readFileSync(output, 'utf8')));
    return;
  }
  if (operation === 'verify-render-invariance') {
    const render = JSON.parse(readFileSync(0, 'utf8'));
    verifyRenderInvariance(JSON.parse(readFileSync(output, 'utf8')), render.before, render.after);
    return;
  }

  let result;
  let epoch = null;
  let considerQuiescence = operation === 'reconcile';
  if (operation === 'reconcile') {
    result = await planReconcileTransaction(pool.slots, readNativeIssue, readIssueLifecycleEpoch);
  } else if (['release-step', 'release-proof'].includes(operation)) {
    result = await advanceNativeRelease(checkout, pool, operation === 'release-proof');
  } else if (['request', 'apply', 'verify'].includes(operation)) {
    const request = await verifyIssueEnvironmentSource();
    if (request.plan.action !== 'status') {
      epoch = await readIssueLifecycleEpoch(request.issue.number) ?? null;
      if (epoch && epoch >= request.plan.created_at) throw new Error('command predates the current Issue lifecycle');
    }
    if (operation === 'verify') {
      if (JSON.parse(readFileSync(output, 'utf8')).issue_epoch !== epoch)
        throw new Error('Issue lifecycle changed before GitOps write');
      return;
    }
    result = planBoundCommentTransaction(pool, { ...request, issue_epoch: epoch }, operation === 'apply' ? {
      snapshot: readSnapshot(directory), allocation_id: process.env.ISSUE_ENV_EXPECTED_ALLOCATION,
    } : {});
    considerQuiescence = request.plan.action !== 'status' && result.slot?.state === 'releasing';
  } else {
    throw new Error('unsupported Issue environment write operation');
  }

  const requests = result.last_requests ?? pool.last_requests;
  let credential = null;
  if (operation === 'request' && result.slot?.state === 'allocated' &&
      !pool.slots.some(slot => slot.allocation_id === result.slot.allocation_id)) {
    credential = stageIssueSlotCredential({
      gitopsRoot: checkout, environmentId: result.slot.environment_id, allocationId: result.slot.allocation_id,
      certificate: process.env.ISSUE_ENV_SEAL_CERT_PEM,
    });
    const previous = result.slot;
    result.slot = { ...previous, credential_digest: credential.digest };
    result.slots = result.slots.map(slot => slot === previous ? result.slot : slot);
  }
  let quiesce = [];
  let revocations = [];
  if (considerQuiescence) {
    const get = githubFetcher(process.env.GH_TOKEN || process.env.GITHUB_TOKEN);
    const releaseCandidates = operation === 'reconcile' ? result.slots : [result.slot];
    quiesce = await planQuiescence(releaseCandidates, slot => readTrustedIssueDeployments({
      repository: ISSUE_ENVIRONMENT_REPO, headSha: slot.desired.source_sha, issueNumber: slot.owner_issue, get,
    }));
    const prepared = stageReleaseCredentialRevocations(result.slots, quiesce, options => stageIssueSlotCredential({
      ...options, gitopsRoot: checkout, certificate: process.env.ISSUE_ENV_SEAL_CERT_PEM,
    }));
    result.slots = prepared.slots;
    revocations = prepared.revocations;
    if (result.slot) {
      const environment = result.slot.environment_id;
      result.slot = result.slots.find(slot => slot.environment_id === environment);
    }
  }
  if (result.slots !== pool.slots || requests !== pool.last_requests)
    writeFileSync(poolFile, JSON.stringify({ schema_version: 1, slots: result.slots,
      ...(requests ? { last_requests: requests } : {}),
    }, null, 2) + '\n');
  writeFileSync(output, JSON.stringify({
    result: result.result, slot: result.slot, issue_epoch: epoch, quiesce, credential, revocations,
    pending_release: result.slots.some(slot => slot.state === 'releasing'),
    added_release_resource: result.addedReleaseResource, removed_release_resources: result.removedReleaseResources,
    retained_release_receipt: result.retainedReleaseReceipt, platform_proof: result.platformProof,
  }));
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)
  await run();
