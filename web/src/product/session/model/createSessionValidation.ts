import { agentDisplayName } from '@/shared/lib/format';
import {
  isExistingLocation,
  locationAgentId,
} from '@/product/project/model/locationHelpers';
import type { Agent, EnvFileRef } from '@/types';
import type { Project, ProjectLocation } from '@/product/project/types';
import type { CreateEnvSelectionMode } from './envSelection';

export type SessionCheckoutChoice = 'direct' | 'new_worktree' | 'attach_worktree';

/**
 * Session names are create-time lowercase slugs (#4614): the name is also the
 * raw key for Agent-owned per-Session state, and macOS APFS folds case.
 *
 * This mirrors `validate_session_name` in
 * `crates/nession-protocol/src/contracts/session/v1.rs`, the canonical owner;
 * the Server and Agent remain the authorities.
 */
export function validateSessionName(name: string): string | null {
  if (!name.trim()) {
    return 'Session name is required';
  }
  if (!/^[a-z0-9][a-z0-9._-]*$/.test(name.trim())) {
    return 'Only lowercase letters, digits, underscores, hyphens, and dots allowed; start with a letter or digit';
  }
  return null;
}

/** The pre-submit ENV validation for a Project create. */
export function validateCreateEnvSelection({
  project,
  envSelectionMode,
  selectedEnv,
  unavailableEnv,
}: {
  project?: Project | null;
  envSelectionMode: CreateEnvSelectionMode;
  selectedEnv: EnvFileRef[];
  unavailableEnv: EnvFileRef[];
}): string | null {
  if (!project) {
    return null;
  }
  if (envSelectionMode === 'custom' && selectedEnv.length === 0) {
    return 'Select at least one ENV file, or choose No environment.';
  }
  if (unavailableEnv.length > 0) {
    return `Cannot create Session: ${unavailableEnv
      .map((ref) => ref.name)
      .join(', ')} unavailable. Resolve the Project default or choose another environment.`;
  }
  return null;
}

/**
 * The create surface's one validation path, shared by the Web dialog and the
 * App operation page. The Server remains the authority; this only turns the
 * form's known blockers into a message before a request is sent.
 */
export function validateCreateSession({
  sessionName,
  agentId,
  project,
  selectedLocation,
  selectedLocationAgent,
  checkoutMode = 'direct',
  worktreeBranch = '',
  attachWorktreePath = '',
  envSelectionMode,
  selectedEnv,
  unavailableEnv,
}: {
  sessionName: string;
  agentId: string;
  project?: Project | null;
  selectedLocation: ProjectLocation | null;
  selectedLocationAgent?: Agent;
  checkoutMode?: SessionCheckoutChoice;
  worktreeBranch?: string;
  attachWorktreePath?: string;
  envSelectionMode: CreateEnvSelectionMode;
  selectedEnv: EnvFileRef[];
  unavailableEnv: EnvFileRef[];
}): string | null {
  const nameError = validateSessionName(sessionName);
  if (nameError) {
    return nameError;
  }
  if (project) {
    if (!selectedLocation) {
      return 'This Project has no Location. Add one in Project settings.';
    }
    const ownerAgentId = locationAgentId(selectedLocation);
    if (selectedLocationAgent?.status !== 'online') {
      return `Agent '${
        selectedLocationAgent ? agentDisplayName(selectedLocationAgent) : ownerAgentId
      }' is offline`;
    }
    if (isExistingLocation(selectedLocation)) {
      if (
        checkoutMode === 'direct' &&
        selectedLocation.checkout_policy.root_protection === 'forbid_direct'
      ) {
        return `Location '${selectedLocation.name}' forbids direct root checkouts. Choose New Worktree or Attach Worktree.`;
      }
      if (checkoutMode === 'new_worktree' && !worktreeBranch.trim()) {
        return 'Branch name is required for a new Git worktree.';
      }
      if (checkoutMode === 'attach_worktree' && !attachWorktreePath.trim()) {
        return 'Select or enter an existing worktree path to attach.';
      }
    }
  } else if (!agentId) {
    return 'Please select an agent';
  }
  return validateCreateEnvSelection({
    project,
    envSelectionMode,
    selectedEnv,
    unavailableEnv,
  });
}
