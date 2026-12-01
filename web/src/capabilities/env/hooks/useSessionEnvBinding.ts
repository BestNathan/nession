import { useCallback } from 'react';
import type { EnvFileRef } from '@/types';
import {
  useSessionEnvironment,
} from './useSessionEnvironment';
import type {
  SessionEnvBindingResponse,
  SessionEnvBindingState,
  SessionEnvEffectiveObservation,
} from '../types';

export interface SessionEnvBinding {
  /** Desired + observed state for the current Session; null when none exists. */
  binding: SessionEnvBindingState | null;
  /** The Agent-authoritative observation of what is actually applied. */
  effective: SessionEnvEffectiveObservation | null;
  loading: boolean;
  /** Why the observed half could not be read. Desired state may still exist. */
  error: string | null;
  /** Why the effective observation is absent or failed. */
  effectiveError: string | null;
  /** A replace/reapply is in flight. */
  pending: boolean;
  /** The last replace/reapply lost a revision race; the draft is preserved. */
  conflict: boolean;
  /** The current Session may be mutated (known binding, online, not busy). */
  canMutate: boolean;
  refresh: () => Promise<void>;
  /**
   * Replace the whole ordered binding. This is one request; callers must not
   * compose the selection from per-profile apply/unset calls.
   */
  replace: (
    refs: EnvFileRef[],
    expectedRevision?: number | null,
  ) => Promise<SessionEnvBindingResponse>;
  /** Re-resolve the desired profiles at a new revision. */
  reapply: (expectedRevision?: number | null) => Promise<SessionEnvBindingResponse>;
  /** A later draft review acknowledges the previous conflict. */
  clearConflict: () => void;
  /** The revision the open draft was pinned to, read on demand. */
  currentRevision: () => number | null;
  /** The live binding, read after a conflict re-read. */
  currentBinding: () => SessionEnvBindingState | null;
}

/**
 * The current Session's Environment Binding state (#170, shared in #4711).
 *
 * This is a compatibility view over the one Session-keyed Environment store:
 * the Peek, the Workspace and the Context Capsule all read the same binding and
 * effective observation, so there is no second binding read per surface.
 */
export function useSessionEnvBinding(sessionId: string | null): SessionEnvBinding {
  const env = useSessionEnvironment(sessionId);
  const { snapshot, refresh: envRefresh, replace: envReplace, reapply: envReapply } = env;

  const refresh = useCallback(async () => {
    await envRefresh('manual');
  }, [envRefresh]);

  const replace = useCallback(
    (refs: EnvFileRef[], expectedRevision?: number | null) =>
      envReplace(refs, expectedRevision),
    [envReplace],
  );

  const reapply = useCallback(
    (expectedRevision?: number | null) => envReapply(expectedRevision),
    [envReapply],
  );

  return {
    binding: snapshot.binding,
    effective: snapshot.effective,
    loading: snapshot.loading,
    error: snapshot.error,
    effectiveError: snapshot.effectiveError,
    pending: snapshot.pending,
    conflict: snapshot.conflict,
    canMutate: env.canMutate,
    refresh,
    replace,
    reapply,
    clearConflict: env.clearConflict,
    currentRevision: env.currentRevision,
    currentBinding: env.currentBinding,
  };
}
