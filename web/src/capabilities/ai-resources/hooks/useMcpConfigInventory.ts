import { useCallback, useEffect, useRef, useState } from 'react';
import { usePullRefresh } from '@/platform/refresh';
import {
  mcpConfigApi,
  type McpAdapterInfo,
  type McpAdapterPartialError,
  type McpConfigDetail,
  type McpConfigError,
  type McpGroup,
} from '../McpConfigPlugin';

export interface McpSessionScope {
  sessionId: string;
  instanceId: string;
  agentId: string;
  online: boolean;
}

export interface McpStaleCommitNotice {
  originalSessionId: string;
  originalInstanceId: string;
  message: string;
}

function makeScopeKey(scope: McpSessionScope | null): string {
  return scope ? `${scope.agentId}\0${scope.sessionId}\0${scope.instanceId}` : 'none';
}

function useMcpMutationNotice(
  scope: McpSessionScope | null,
  currentScopeKeyRef: { readonly current: string },
) {
  const [staleNotice, setStaleNotice] = useState<McpStaleCommitNotice | null>(null);
  const handleMutationOutcome = useCallback(
    (reply: { session_id: string; instance_id: string; ok: boolean; message?: string | null }) => {
      const current = currentScopeKeyRef.current;
      const expected = makeScopeKey(scope);
      const matches =
        scope !== null &&
        reply.session_id === scope.sessionId &&
        reply.instance_id === scope.instanceId &&
        current === expected;
      if (!matches) {
        setStaleNotice({
          originalSessionId: reply.session_id,
          originalInstanceId: reply.instance_id,
          message: reply.ok
            ? `An earlier MCP config change completed on original Session ${reply.session_id}: ${reply.message ?? 'saved'}. Current Session was not modified.`
            : `An earlier MCP config operation failed on original Session ${reply.session_id}. Current Session was not modified.`,
        });
        return false;
      }
      return true;
    },
    [scope, currentScopeKeyRef],
  );
  return { staleNotice, dismissStaleNotice: () => setStaleNotice(null), handleMutationOutcome };
}

function useMcpDetailLoader(
  scope: McpSessionScope | null,
  scopeKey: string,
  currentScopeKeyRef: { readonly current: string },
) {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<McpConfigDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<McpConfigError | null>(null);
  const detailReqRef = useRef(0);

  const reset = useCallback(() => {
    detailReqRef.current += 1;
    setSelectedId(null);
    setDetail(null);
    setDetailError(null);
    setDetailLoading(false);
  }, []);

  const selectInstance = useCallback(
    async (instanceId: string | null) => {
      setSelectedId(instanceId);
      setDetailError(null);
      const reqId = ++detailReqRef.current;
      if (!instanceId || !scope || !scope.online) {
        setDetail(null);
        setDetailLoading(false);
        return;
      }
      const capturedKey = scopeKey;
      setDetailLoading(true);
      try {
        const reply = await mcpConfigApi.getConfig({
          session_id: scope.sessionId,
          expected_instance_id: scope.instanceId,
          config_instance_id: instanceId,
        });
        if (detailReqRef.current !== reqId || currentScopeKeyRef.current !== capturedKey) {
          return;
        }
        if (reply.ok && reply.detail) {
          setDetail(reply.detail);
        } else {
          setDetail(null);
          setDetailError(
            reply.error ?? { kind: 'not_found', message: 'MCP entry details unavailable' },
          );
        }
      } catch (err) {
        if (detailReqRef.current !== reqId || currentScopeKeyRef.current !== capturedKey) {
          return;
        }
        setDetail(null);
        setDetailError({
          kind: 'io_error',
          message: err instanceof Error ? err.message : 'Failed to load MCP entry details',
        });
      } finally {
        if (detailReqRef.current === reqId) {
          setDetailLoading(false);
        }
      }
    },
    [scope, scopeKey, currentScopeKeyRef],
  );

  return { selectedId, detail, setDetail, detailLoading, detailError, selectInstance, reset };
}

export function useMcpConfigInventory(scope: McpSessionScope | null, active: boolean) {
  const [adapters, setAdapters] = useState<McpAdapterInfo[]>([]);
  const [groups, setGroups] = useState<McpGroup[]>([]);
  const [partialErrors, setPartialErrors] = useState<McpAdapterPartialError[]>([]);
  const [error, setError] = useState<McpConfigError | null>(null);

  const scopeKey = makeScopeKey(scope);
  const currentScopeKeyRef = useRef(scopeKey);
  const detailState = useMcpDetailLoader(scope, scopeKey, currentScopeKeyRef);

  useEffect(() => {
    if (currentScopeKeyRef.current !== scopeKey) {
      currentScopeKeyRef.current = scopeKey;
      setAdapters([]);
      setGroups([]);
      setPartialErrors([]);
      setError(null);
      detailState.reset();
    }
  }, [scopeKey, detailState]);

  const { refresh, isRefreshing, status } = usePullRefresh({
    context: ['mcp-config', scope?.agentId ?? '', scope?.sessionId ?? '', scope?.instanceId ?? ''],
    active,
    enabled: Boolean(scope && scope.online && scope.instanceId),
    label: 'mcp-config.list',
    policy: {
      timeoutMs: 15_000,
      minIntervalMs: 1_500,
      onActivate: true,
      onReconnect: true,
      onForeground: true,
    },
    pull: async () => {
      if (!scope) {
        return null;
      }
      return mcpConfigApi.listConfigs({
        session_id: scope.sessionId,
        expected_instance_id: scope.instanceId,
      });
    },
    apply: (reply) => {
      if (!reply) {
        return;
      }
      if (!reply.ok) {
        setError(
          reply.error ?? { kind: 'io_error', message: 'Failed to load MCP configuration inventory' },
        );
        return;
      }
      setError(null);
      setAdapters(reply.adapters);
      setGroups(reply.groups);
      setPartialErrors(reply.partial_errors);
    },
  });

  const notice = useMcpMutationNotice(scope, currentScopeKeyRef);

  return {
    adapters,
    groups,
    partialErrors,
    error,
    selectedId: detailState.selectedId,
    detail: detailState.detail,
    detailLoading: detailState.detailLoading,
    detailError: detailState.detailError,
    setDetail: detailState.setDetail,
    selectInstance: detailState.selectInstance,
    staleNotice: notice.staleNotice,
    dismissStaleNotice: notice.dismissStaleNotice,
    handleMutationOutcome: notice.handleMutationOutcome,
    isRefreshing,
    refreshing: status.refreshing,
    status,
    refresh,
  };
}
