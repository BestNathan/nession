import { useCallback, useEffect, useRef, useState } from 'react';
import type {
  SessionImageMountResponse,
  SessionImageMountResult,
} from '@/generated/protocol/core/server-session-image-mount/v1';
import type { SessionImageUnmountResponse } from '@/generated/protocol/core/server-session-image-unmount/v1';
import type { SessionImageMountsResponse } from '@/generated/protocol/core/server-session-image-mounts/v1';
import { sandboxApi } from '../SandboxPlugin';

export interface SessionImageMountsState {
  loading: boolean;
  response: SessionImageMountsResponse | null;
  error: string | null;
  refresh: () => void;
  mountImage: (request: {
    imageDigest: string;
    alias?: string;
    requestId?: string;
  }) => Promise<SessionImageMountResponse>;
  unmountImage: (mountId: string) => Promise<SessionImageUnmountResponse>;
  lastMounted: SessionImageMountResult | null;
  busyMountId: string | null;
}

function mountRefusal(
  error: string,
  kind: SessionImageMountResponse['error_kind'],
): SessionImageMountResponse {
  return {
    success: false,
    mount: null,
    pending: null,
    operation_id: null,
    error,
    error_kind: kind,
  };
}

function unmountRefusal(mountId: string, error: string): SessionImageUnmountResponse {
  return {
    success: false,
    mount_id: mountId,
    released: false,
    physical_unmounted: null,
    remaining_consumers: null,
    error,
    error_kind: 'stale_instance',
  };
}

/**
 * Dedicated Session-scoped Image usage observation and manual mount/unmount
 * hook (#4887). Reads authoritative Agent observations via
 * `server.session.image.mounts`.
 */
export function useSessionImageMounts(sessionId: string | null): SessionImageMountsState {
  const [loading, setLoading] = useState(false);
  const [response, setResponse] = useState<SessionImageMountsResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [lastMounted, setLastMounted] = useState<SessionImageMountResult | null>(null);
  const [busyMountId, setBusyMountId] = useState<string | null>(null);
  const requestSeq = useRef(0);

  const load = useCallback(async (targetSessionId: string) => {
    const seq = ++requestSeq.current;
    setLoading(true);
    setError(null);
    try {
      const res = await sandboxApi.sessionImageMounts(targetSessionId);
      if (requestSeq.current !== seq) {
        return;
      }
      setResponse(res);
      if (!res.success) {
        setError(res.error ?? 'Session image mount observation is unavailable');
      }
    } catch (err) {
      if (requestSeq.current !== seq) {
        return;
      }
      setResponse(null);
      setError(err instanceof Error ? err.message : 'Session image mount observation failed');
    } finally {
      if (requestSeq.current === seq) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    if (!sessionId) {
      setResponse(null);
      setError(null);
      setLoading(false);
      return;
    }
    void load(sessionId);
  }, [sessionId, load]);

  const refresh = useCallback(() => {
    if (sessionId) {
      void load(sessionId);
    }
  }, [sessionId, load]);

  const mountImage = useCallback(
    async (request: {
      imageDigest: string;
      alias?: string;
      requestId?: string;
    }): Promise<SessionImageMountResponse> => {
      if (!sessionId) {
        return mountRefusal('No active Session selected', 'unavailable');
      }
      const instanceId = response?.session_instance_id;
      if (!instanceId) {
        return mountRefusal(
          'Session incarnation is not verified yet; refresh mounts and retry',
          'stale_instance',
        );
      }
      const reqId =
        request.requestId ??
        `mnt-req-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
      const res = await sandboxApi.sessionImageMount({
        sessionId,
        expectedInstanceId: instanceId,
        requestId: reqId,
        imageDigest: request.imageDigest,
        alias: request.alias,
      });
      if (res.success && res.mount) {
        setLastMounted(res.mount);
      }
      void load(sessionId);
      return res;
    },
    [sessionId, response?.session_instance_id, load],
  );

  const unmountImage = useCallback(
    async (mountId: string): Promise<SessionImageUnmountResponse> => {
      if (!sessionId || !response?.session_instance_id) {
        return unmountRefusal(mountId, 'Session incarnation is not verified');
      }
      setBusyMountId(mountId);
      try {
        const res = await sandboxApi.sessionImageUnmount({
          sessionId,
          expectedInstanceId: response.session_instance_id,
          mountId,
        });
        void load(sessionId);
        return res;
      } finally {
        setBusyMountId(null);
      }
    },
    [sessionId, response?.session_instance_id, load],
  );

  return {
    loading,
    response,
    error,
    refresh,
    mountImage,
    unmountImage,
    lastMounted,
    busyMountId,
  };
}
