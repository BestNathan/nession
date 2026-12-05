import { useCallback, useRef, useState } from 'react';
import { projectsApi } from '@/product/project';
import {
  createSessionDefaults,
  draftOf,
  emptyProjectDraft,
  hasSource,
  normalizedLocations,
  updatePayload,
  validateProjectDraft,
} from '@/product/project/model/projectDraft';
import { useDialogReset } from '@/shared/hooks/useDialogReset';
import { useEnvFilesCatalog } from './useEnvFilesCatalog';
import { useLocationVerification } from './useLocationVerification';
import type { Project, ProjectDraft } from '@/product/project/types';

/**
 * The Project create/settings form owner (#3089).
 *
 * The Web dialog and the App operation page render different compositions of
 * the same declaration edit; validation, payload shape, persistence and the
 * transient Agent-directory verification (#4869) stay here so the two
 * experiences cannot submit different Projects.
 */
export function useProjectDraftForm({
  kind,
  isOpen,
  project,
  onChanged,
  onSaved,
  onClose,
}: {
  kind: 'create' | 'settings';
  isOpen: boolean;
  project?: Project | null;
  onChanged: () => Promise<void> | void;
  onSaved: (project: Project) => void;
  onClose: () => void;
}) {
  const [draft, setDraftState] = useState<ProjectDraft>(emptyProjectDraft);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The latest committed draft, readable synchronously by async verification.
  // React state alone is one render behind the event handler that starts a
  // suggestion's verification.
  const draftRef = useRef<ProjectDraft>(draft);
  const {
    locationVerification,
    noteDraftChange,
    verifyLocation,
    resetVerification,
    validateLocationsForSubmit,
  } = useLocationVerification();
  const { envFiles, envFilesState } = useEnvFilesCatalog(isOpen);

  const setDraft = useCallback(
    (next: ProjectDraft) => {
      draftRef.current = next;
      setDraftState(next);
      noteDraftChange(next);
    },
    [noteDraftChange],
  );

  const reset = useCallback(() => {
    const next =
      kind === 'settings' && project ? draftOf(project) : emptyProjectDraft();
    draftRef.current = next;
    setDraftState(next);
    resetVerification(next.locations, kind);
    setBusy(false);
    setError(null);
  }, [kind, project, resetVerification]);
  useDialogReset(isOpen, reset);

  const submit = useCallback(async () => {
    const invalid = validateProjectDraft(draft);
    if (invalid) {
      setError(invalid);
      return;
    }
    setBusy(true);
    setError(null);
    const locationError = await validateLocationsForSubmit(draft.locations);
    if (locationError) {
      setBusy(false);
      setError(locationError);
      return;
    }
    try {
      const saved =
        kind === 'create'
          ? await projectsApi.createProject({
              name: draft.name.trim(),
              description: draft.description?.trim() || undefined,
              source: hasSource(draft)
                ? {
                    repository_url: draft.source?.repository_url.trim() ?? '',
                    ref: draft.source?.ref.trim() ?? '',
                  }
                : undefined,
              locations: normalizedLocations(draft),
              session_defaults: createSessionDefaults(draft),
              image_digest: draft.image_digest?.trim() || undefined,
            })
          : await projectsApi.updateProject(updatePayload(project as Project, draft));
      await onChanged();
      onSaved(saved);
      onClose();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'Project could not be saved');
    } finally {
      setBusy(false);
    }
  }, [
    draft,
    kind,
    project,
    onChanged,
    onSaved,
    onClose,
    validateLocationsForSubmit,
  ]);

  return {
    draft,
    setDraft,
    busy,
    error,
    submit,
    envFiles,
    envFilesState,
    locationVerification,
    verifyLocation,
  };
}
