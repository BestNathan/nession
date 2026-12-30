import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { ObservedWorktree } from '@/generated/protocol/core/server-project-location-worktree-list/v1';
import { projectsApi } from '@/product/project';
import {
  isExistingLocation,
  locationAgentId,
} from '@/product/project/model/locationHelpers';
import {
  useCreateSessionEnvCatalog,
  useProjectEnvSelection,
} from '@/product/session/hooks/useCreateSessionEnv';
import { useManagedCreateForm } from '@/product/session/hooks/useManagedCreateForm';
import { useCreateSessionSubmission } from '@/product/session/hooks/useCreateSessionSubmission';
import type { SessionCheckoutChoice } from '@/product/session/model/createSessionValidation';
import { useDialogReset } from '@/shared/hooks/useDialogReset';
import type { Agent, EnvFileRef } from '@/types';
import type { Project, ProjectLocation } from '@/product/project/types';
import type { CreateEnvSelectionMode } from '@/product/session/model/envSelection';

interface CreateSessionFormOptions {
  isOpen: boolean;
  agents: Agent[];
  preselectedAgentId?: string | null;
  project?: Project | null;
  onCreated: (sessionId?: string) => void;
  onClose: () => void;
}

function defaultLocationIndex(locations: ProjectLocation[]): number {
  const idx = locations.findIndex((location) => location.is_default);
  return idx >= 0 ? idx : 0;
}

function defaultCheckoutChoice(location: ProjectLocation | null): SessionCheckoutChoice {
  if (!location || !isExistingLocation(location)) {
    return 'direct';
  }
  if (location.checkout_policy.root_protection === 'forbid_direct') {
    return 'new_worktree';
  }
  return location.checkout_policy.default_mode === 'worktree' ? 'new_worktree' : 'direct';
}

function useCreateSessionCheckout(
  isOpen: boolean,
  project: Project | null | undefined,
  selectedLocation: ProjectLocation | null,
) {
  const [checkoutMode, setCheckoutMode] = useState<SessionCheckoutChoice>('direct');
  const [worktreeBranch, setWorktreeBranch] = useState('');
  const [worktreeBaseRef, setWorktreeBaseRef] = useState('');
  const [worktreeSlug, setWorktreeSlug] = useState('');
  const [attachWorktreePath, setAttachWorktreePath] = useState('');
  const [availableWorktrees, setAvailableWorktrees] = useState<ObservedWorktree[]>([]);

  useEffect(() => {
    if (!selectedLocation) {
      return;
    }
    setCheckoutMode(defaultCheckoutChoice(selectedLocation));
    setWorktreeBaseRef(selectedLocation.checkout_policy.default_base_ref ?? '');
    setAttachWorktreePath('');
  }, [selectedLocation]);

  useEffect(() => {
    let active = true;
    if (
      !isOpen ||
      !project ||
      !selectedLocation ||
      !isExistingLocation(selectedLocation) ||
      projectsApi.connectionRevision() === 0
    ) {
      setAvailableWorktrees([]);
      return () => {
        active = false;
      };
    }
    void projectsApi
      .listWorktrees({ project_id: project.project_id, location_id: selectedLocation.location_id })
      .then((list) => {
        if (!active) {
          return;
        }
        setAvailableWorktrees(list);
        if (list.length > 0) {
          setAttachWorktreePath((prev) => prev || list[0].path);
        }
      })
      .catch(() => {
        if (active) {
          setAvailableWorktrees([]);
        }
      });
    return () => {
      active = false;
    };
  }, [isOpen, project, selectedLocation]);

  const resetCheckout = useCallback((initialLoc: ProjectLocation | null) => {
    setCheckoutMode(defaultCheckoutChoice(initialLoc));
    setWorktreeBranch('');
    setWorktreeBaseRef(initialLoc?.checkout_policy.default_base_ref ?? '');
    setWorktreeSlug('');
    setAttachWorktreePath('');
    setAvailableWorktrees([]);
  }, []);

  return {
    checkoutMode,
    setCheckoutMode,
    worktreeBranch,
    setWorktreeBranch,
    worktreeBaseRef,
    setWorktreeBaseRef,
    worktreeSlug,
    setWorktreeSlug,
    attachWorktreePath,
    setAttachWorktreePath,
    availableWorktrees,
    resetCheckout,
  };
}

