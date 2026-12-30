import type { FormEvent } from 'react';
import type { SessionCheckoutIntent } from '@/generated/protocol/core/server-session-create/v1';
import { sessionsApi } from '@/product/session';
import { createEnvRequest } from '@/product/session/hooks/useCreateSessionEnv';
import {
  validateCreateSession,
  type SessionCheckoutChoice,
} from '@/product/session/model/createSessionValidation';
import {
  isExistingLocation,
  locationAgentId,
  locationExistingPath,
} from '@/product/project/model/locationHelpers';
import {
  managedCreateRequest,
  validateManagedCreate,
} from '@/product/session/model/managedCreate';
import type { Agent, EnvFileRef } from '@/types';
import type { Project, ProjectLocation } from '@/product/project/types';
import type { CreateEnvSelectionMode } from '@/product/session/model/envSelection';
import type { useManagedCreateForm } from './useManagedCreateForm';

type ManagedState = ReturnType<typeof useManagedCreateForm>;
type ManagedSelection = Pick<
  ManagedState,
  | 'runtimeMode'
  | 'managedAgentId'
  | 'managedAgent'
  | 'baseDigest'
  | 'toolchainDigests'
  | 'managedImages'
>;

interface SelectionInput {
  sessionName: string;
  agentId: string;
  project?: Project | null;
  selectedLocation: ProjectLocation | null;
  selectedLocationAgent?: Agent;
  checkoutMode: SessionCheckoutChoice;
  worktreeBranch: string;
  worktreeBaseRef: string;
  worktreeSlug: string;
  attachWorktreePath: string;
  envSelectionMode: CreateEnvSelectionMode;
  selectedEnv: EnvFileRef[];
  unavailableEnv: EnvFileRef[];
  managed: ManagedSelection;
}

function buildCheckoutIntent(input: SelectionInput): SessionCheckoutIntent | undefined {
  if (!input.selectedLocation || !isExistingLocation(input.selectedLocation)) {
    return undefined;
  }
  switch (input.checkoutMode) {
    case 'direct':
      return { mode: 'direct' };
    case 'new_worktree':
      return {
        mode: 'new_worktree',
        branch: input.worktreeBranch.trim(),
        base_ref: input.worktreeBaseRef.trim() || null,
        slug: input.worktreeSlug.trim() || null,
        cleanup_policy: 'remove_if_clean_on_kill',
      };
    case 'attach_worktree':
      return {
        mode: 'attach_worktree',
        worktree_path: input.attachWorktreePath.trim(),
      };
  }
}

/** The one validation path for the current Project runtime choice. */
function validateSelection(input: SelectionInput): string | null {
  const {
    sessionName,
    agentId,
    project,
    selectedLocation,
    selectedLocationAgent,
    envSelectionMode,
    selectedEnv,
    unavailableEnv,
    managed,
  } = input;
  if (project && managed.runtimeMode === 'managed') {
    return validateManagedCreate({
      sessionName,
      project,
      agent: managed.managedAgent,
      baseDigest: managed.baseDigest,
      toolchains: managed.toolchainDigests,
      projectSource: managed.managedImages.projectSource,
      projectSourceError: managed.managedImages.projectSourceError,
      envSelectionMode,
      selectedEnv,
      unavailableEnv,
    });
  }
  return validateCreateSession({
    sessionName,
    agentId,
    project,
    selectedLocation,
    selectedLocationAgent,
    checkoutMode: input.checkoutMode,
    worktreeBranch: input.worktreeBranch,
    attachWorktreePath: input.attachWorktreePath,
    envSelectionMode,
    selectedEnv,
    unavailableEnv,
  });
}

/** Send the request through the one create API. Never retries as Native. */
async function sendCreate(input: SelectionInput) {
  const { sessionName, agentId, project, selectedLocation, envSelectionMode, selectedEnv, managed } =
    input;
  const envRequest = createEnvRequest(project, envSelectionMode, selectedEnv);
  if (project && managed.runtimeMode === 'managed') {
    return sessionsApi.createSession(
      managed.managedAgentId,
      sessionName.trim(),
      envRequest.files,
      {
        projectId: project.project_id,
        envSelectionMode: envRequest.envSelectionMode,
        managed: managedCreateRequest(managed.baseDigest, managed.toolchainDigests),
      },
    );
  }
  if (project && selectedLocation) {
    const existingPath = locationExistingPath(selectedLocation);
    return sessionsApi.createSession(
      locationAgentId(selectedLocation),
      sessionName.trim(),
      envRequest.files,
      {
        ...(existingPath ? { workingDir: existingPath } : {}),
        projectId: project.project_id,
        locationId: selectedLocation.location_id,
        checkout: buildCheckoutIntent(input),
        envSelectionMode: envRequest.envSelectionMode,
      },
    );
  }
  return sessionsApi.createSession(agentId, sessionName.trim(), envRequest.files);
}

/**
 * The one Project/global create validation and submission path (#3794, #5787).
 */
export function useCreateSessionSubmission(
  input: SelectionInput & {
    reviewing: boolean;
    setReviewing: (reviewing: boolean) => void;
    setError: (error: string | null) => void;
    setLoading: (loading: boolean) => void;
    onCreated: (sessionId?: string) => void;
    onClose: () => void;
  },
) {
  const { reviewing, setReviewing, setError, setLoading, onCreated, onClose } = input;

  const beginReview = () => {
    if (!input.project) {
      return;
    }
    const invalid = validateSelection(input);
    if (invalid) {
      setError(invalid);
      return;
    }
    setError(null);
    setReviewing(true);
  };

  const submit = async () => {
    if (input.project && input.managed.runtimeMode === 'managed' && !reviewing) {
      beginReview();
      return;
    }
    const invalid = validateSelection(input);
    if (invalid) {
      setError(invalid);
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const result = await sendCreate(input);
      if (result.success) {
        onCreated(result.session_id);
        onClose();
      } else {
        setError(result.error ?? 'Failed to create session');
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to create session');
    } finally {
      setLoading(false);
    }
  };

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    void submit();
  };

  return { submit, beginReview, handleSubmit };
}
