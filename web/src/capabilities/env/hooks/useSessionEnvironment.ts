import { useCallback, useEffect, useSyncExternalStore } from 'react';
import { useRefreshRuntime, type RefreshReason } from '@/platform/refresh';
import type { EnvFileRef } from '@/types';
import type { SessionEnvBindingResponse, SessionEnvBindingState } from '../types';
import {
  sessionEnvironmentStore,
  type SessionEnvironmentSnapshot,
} from '../state/sessionEnvironmentStore';

const NO_SESSION: SessionEnvironmentSnapshot = {
  sessionId: '',
  binding: null,
  effective: null,
  loading: false,
  refreshing: false,
  stale: false,
  pending: false,
  conflict: false,
  error: null,
  effectiveError: null,
  lastSuccessAt: null,
  connection: 'unknown',
};

export interface SessionEnvironment {
  snapshot: SessionEnvironmentSnapshot;
  /** A replace/reapply a first-party surface may send with its pinned base. */
  canMutate: boolean;
  refresh: (reason?: RefreshReason) => Promise<void>;
  replace: (
    refs: EnvFileRef[],
    expectedRevision?: number | null,
  ) => Promise<SessionEnvBindingResponse>;
  reapply: (expectedRevision?: number | null) => Promise<SessionEnvBindingResponse>;
  clearConflict: () => void;
  currentRevision: () => number | null;
  currentBinding: () => SessionEnvBindingState | null;
}

/**
 * The Environment state for one Session (#4711).
 *
 * One store and one pull controller per Session are shared by every surface
 * that asks; this hook only translates React lifetime (mount, Session switch)
 * into retain/release and reads the stable snapshot. A null Session reads a
 * constant empty state and never opens a request.
 */
export function useSessionEnvironment(sessionId: string | null): SessionEnvironment {
  const runtime = useRefreshRuntime();

  useEffect(() => {
    sessionEnvironmentStore.attachRuntime(runtime);
  }, [runtime]);

  useEffect(() => {
    if (!sessionId) {
      return;
    }
    return sessionEnvironmentStore.retain(sessionId);
  }, [sessionId]);

  const subscribe = useCallback(
    (listener: () => void) =>
      sessionId === null
        ? () => undefined
        : sessionEnvironmentStore.subscribe(sessionId, listener),
    [sessionId],
  );
  const getSnapshot = useCallback(
    () =>
      sessionId === null
        ? NO_SESSION
        : sessionEnvironmentStore.getSnapshot(sessionId),
    [sessionId],
  );
  const snapshot = useSyncExternalStore(subscribe, getSnapshot, getSnapshot);

  const refresh = useCallback(
    (reason: RefreshReason = 'manual') =>
      sessionId === null
        ? Promise.resolve()
        : sessionEnvironmentStore.refresh(sessionId, reason),
    [sessionId],
  );

  const replace = useCallback(
    (refs: EnvFileRef[], expectedRevision?: number | null) =>
      sessionId === null
        ? Promise.resolve<SessionEnvBindingResponse>({
            success: false,
            binding: null,
            warnings: [],
            error: 'No Session is selected',
          })
        : sessionEnvironmentStore.replace(sessionId, refs, expectedRevision),
    [sessionId],
  );

  const reapply = useCallback(
    (expectedRevision?: number | null) =>
      sessionId === null
        ? Promise.resolve<SessionEnvBindingResponse>({
            success: false,
            binding: null,
            warnings: [],
            error: 'No Session is selected',
          })
        : sessionEnvironmentStore.reapply(sessionId, expectedRevision),
    [sessionId],
  );

  const clearConflict = useCallback(() => {
    if (sessionId !== null) {
      sessionEnvironmentStore.clearConflict(sessionId);
    }
  }, [sessionId]);

  const currentRevision = useCallback(
    () => (sessionId === null ? null : sessionEnvironmentStore.currentRevision(sessionId)),
    [sessionId],
  );

  const currentBinding = useCallback(
    () => (sessionId === null ? null : sessionEnvironmentStore.currentBinding(sessionId)),
    [sessionId],
  );

  return {
    snapshot,
    canMutate:
      snapshot.connection !== 'disconnected' &&
      snapshot.binding !== null &&
      !snapshot.pending,
    refresh,
    replace,
    reapply,
    clearConflict,
    currentRevision,
    currentBinding,
  };
}
