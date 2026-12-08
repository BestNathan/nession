// The GitOps writer supplies current slot records and authenticated facts.
// Re-evaluate at its pinned revision immediately before any desired-state write.
import { randomUUID } from 'node:crypto';
import { GHCR, SHA, validateManifest } from './ci/snapshot-provenance.mjs';
import { requiredRolesForEnvironment } from './deployment-identity-policy.mjs';

import { ISSUE_ENVIRONMENT_ID, ISSUE_ALLOCATION_ID } from './issue-environment-contract.mjs';

export { ISSUE_ENVIRONMENT_ID, ISSUE_ALLOCATION_ID };
const DIGEST = /^sha256:[a-f0-9]{64}$/;
const REQUEST = /^github:(comment|run):([1-9][0-9]{0,15})$/;
const TIME = /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/;
const CLEANUP = ['workloads_removed', 'data_reset', 'access_revoked', 'evidence_retained'];

const positiveId = value => Number.isSafeInteger(value) && value > 0;

function check(condition, message) {
  if (!condition) throw new Error(message);
}

function inputTimestamp(input) {
  const timestamp = Date.parse(input);
  return Number.isFinite(timestamp) ? new Date(timestamp).toISOString().replace('.000Z', 'Z') : null;
}

export function validRequest(request) {
  return REQUEST.test(request?.id ?? '') && TIME.test(request?.created_at ?? '') &&
    inputTimestamp(request.created_at) === request.created_at;
}

export function validatePool(slots) {
  check(Array.isArray(slots) && slots.length <= 10, 'invalid slot inventory');
  const environments = new Set();
  const owners = new Set();
  const allocations = new Set();
  for (const slot of slots) {
    check(ISSUE_ENVIRONMENT_ID.test(slot?.environment_id ?? '') && !environments.has(slot.environment_id),
      'invalid or duplicate environment in slot inventory');
    environments.add(slot.environment_id);
    if (slot.state === 'free') {
      check(Object.keys(slot).length === 2, 'free slot inventory contains ownership or desired state');
      continue;
    }
    check(['allocated', 'releasing'].includes(slot.state) && positiveId(slot.owner_issue) &&
      ISSUE_ALLOCATION_ID.test(slot.allocation_id ?? '') && !owners.has(slot.owner_issue) &&
      !allocations.has(slot.allocation_id), 'invalid or duplicate ownership in slot inventory');
    owners.add(slot.owner_issue);
    allocations.add(slot.allocation_id);
    if (slot.issue_epoch != null) {
      check(TIME.test(slot.issue_epoch) && inputTimestamp(slot.issue_epoch) === slot.issue_epoch,
        'invalid Issue lifecycle epoch in slot inventory');
    }
    if (slot.credential_digest != null) {
      check(DIGEST.test(slot.credential_digest), 'invalid Issue allocation credential digest');
    }
    if (slot.revocation_digest != null) {
      check(slot.state === 'releasing' && DIGEST.test(slot.credential_digest ?? '') &&
        DIGEST.test(slot.revocation_digest) && slot.revocation_digest !== slot.credential_digest,
      'invalid Issue allocation revocation fence');
    }
    if (slot.release !== undefined) {
      check(slot.state === 'releasing' && DIGEST.test(slot.revocation_digest ?? ''),
        'release checkpoints require a releasing allocation with a staged revocation');
    }
    if (slot.intent != null) {
      check(validRequest(slot.intent.request) && SHA.test(slot.intent.source_sha ?? ''),
        'invalid deployment intent in slot inventory');
    }
    if (slot.applied_sources !== undefined) {
      const sources = slot.applied_sources;
      check(Array.isArray(sources) && sources.every(source => typeof source === 'string' && SHA.test(source)) &&
        new Set(sources).size === sources.length && sources.includes(slot.desired?.source_sha),
      'invalid applied source history in slot inventory');
    }
  }
}

export function compareRequests(first, second) {
  if (first.created_at !== second.created_at) {
    return first.created_at < second.created_at ? -1 : 1;
  }
  const [, firstType, firstId] = REQUEST.exec(first.id);
  const [, secondType, secondId] = REQUEST.exec(second.id);
  if (firstType !== secondType) return firstType < secondType ? -1 : 1;
  if (firstId === secondId) return 0;
  return BigInt(firstId) > BigInt(secondId) ? 1 : -1;
}

function exactIntent(slot, sourceSha, request) {
  return slot.intent?.source_sha === sourceSha &&
    slot.intent?.request.id === request.id && slot.intent?.request.created_at === request.created_at;
}

function snapshotIdentity(slot, sourceSha, snapshot) {
  // This shape is supplied by the protected Snapshot manifest reader after
  // artifact, producer, publication and registry re-authentication.
  check(positiveId(snapshot?.artifact_id) && DIGEST.test(snapshot?.artifact_digest ?? ''),
    'authenticated snapshot artifact is required');
  const manifest = validateManifest(snapshot.manifest);
  check(manifest.source_sha === sourceSha, 'authenticated snapshot source does not match deploy intent');
  const roles = requiredRolesForEnvironment(slot.environment_id);
  return {
    source_sha: sourceSha,
    manifest_artifact_id: snapshot.artifact_id,
    manifest_artifact_digest: snapshot.artifact_digest,
    build_config_digest: manifest.build_config_digest,
    image_digests: Object.fromEntries(roles.map(role => [role, manifest.images[role].digests[GHCR]])),
  };
}

