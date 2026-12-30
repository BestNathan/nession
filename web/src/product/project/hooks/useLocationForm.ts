import { useCallback, useState } from 'react';
import { projectsApi } from '@/product/project';
import { useDialogReset } from '@/shared/hooks/useDialogReset';
import type { Agent } from '@/types';
import type { ProjectLocation } from '@/product/project/types';
import type {
  LocationCheckoutMode,
  LocationCheckoutPolicy,
  LocationKind,
  RootProtection,
} from '@/product/project/model/locationHelpers';

export interface UseLocationFormOptions {
  isOpen: boolean;
  projectId: string;
  agents: Agent[];
  editing?: ProjectLocation | null;
  onSaved: (location: ProjectLocation) => void;
  onClose: () => void;
}

interface LocationFormValues {
  kindType: 'existing' | 'managed';
  name: string;
  agentId: string;
  existingPath: string;
  workspaceId: string;
  baseDigest: string;
  isDefault: boolean;
  defaultMode: LocationCheckoutMode;
  rootProtection: RootProtection;
  worktreeBaseDir: string;
  defaultBaseRef: string;
  fetchBeforeWorktree: boolean;
}

function initialValues(agents: Agent[], editing?: ProjectLocation | null): LocationFormValues {
  if (!editing) {
    return {
      kindType: 'existing',
      name: '',
      agentId: agents[0]?.agent_id ?? '',
      existingPath: '',
      workspaceId: '',
      baseDigest: '',
      isDefault: false,
      defaultMode: 'direct',
      rootProtection: 'none',
      worktreeBaseDir: '',
      defaultBaseRef: '',
      fetchBeforeWorktree: false,
    };
  }
  return {
    kindType: editing.kind.type,
    name: editing.name,
    agentId: editing.kind.agent_id,
    existingPath: editing.kind.type === 'existing' ? editing.kind.path : '',
    workspaceId: editing.kind.type === 'managed' ? editing.kind.workspace_id : '',
    baseDigest: editing.kind.type === 'managed' ? (editing.kind.base_digest ?? '') : '',
    isDefault: editing.is_default,
    defaultMode: editing.checkout_policy.default_mode,
    rootProtection: editing.checkout_policy.root_protection,
    worktreeBaseDir: editing.checkout_policy.worktree_base_dir ?? '',
    defaultBaseRef: editing.checkout_policy.default_base_ref ?? '',
    fetchBeforeWorktree: editing.checkout_policy.fetch_before_worktree,
  };
}

function buildLocationKind(
  values: LocationFormValues,
  editing?: ProjectLocation | null,
): { kind?: LocationKind; error?: string } {
  const agentId = values.agentId.trim();
  if (!agentId) {
    return { error: 'Select an owning Agent.' };
  }
  if (values.kindType === 'existing') {
    const path = values.existingPath.trim();
    if (!path) {
      return { error: 'Host directory path is required for an Existing Location.' };
    }
    if (!path.startsWith('/') && !/^[A-Za-z]:[\\/]/.test(path)) {
      return { error: 'Directory path must be absolute.' };
    }
    return { kind: { type: 'existing', agent_id: agentId, path } };
  }
  const wsId = values.workspaceId.trim();
  if (!wsId) {
    return { error: 'Workspace ID (`ws_<uuid>`) is required for a Managed Location.' };
  }
  const digest = values.baseDigest.trim();
  if (digest && !/^sha256:[0-9a-f]{64}$/.test(digest)) {
    return { error: 'Base digest must be sha256:<64 lowercase hex>.' };
  }
  return {
    kind: {
      type: 'managed',
      agent_id: agentId,
      workspace_id: wsId,
      lower_digests: editing?.kind.type === 'managed' ? (editing.kind.lower_digests ?? []) : [],
      base_digest: digest || null,
      toolchains: editing?.kind.type === 'managed' ? (editing.kind.toolchains ?? []) : [],
    },
  };
}

function buildCheckoutPolicy(values: LocationFormValues): LocationCheckoutPolicy {
  if (values.kindType === 'managed') {
    return {
      default_mode: 'direct',
      root_protection: 'none',
      worktree_base_dir: null,
      default_base_ref: null,
      fetch_before_worktree: false,
    };
  }
  return {
    default_mode: values.defaultMode,
    root_protection: values.rootProtection,
    worktree_base_dir: values.worktreeBaseDir.trim() || null,
    default_base_ref: values.defaultBaseRef.trim() || null,
    fetch_before_worktree: values.fetchBeforeWorktree,
  };
}

/**
 * Form state & persistence owner for `LocationFormDialog` (#5787).
 *
 * Managed Locations intentionally carry NO host path field in state or wire.
 */
export function useLocationForm({
  isOpen,
  projectId,
  agents,
  editing,
  onSaved,
  onClose,
}: UseLocationFormOptions) {
  const [values, setValues] = useState<LocationFormValues>(() => initialValues(agents, editing));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const reset = useCallback(() => {
    setValues(initialValues(agents, editing));
    setBusy(false);
    setError(null);
  }, [editing, agents]);

  useDialogReset(isOpen, reset);

  const patch = useCallback((next: Partial<LocationFormValues>) => {
    setValues((prev) => ({ ...prev, ...next }));
  }, []);

  const submit = async () => {
    const built = buildLocationKind(values, editing);
    if (!built.kind) {
      setError(built.error ?? 'Invalid location');
      return;
    }
    const checkoutPolicy = buildCheckoutPolicy(values);
    setBusy(true);
    setError(null);
    try {
      const saved = editing
        ? await projectsApi.updateLocation({
            project_id: projectId,
            location_id: editing.location_id,
            name: values.name.trim() || null,
            is_default: values.isDefault,
            kind: built.kind,
            checkout_policy: checkoutPolicy,
          })
        : await projectsApi.createLocation({
            project_id: projectId,
            name: values.name.trim() || null,
            is_default: values.isDefault,
            kind: built.kind,
            checkout_policy: checkoutPolicy,
          });
      onSaved(saved);
      onClose();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'Location could not be saved.');
    } finally {
      setBusy(false);
    }
  };

  return {
    ...values,
    setKindType: (kindType: 'existing' | 'managed') => patch({ kindType }),
    setName: (name: string) => patch({ name }),
    setAgentId: (agentId: string) => patch({ agentId }),
    setExistingPath: (existingPath: string) => patch({ existingPath }),
    setWorkspaceId: (workspaceId: string) => patch({ workspaceId }),
    setBaseDigest: (baseDigest: string) => patch({ baseDigest }),
    setIsDefault: (isDefault: boolean) => patch({ isDefault }),
    setDefaultMode: (defaultMode: LocationCheckoutMode) => patch({ defaultMode }),
    setRootProtection: (rootProtection: RootProtection) => patch({ rootProtection }),
    setWorktreeBaseDir: (worktreeBaseDir: string) => patch({ worktreeBaseDir }),
    setDefaultBaseRef: (defaultBaseRef: string) => patch({ defaultBaseRef }),
    setFetchBeforeWorktree: (fetchBeforeWorktree: boolean) => patch({ fetchBeforeWorktree }),
    busy,
    error,
    submit,
  };
}
