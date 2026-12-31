import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type ReactNode,
  type SetStateAction,
} from 'react';
import type { SessionAttentionRequest } from '@/generated/protocol/core/server-session-event-list/v1';
import { sessionsApi } from '@/product/session';
import {
  loadPersistedAcknowledgedRefs,
  savePersistedAcknowledgedRefs,
} from '@/product/session/model/sessionAttention';
import { connectSessionEventStream } from '@/product/session/sessionEventStream';
import {
  applySessionEventListResponse,
  EMPTY_SESSION_ATTENTION_SNAPSHOT,
  reduceSessionEventFrame,
  removeAttentionRequestFromSnapshot,
  SessionAttentionContext,
  type SessionAttentionContextValue,
  type SessionAttentionSnapshotState,
} from './sessionAttentionState';
import type { ConnectionState } from '@/platform/socket';

function useLiveSessionAttentionSync({
  connectionStatus,
  serverUrl,
  authToken,
  enableSse,
  setSnapshot,
  setSseStale,
}: {
  connectionStatus: ConnectionState;
  serverUrl?: string;
  authToken?: string | null;
  enableSse: boolean;
  setSnapshot: Dispatch<SetStateAction<SessionAttentionSnapshotState>>;
  setSseStale: Dispatch<SetStateAction<boolean>>;
}) {
  useEffect(() => {
    if (connectionStatus !== 'connected') {
      return;
    }
    let cancelled = false;

    if (typeof sessionsApi.listSessionEvents === 'function') {
      void sessionsApi
        .listSessionEvents({ include_snapshot: true, limit: 0 })
        .then((resp) => {
          if (!cancelled && resp.ok) {
            setSnapshot((prev) => applySessionEventListResponse(prev, resp));
          }
        })
        .catch(() => {
          // Older Server without `server.session.event.list` — remain quiet.
        });
    }

    let stopStream: (() => void) | undefined;
    if (enableSse && serverUrl) {
      stopStream = connectSessionEventStream({
        serverUrl,
        authToken,
        onFrame: (frame) => {
          if (!cancelled) {
            setSnapshot((prev) => reduceSessionEventFrame(prev, frame));
          }
        },
        onStaleChange: (stale) => {
          if (!cancelled) {
            setSseStale(stale);
          }
        },
      });
    }

    return () => {
      cancelled = true;
      stopStream?.();
    };
  }, [connectionStatus, serverUrl, authToken, enableSse, setSnapshot, setSseStale]);
}