// The scheduled/manual lane only plans candidates. The writer re-reads the
// Issue and checks the captured allocation before transitioning or retrying.
export async function planClosedIssueReleases(slots, readIssue, readEpoch = async () => null) {
  validatePool(slots);
  const releases = [];
  for (const { owner_issue, allocation_id, environment_id, state, issue_epoch } of slots) {
    if (state === 'free') continue;
    const issue = await readIssue(owner_issue);
    check(issue?.number === owner_issue && ['open', 'closed'].includes(issue.state),
      'verified Issue is required for reconciliation');
    const epochChanged = (await readEpoch(owner_issue) ?? null) !== (issue_epoch ?? null);
    if (issue.state === 'closed' || state === 'releasing' || epochChanged) {
      releases.push({ owner_issue, allocation_id, environment_id });
    }
  }
  return releases;
}

export function transitionPool(slots, command) {
  validatePool(slots);
  const { action, issue, allocation_id: allocationId } = command;
  check(positiveId(issue?.number) && ['open', 'closed'].includes(issue.state), 'verified Issue is required');
  const owned = slots.find(slot => slot.owner_issue === issue.number);
  const replace = (previous, slot, result) => ({
    slots: slots.map(entry => entry === previous ? slot : entry), slot, result,
  });
  const unchanged = (slot, result) => ({ slots, slot, result });

  if (action === 'status') return unchanged(owned ?? null, owned?.state ?? 'UNALLOCATED');
  if (action === 'acquire') {
    check(issue.state === 'open', 'allocation requires an open Issue');
    if (owned) return unchanged(owned, owned.state === 'allocated' ? 'EXISTING' : 'RELEASING');
    const available = slots.filter(slot => slot.state === 'free')
      .sort((a, b) => a.environment_id.localeCompare(b.environment_id))[0];
    if (!available) return unchanged(null, 'POOL_FULL');
    // Generate the fence here so a delayed request cannot nominate an old ID.
    const newAllocationId = randomUUID();
    check(!slots.some(slot => slot.allocation_id === newAllocationId), 'allocation identity collision');
    return replace(available, {
      environment_id: available.environment_id,
      state: 'allocated',
      owner_issue: issue.number,
      allocation_id: newAllocationId,
      issue_epoch: command.issue_epoch ?? null,
    }, 'ALLOCATED');
  }

  check(owned && ISSUE_ALLOCATION_ID.test(allocationId ?? '') && owned.allocation_id === allocationId,
    'stale allocation or wrong Issue');
  switch (action) {
    case 'request-deploy':
    case 'apply-deploy': {
      check(issue.state === 'open', 'deployment requires an open Issue');
      check(owned.state === 'allocated', 'deployment requires an allocated slot');
      const { source_sha: sourceSha, request } = command;
      check(SHA.test(sourceSha ?? '') && validRequest(request), 'exact source and authenticated request are required');
      const current = exactIntent(owned, sourceSha, request);
      if (action === 'apply-deploy') {
        check(current, 'stale deployment intent');
        const desired = snapshotIdentity(owned, sourceSha, command.snapshot);
        if (owned.desired_request_id === request.id) {
          check(owned.desired?.manifest_artifact_digest === desired.manifest_artifact_digest &&
            owned.desired?.manifest_artifact_id === desired.manifest_artifact_id,
          'deploy intent already applied a different snapshot');
          return unchanged(owned, 'ALREADY_APPLIED');
        }
        const previousSources = owned.applied_sources ?? (owned.desired ? [owned.desired.source_sha] : []);
        const applied_sources = [...new Set([...previousSources, sourceSha])];
        return replace(owned, { ...owned, desired, desired_request_id: request.id, applied_sources }, 'APPLY');
      }

      if (owned.intent?.request.id === request.id) {
        check(current, 'deployment request identity was reused with different inputs');
        return unchanged(owned, 'EXISTING_INTENT');
      }
      check(!owned.intent || compareRequests(request, owned.intent.request) > 0, 'stale deployment intent');
      return replace(owned, { ...owned, intent: { source_sha: sourceSha, request } }, 'REQUESTED');
    }

    case 'begin-release':
      // A retry keeps the existing fenced release after a reopen. Only
      // starting a release from a close event requires a still-closed Issue.
      if (owned.state === 'releasing') return unchanged(owned, 'RELEASING');
      check(!command.closed_issue_only || issue.state === 'closed', 'release event requires a closed Issue');
      return replace(owned, { ...owned, state: 'releasing' }, 'RELEASING');

    case 'complete-release': {
      const proof = command.cleanup;
      check(owned.state === 'releasing' && proof?.environment_id === owned.environment_id &&
        proof.allocation_id === allocationId && proof.owner_issue === issue.number &&
        CLEANUP.every(fact => proof[fact] === true), 'verified cleanup for this allocation is required');
      const slot = { environment_id: owned.environment_id, state: 'free' };
      return replace(owned, slot, 'RELEASED');
    }

    default:
      throw new Error('unrecognized allocation action');
  }
}
