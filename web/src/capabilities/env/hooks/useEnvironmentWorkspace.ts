import { useCallback, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import type { EnvFileInfo, EnvFileRef, EnvWriteResponse } from '@/types';
import { envApi } from '../envApi';
import { refKey, toRef } from '@/capabilities/env/model/envRef';
import {
  useEnvironmentProfiles,
  type EnvironmentProfiles,
} from '@/capabilities/env/hooks/useEnvironmentProfiles';
import {
  useEnvironmentScreen,
  type EnvironmentScreen,
} from '@/capabilities/env/hooks/useEnvironmentScreen';
import type { EnvProfileSaveInput } from '@/capabilities/env/hooks/useEnvProfileSave';
import {
  useSessionEnvBinding,
  type SessionEnvBinding,
} from '@/capabilities/env/hooks/useSessionEnvBinding';

export interface EnvironmentWorkspace {
  profiles: EnvironmentProfiles;
  /** The current Session's desired + observed Environment Binding. */
  binding: SessionEnvBinding;
  screen: EnvironmentScreen;
  /** `refKey`s in the desired selection — not proof of shell convergence. */
  includedKeys: ReadonlySet<string>;
  sessionId: string | null;
  /** The selected profile object, derived — robust across list refreshes. */
  selectedProfile: EnvFileInfo | null;
  importOpen: boolean;
  openImport: () => void;
  closeImport: () => void;
  /** Open the ordered binding draft from the live desired selection. */
  startBindingDraft: () => void;
  /** Commit one replace-whole-binding request; closes on a Server answer. */
  applyBinding: (refs: EnvFileRef[]) => Promise<boolean>;
  /** Re-resolve the desired profiles at a new revision. */
  reapplyBinding: () => Promise<boolean>;
  /** Return to the Session Environment view (Web link / App depth). */
  showSession: () => void;
  /**
   * One write attempt for the Edit depth. A successful attempt toasts,
   * refreshes the list and binding freshness, and closes Edit onto the saved
   * profile; a failed one is handed back for the editor's Replace/impact chain.
   */
  save: (input: EnvProfileSaveInput) => Promise<EnvWriteResponse>;
  /** Delete behind the detail's AlertDialog; failure toasts and keeps the profile. */
  deleteProfile: (profile: EnvFileInfo) => Promise<void>;
  /** Import success: refresh, then select the imported profile. */
  onImported: (ref: EnvFileRef) => void;
}

function useCurrentSession(sessionId: string | null, reset: () => void) {
  const token = useMemo(() => ({ sessionId }), [sessionId]);
  const current = useRef(token);
  useLayoutEffect(() => {
    current.current = token;
    reset();
  }, [reset, token]);
  return useCallback(() => current.current === token, [token]);
}

function notifyBindingResult(
  resp: { success: boolean; warnings: string[]; error?: string | null },
  failureMessage: string,
): void {
  resp.warnings.forEach((warning) => toast.warning(warning));
  if (!resp.success) {
    toast.error(resp.error ?? failureMessage);
  }
}


function useSessionNavigation(screen: EnvironmentScreen, refresh: () => Promise<void>) {
  return useCallback(() => {
    screen.showSession();
    void refresh();
  }, [screen, refresh]);
}


/**
 * Binding mutations, fenced to the Session/epoch that started them (#3444).
 *
 * The draft's Apply pins the revision it opened against; a conflict re-reads,
 * keeps the draft and rebases it so the next Apply is an explicit review. A
 * mutation whose Session is no longer current returns its answer to the caller
 * but never closes another Session's draft or shows its feedback.
 */
function useBindingMutations({
  binding,
  screen,
  isCurrentSession,
}: {
  binding: SessionEnvBinding;
  screen: EnvironmentScreen;
  isCurrentSession: () => boolean;
}) {
  const startBindingDraft = useCallback(() => {
    const revision = binding.binding?.desired_revision ?? null;
    if (revision === null) {
      toast.error(
        'The Session binding has not been read yet. Retry the environment status before managing it.',
      );
      return;
    }
    const refs = (binding.binding?.desired_profiles ?? []).map(
      (entry) => entry.profile,
    );
    binding.clearConflict?.();
    screen.startBindingDraft(refs, revision);
  }, [binding, screen]);

  const applyBinding = useCallback(
    async (refs: EnvFileRef[]): Promise<boolean> => {
      const resp = await binding.replace(refs, screen.draftRevision);
      if (!isCurrentSession()) {
        return false;
      }
      if (resp.refusal === 'revision_conflict') {
        await binding.refresh();
        if (!isCurrentSession()) {
          return false;
        }
        const live = binding.currentBinding?.() ?? null;
        screen.rebaseDraft(
          (live?.desired_profiles ?? []).map((entry) => entry.profile),
          live?.desired_revision ?? null,
        );
        notifyBindingResult(resp, 'Failed to update the Session binding');
        return false;
      }
      notifyBindingResult(resp, 'Failed to update the Session binding');
      if (resp.binding) {
        screen.finishBindingDraft();
      }
      return resp.success;
    },
    [binding, screen, isCurrentSession],
  );

  const reapplyBinding = useCallback(async (): Promise<boolean> => {
    const resp = await binding.reapply();
    if (!isCurrentSession()) {
      return false;
    }
    if (resp.refusal === 'revision_conflict') {
      await binding.refresh();
    }
    notifyBindingResult(resp, 'Failed to reapply the Session binding');
    return resp.success;
  }, [binding, isCurrentSession]);

  return { startBindingDraft, applyBinding, reapplyBinding };
}

/**
 * The Environment Workspace composition (#1202, Session-first in #2654):
 * reusable profile list + the current Session binding + the shared screen
 * state machine + save/delete/import.
 *
 * The binding is the only owner of "which profiles this Session has"; the
 * profile list never marks a runtime state from a legacy apply/unset.
 */
export function useEnvironmentWorkspace(sessionId: string | null): EnvironmentWorkspace {
  const profiles = useEnvironmentProfiles();
  const binding = useSessionEnvBinding(sessionId);
  const screen = useEnvironmentScreen();
  const [importOpen, setImportOpen] = useState(false);

  // #3444: UI side effects belong to the Session/epoch that started an async
  // mutation. The binding hook already fences its own data writes, but returns
  // stale answers to callers. Never let their late completion close another
  // Session's draft, change its editor or show misleading toasts.
  const isCurrentSession = useCurrentSession(sessionId, screen.reset);

  const selectedProfile =
    profiles.profiles.find((p) => refKey(p) === screen.selectedKey) ?? null;

  const includedKeys = useMemo(
    () =>
      new Set(
        (binding.binding?.desired_profiles ?? []).map((entry) =>
          refKey(entry.profile),
        ),
      ),
    [binding.binding],
  );

  const refreshBinding = binding.refresh;

  const { startBindingDraft, applyBinding, reapplyBinding } = useBindingMutations({
    binding,
    screen,
    isCurrentSession,
  });

  const showSession = useSessionNavigation(screen, refreshBinding);

  const save = useCallback(
    async (input: EnvProfileSaveInput): Promise<EnvWriteResponse> => {
      const resp = await envApi.writeEnvFile(
        input.ref,
        input.content,
        input.overwrite,
        input.force,
      );
      if (!isCurrentSession() || !resp.success) {
        return resp;
      }
      toast.success(`Saved ${input.ref.name}`);
      resp.warnings?.forEach((w) => toast.warning(w));
      resp.re_source_errors?.forEach((e) => toast.warning(e));
      // The Server broadcasts the same identity to other clients; this local
      // signal invalidates previews even when the mutation response settles
      // before that push (and for fixtures with no Server).
      envApi.markProfileChanged(input.ref);
      await Promise.all([profiles.refresh(), refreshBinding()]);
      if (isCurrentSession()) {
        screen.finishEdit(refKey(input.ref));
      }
      return resp;
    },
    [profiles, refreshBinding, screen, isCurrentSession],
  );

  const deleteProfile = useCallback(
    async (profile: EnvFileInfo): Promise<void> => {
      const resp = await envApi.deleteEnvFile(toRef(profile));
      if (!isCurrentSession()) {
        return;
      }
      if (!resp.success) {
        toast.error(resp.error ?? `Failed to delete ${profile.name}`);
        return;
      }
      toast.success(`Deleted ${profile.name}`);
      envApi.markProfileChanged(toRef(profile));
      screen.finishEdit(null);
      await Promise.all([profiles.refresh(), refreshBinding()]);
    },
    [profiles, refreshBinding, screen, isCurrentSession],
  );

  const onImported = useCallback(
    (ref: EnvFileRef) => {
      if (!isCurrentSession()) {
        return;
      }
      toast.success(`Imported ${ref.name}`);
      void profiles.refresh().then(() => {
        if (isCurrentSession()) {
          screen.finishEdit(refKey(ref));
        }
      });
    },
    [profiles, screen, isCurrentSession],
  );

  return {
    profiles,
    binding,
    screen,
    includedKeys,
    sessionId,
    selectedProfile,
    importOpen,
    openImport: () => setImportOpen(true),
    closeImport: () => setImportOpen(false),
    startBindingDraft,
    applyBinding,
    reapplyBinding,
    showSession,
    save,
    deleteProfile,
    onImported,
  };
}
