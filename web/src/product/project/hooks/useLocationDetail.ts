import { useCallback, useEffect, useState } from 'react';
import { projectsApi } from '@/product/project';
import type { ProjectLocation } from '@/product/project/types';
import type { ProjectLocationObservation } from '@/generated/protocol/core/server-project-location-observe/v1';
import type { ObservedWorktree } from '@/generated/protocol/core/server-project-location-worktree-list/v1';
import {
  isExistingLocation,
  worktreeRemovalStatusMessage,
} from '@/product/project/model/locationHelpers';

export interface LocationDetailState {
  observation: ProjectLocationObservation | null;
  worktrees: ObservedWorktree[];
  loading: boolean;
  busy: boolean;
  error: string | null;
  notice: string | null;
  refresh: () => Promise<void>;
  createWorktree: (input: { branch: string; baseRef?: string; slug?: string }) => Promise<boolean>;
  removeWorktree: (worktreePath: string) => Promise<boolean>;
  deleteLocation: () => Promise<boolean>;
  clearMessages: () => void;
}

async function fetchLocationSnapshot(projectId: string, locationId: string, existing: boolean) {
  const observation = await projectsApi.observeLocation({
    project_id: projectId,
    location_id: locationId,
  });
  const worktrees = existing
    ? await projectsApi.listWorktrees({ project_id: projectId, location_id: locationId })
    : [];
  return { observation, worktrees };
}

function errorMessage(cause: unknown, fallback: string): string {
  return cause instanceof Error ? cause.message : fallback;
}

async function performWorktreeCreate(
  projectId: string,
  locationId: string,
  input: { branch: string; baseRef?: string; slug?: string },
): Promise<{ ok: boolean; error?: string; notice?: string }> {
  const branch = input.branch.trim();
  if (!branch) {
    return { ok: false, error: 'Branch name is required' };
  }
  try {
    await projectsApi.createWorktree({
      project_id: projectId,
      location_id: locationId,
      branch,
      base_ref: input.baseRef?.trim() || null,
      slug: input.slug?.trim() || null,
    });
    return { ok: true, notice: `Created worktree for branch ${branch}.` };
  } catch (cause) {
    return { ok: false, error: errorMessage(cause, 'Worktree could not be created') };
  }
}

async function performWorktreeRemove(
  projectId: string,
  locationId: string,
  worktreePath: string,
): Promise<{ ok: boolean; error?: string; notice?: string }> {
  try {
    const reply = await projectsApi.removeWorktree({
      project_id: projectId,
      location_id: locationId,
      worktree_path: worktreePath,
    });
    if (!reply.success || reply.status !== 'removed') {
      const message = reply.status
        ? worktreeRemovalStatusMessage(reply.status, reply.reason ?? reply.error)
        : (reply.error ?? 'Worktree could not be removed.');
      return { ok: false, error: message };
    }
    return { ok: true, notice: 'Worktree removed.' };
  } catch (cause) {
    return { ok: false, error: errorMessage(cause, 'Worktree could not be removed') };
  }
}

/**
 * Live observation & worktree management state for one `ProjectLocation` (#5787).
 */
export function useLocationDetail(
  projectId: string,
  location: ProjectLocation | null,
  onChanged?: () => Promise<void> | void,
  onDeleted?: () => void,
): LocationDetailState {
  const [observation, setObservation] = useState<ProjectLocationObservation | null>(null);
  const [worktrees, setWorktrees] = useState<ObservedWorktree[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const locationId = location?.location_id ?? null;
  const existing = location ? isExistingLocation(location) : false;

  const refresh = useCallback(async () => {
    if (!locationId || projectsApi.connectionRevision() === 0) {
      return;
    }
    setLoading(true);
    setError(null);
    try {
      const snap = await fetchLocationSnapshot(projectId, locationId, existing);
      setObservation(snap.observation);
      setWorktrees(snap.worktrees);
    } catch (cause) {
      setError(errorMessage(cause, 'Failed to observe location'));
    } finally {
      setLoading(false);
    }
  }, [projectId, locationId, existing]);

  useEffect(() => {
    setObservation(null);
    setWorktrees([]);
    setError(null);
    setNotice(null);
    if (locationId) {
      void refresh();
    }
  }, [locationId, refresh]);

  const runAction = useCallback(
    async (action: () => Promise<{ ok: boolean; error?: string; notice?: string }>) => {
      setBusy(true);
      setError(null);
      setNotice(null);
      try {
        const res = await action();
        if (res.error) {
          setError(res.error);
        }
        if (res.notice) {
          setNotice(res.notice);
        }
        if (res.ok) {
          await refresh();
        }
        return res.ok;
      } finally {
        setBusy(false);
      }
    },
    [refresh],
  );

  const createWorktree = useCallback(
    (input: { branch: string; baseRef?: string; slug?: string }) =>
      locationId
        ? runAction(() => performWorktreeCreate(projectId, locationId, input))
        : Promise.resolve(false),
    [projectId, locationId, runAction],
  );

  const removeWorktree = useCallback(
    (worktreePath: string) =>
      locationId
        ? runAction(() => performWorktreeRemove(projectId, locationId, worktreePath))
        : Promise.resolve(false),
    [projectId, locationId, runAction],
  );

  const deleteLocation = useCallback(async (): Promise<boolean> => {
    if (!locationId) {
      return false;
    }
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await projectsApi.deleteLocation({ project_id: projectId, location_id: locationId });
      await onChanged?.();
      onDeleted?.();
      return true;
    } catch (cause) {
      setError(errorMessage(cause, 'Location could not be deleted'));
      return false;
    } finally {
      setBusy(false);
    }
  }, [projectId, locationId, onChanged, onDeleted]);

  return {
    observation,
    worktrees,
    loading,
    busy,
    error,
    notice,
    refresh,
    createWorktree,
    removeWorktree,
    deleteLocation,
    clearMessages: () => {
      setError(null);
      setNotice(null);
    },
  };
}