/**
 * The create-session form state, Project runtime resolution, checkout mode, and submit path (#3794, #5787).
 */
export function useCreateSessionForm({
  isOpen,
  agents,
  preselectedAgentId,
  project,
  onCreated,
  onClose,
}: CreateSessionFormOptions) {
  const [agentId, setAgentId] = useState('');
  const [locationIndex, setLocationIndex] = useState(0);
  const [sessionName, setSessionName] = useState('');
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const { envFiles, envCatalogState } = useCreateSessionEnvCatalog(isOpen);
  const [selectedEnv, setSelectedEnv] = useState<EnvFileRef[]>([]);
  const [envSelectionMode, setEnvSelectionMode] =
    useState<CreateEnvSelectionMode>('inherit');
  const nameInputRef = useRef<HTMLInputElement>(null);

  const onlineAgents = useMemo(() => agents.filter((a) => a.status === 'online'), [agents]);
  const locations: ProjectLocation[] = useMemo(() => project?.locations ?? [], [project]);
  const selectedLocation = project ? locations[locationIndex] ?? locations[0] ?? null : null;
  const selectedLocationAgent = selectedLocation
    ? agents.find((agent) => agent.agent_id === locationAgentId(selectedLocation))
    : undefined;
  const locationUnavailable = Boolean(project) && selectedLocationAgent?.status !== 'online';
  const checkout = useCreateSessionCheckout(isOpen, project, selectedLocation);

  const { effectiveEnv, unavailableEnv } = useProjectEnvSelection({
    project,
    envFiles,
    envCatalogState,
    selectedEnv,
    envSelectionMode,
  });
  const managed = useManagedCreateForm({
    isOpen,
    project,
    onlineAgents,
    onSelectionChange: () => {
      setReviewing(false);
      setError(null);
    },
  });
  const { submit, beginReview, handleSubmit } = useCreateSessionSubmission({
    sessionName,
    agentId,
    project,
    selectedLocation,
    selectedLocationAgent,
    checkoutMode: checkout.checkoutMode,
    worktreeBranch: checkout.worktreeBranch,
    worktreeBaseRef: checkout.worktreeBaseRef,
    worktreeSlug: checkout.worktreeSlug,
    attachWorktreePath: checkout.attachWorktreePath,
    envSelectionMode,
    selectedEnv,
    unavailableEnv,
    reviewing,
    setReviewing,
    setError,
    setLoading,
    managed,
    onCreated,
    onClose,
  });

  const resetManaged = managed.resetManaged;
  const resetCheckout = checkout.resetCheckout;
  const onlineAgentsRef = useRef(onlineAgents);
  onlineAgentsRef.current = onlineAgents;
  const locationsRef = useRef(locations);
  locationsRef.current = locations;

  const resetState = useCallback(() => {
    const online = onlineAgentsRef.current;
    const initialLocations = locationsRef.current;
    const initialIdx = defaultLocationIndex(initialLocations);
    setAgentId(preselectedAgentId ?? (online.length > 0 ? online[0].agent_id : ''));
    setLocationIndex(initialIdx);
    resetCheckout(initialLocations[initialIdx] ?? null);
    setSessionName('');
    setLoading(false);
    setError(null);
    setSelectedEnv([]);
    setEnvSelectionMode('inherit');
    setReviewing(false);
    resetManaged();
  }, [preselectedAgentId, resetManaged, resetCheckout]);
  useDialogReset(isOpen, resetState);

  useEffect(() => {
    if (isOpen) {
      setTimeout(() => nameInputRef.current?.focus(), 50);
    }
  }, [isOpen]);

  return {
    submit,
    handleSubmit,
    beginReview,
    backToForm: () => { setReviewing(false); setError(null); },
    reviewing,
    agentId, setAgentId,
    locationIndex, setLocationIndex,
    ...checkout,
    sessionName, setSessionName,
    loading, error,
    envFiles, envCatalogState,
    selectedEnv, setSelectedEnv,
    envSelectionMode, setEnvSelectionMode,
    effectiveEnv, unavailableEnv,
    nameInputRef, onlineAgents,
    locations, selectedLocation, selectedLocationAgent, locationUnavailable,
    project,
    ...managed,
  };
}
