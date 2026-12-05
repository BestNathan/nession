import type { DirectoryErrorKind } from '@/generated/protocol/core/server-agent-directory-list/v1';
import type { ProjectLocationDraft } from '@/product/project/types';

/**
 * One row's latest directory verification.
 *
 * Verification is transient: it gates the current form submission and is never
 * persisted with the Project or attached to a Session. `agent_id`/`path` are
 * the exact pair the answer belongs to; a reply for another pair is stale.
 */
export interface LocationVerification {
  status: 'idle' | 'checking' | 'verified' | 'invalid' | 'unverified';
  kind: DirectoryErrorKind | null;
  /** Raw Agent/transport detail; the UI adds its own product wording. */
  detail: string;
  agent_id: string;
  path: string;
}

/** Kinds that prove a newly edited path cannot be used and must be corrected. */
export function isBlockingLocationKind(kind: DirectoryErrorKind | null): boolean {
  return (
    kind === 'not_found' ||
    kind === 'not_a_directory' ||
    kind === 'permission_denied' ||
    kind === 'invalid_request'
  );
}

/** Kinds that permit an explicit unverified declaration. */
export function isUnverifiedLocationKind(kind: DirectoryErrorKind | null): boolean {
  return (
    kind === 'offline' ||
    kind === 'unsupported' ||
    kind === 'timeout' ||
    kind === 'failed'
  );
}

export function idleLocationVerification(
  location: ProjectLocationDraft,
): LocationVerification {
  return {
    status: 'idle',
    kind: null,
    detail: '',
    agent_id: location.agent_id.trim(),
    path: location.path.trim(),
  };
}

const EXISTING_DECLARATION_MESSAGE =
  'Unchanged existing declaration. It can still be saved or removed.';

/**
 * The initial state of a row loaded from a Project.
 *
 * Existing declarations are not re-blocked merely because nobody has checked
 * them yet; the requirement is a declaration, not a reachability claim.
 */
export function unchangedLocationVerification(
  location: ProjectLocationDraft,
): LocationVerification {
  return {
    status: 'unverified',
    kind: null,
    detail: EXISTING_DECLARATION_MESSAGE,
    agent_id: location.agent_id.trim(),
    path: location.path.trim(),
  };
}

export function checkingLocationVerification(
  location: ProjectLocationDraft,
): LocationVerification {
  return {
    status: 'checking',
    kind: null,
    detail: '',
    agent_id: location.agent_id.trim(),
    path: location.path.trim(),
  };
}

export function verifiedLocationVerification(
  location: ProjectLocationDraft,
): LocationVerification {
  return {
    status: 'verified',
    kind: null,
    detail: 'Directory listing succeeded.',
    agent_id: location.agent_id.trim(),
    path: location.path.trim(),
  };
}

export function failedLocationVerification(
  location: ProjectLocationDraft,
  kind: DirectoryErrorKind,
  detail: string,
  unchangedBaseline: boolean,
): LocationVerification {
  if (unchangedBaseline) {
    return {
      status: 'unverified',
      kind,
      detail: `${EXISTING_DECLARATION_MESSAGE} ${detail}`.trim(),
      agent_id: location.agent_id.trim(),
      path: location.path.trim(),
    };
  }
  return {
    status: isBlockingLocationKind(kind) ? 'invalid' : 'unverified',
    kind,
    detail,
    agent_id: location.agent_id.trim(),
    path: location.path.trim(),
  };
}

/** Product wording for a verification result, independent of the Agent label. */
export function locationVerificationMessage(
  verification: LocationVerification,
  agentLabel: string,
): string {
  switch (verification.status) {
    case 'idle':
      return 'Not checked yet. Choose a suggestion or Browse, or enter the path manually.';
    case 'checking':
      return `Checking this directory on ${agentLabel}…`;
    case 'verified':
      return `Verified directory on ${agentLabel}.`;
    case 'invalid':
      switch (verification.kind) {
        case 'not_found':
          return `This directory does not exist on ${agentLabel}.`;
        case 'not_a_directory':
          return `This path is a file, not a directory on ${agentLabel}.`;
        case 'permission_denied':
          return `This directory cannot be read on ${agentLabel}.`;
        case 'invalid_request':
          return `The Agent could not use this path on ${agentLabel}.`;
        default:
          return `This directory is not usable on ${agentLabel}.`;
      }
    case 'unverified':
      if (!verification.kind) {
        return verification.detail || 'Unverified declaration.';
      }
      switch (verification.kind) {
        case 'offline':
          return `Agent ${agentLabel} is offline; the directory cannot be verified. It can still be saved.`;
        case 'unsupported':
          return `${agentLabel} does not support directory discovery. The path can still be saved as unverified.`;
        case 'timeout':
          return `The Agent did not answer in time. The path can still be saved as unverified.`;
        default:
          return verification.detail
            ? `${verification.detail} The path can still be saved as unverified.`
            : 'The directory could not be verified. It can still be saved as unverified.';
      }
  }
}