function useSessionAttentionActions({
  serverScope,
  connectionStatus,
  setSnapshot,
  setAcknowledgedRefs,
}: {
  serverScope: string;
  connectionStatus: ConnectionState;
  setSnapshot: Dispatch<SetStateAction<SessionAttentionSnapshotState>>;
  setAcknowledgedRefs: Dispatch<SetStateAction<Set<string>>>;
}) {
  const acknowledgeRequest = useCallback(
    async (request: SessionAttentionRequest) => {
      const refKey = `${request.instance_id}:${request.attention_ref}`;
      setAcknowledgedRefs((prev) => {
        const next = new Set(prev);
        next.add(refKey);
        savePersistedAcknowledgedRefs(serverScope, next);
        return next;
      });
      if (
        connectionStatus !== 'connected' ||
        typeof sessionsApi.actOnSessionAttention !== 'function'
      ) {
        return;
      }
      try {
        const resp = await sessionsApi.actOnSessionAttention({
          session_id: request.session_id,
          expected_instance_id: request.instance_id,
          expected_project_id: request.project_id,
          attention_ref: request.attention_ref,
          expected_revision: request.revision,
          action: { kind: 'acknowledge' },
        });
        const updatedReq = resp.request;
        if (resp.ok && updatedReq) {
          setSnapshot((prev) => {
            const nextMap = new Map(prev.openAttentionBySession);
            const list = (nextMap.get(updatedReq.session_id) ?? []).map((item) =>
              item.instance_id === updatedReq.instance_id &&
              item.attention_ref === updatedReq.attention_ref
                ? updatedReq
                : item,
            );
            nextMap.set(updatedReq.session_id, list);
            return { ...prev, openAttentionBySession: nextMap };
          });
        }
      } catch {
        // Local read-state acknowledgment remains preserved across transient errors.
      }
    },
    [connectionStatus, serverScope, setSnapshot, setAcknowledgedRefs],
  );

  const dismissRequest = useCallback(
    async (request: SessionAttentionRequest) => {
      if (
        connectionStatus !== 'connected' ||
        typeof sessionsApi.actOnSessionAttention !== 'function'
      ) {
        return;
      }
      const refKey = `${request.instance_id}:${request.attention_ref}`;
      try {
        const resp = await sessionsApi.actOnSessionAttention({
          session_id: request.session_id,
          expected_instance_id: request.instance_id,
          expected_project_id: request.project_id,
          attention_ref: request.attention_ref,
          expected_revision: request.revision,
          action: { kind: 'dismiss' },
        });
        if (resp.ok) {
          setSnapshot((prev) => removeAttentionRequestFromSnapshot(prev, request));
          setAcknowledgedRefs((prev) => {
            if (!prev.has(refKey)) {
              return prev;
            }
            const next = new Set(prev);
            next.delete(refKey);
            savePersistedAcknowledgedRefs(serverScope, next);
            return next;
          });
          return;
        }
        if (typeof sessionsApi.listSessionEvents === 'function') {
          const refreshed = await sessionsApi.listSessionEvents({
            include_snapshot: true,
            limit: 0,
          });
          if (refreshed.ok) {
            setSnapshot((prev) => applySessionEventListResponse(prev, refreshed));
          }
        }
      } catch {
        // Keep the request visible until Server confirms dismissal or refresh.
      }
    },
    [connectionStatus, serverScope, setSnapshot, setAcknowledgedRefs],
  );

  return { acknowledgeRequest, dismissRequest };
}

/**
 * Live Server-backed provider for Session Events & Attention (#5581, #5658).
 */
export function LiveSessionAttentionProvider({
  serverScope,
  connectionStatus,
  serverUrl,
  authToken,
  enableSse = true,
  children,
}: {
  serverScope: string;
  connectionStatus: ConnectionState;
  serverUrl?: string;
  authToken?: string | null;
  enableSse?: boolean;
  children: ReactNode;
}) {
  const [snapshot, setSnapshot] = useState<SessionAttentionSnapshotState>(
    EMPTY_SESSION_ATTENTION_SNAPSHOT,
  );
  const [sseStale, setSseStale] = useState(false);
  const [acknowledgedRefs, setAcknowledgedRefs] = useState<Set<string>>(() =>
    loadPersistedAcknowledgedRefs(serverScope),
  );
  const scopeRef = useRef(serverScope);

  useEffect(() => {
    if (scopeRef.current !== serverScope) {
      scopeRef.current = serverScope;
      setSnapshot(EMPTY_SESSION_ATTENTION_SNAPSHOT);
      setAcknowledgedRefs(loadPersistedAcknowledgedRefs(serverScope));
    }
  }, [serverScope]);

  useLiveSessionAttentionSync({
    connectionStatus,
    serverUrl,
    authToken,
    enableSse,
    setSnapshot,
    setSseStale,
  });

  const { acknowledgeRequest, dismissRequest } = useSessionAttentionActions({
    serverScope,
    connectionStatus,
    setSnapshot,
    setAcknowledgedRefs,
  });

  const value = useMemo<SessionAttentionContextValue>(
    () => ({
      openAttentionBySession: snapshot.openAttentionBySession,
      executionBySession: snapshot.executionBySession,
      projectAttentionCounts: snapshot.projectAttentionCounts,
      acknowledgedRefs,
      attentionSectionActive:
        snapshot.hadAttention || snapshot.openAttentionBySession.size > 0,
      streamStale: connectionStatus !== 'connected' || sseStale,
      acknowledgeRequest,
      dismissRequest,
    }),
    [
      snapshot,
      acknowledgedRefs,
      connectionStatus,
      sseStale,
      acknowledgeRequest,
      dismissRequest,
    ],
  );

  return (
    <SessionAttentionContext.Provider value={value}>
      {children}
    </SessionAttentionContext.Provider>
  );
}
