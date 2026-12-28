import { useCallback, useEffect, useRef, useState } from 'react';
import { usePullRefresh } from '@/platform/refresh';
import {
  skillsApi,
  type SkillAdapterInfo,
  type SkillAdapterPartialError,
  type SkillDetail,
  type SkillError,
  type SkillGroup,
} from '../SkillsPlugin';

export interface SkillsSessionScope {
  sessionId: string;
  instanceId: string;
  agentId: string;
  online: boolean;
}

export interface StaleCommitNotice {
  originalSessionId: string;
  originalInstanceId: string;
  message: string;
}

function makeScopeKey(scope: SkillsSessionScope | null): string {
  return scope ? `${scope.agentId}\0${scope.sessionId}\0${scope.instanceId}` : 'none';
}

function useSkillsMutationNotice(
  scope: SkillsSessionScope | null,
  currentScopeKeyRef: { readonly current: string },
) {
  const [staleNotice, setStaleNotice] = useState<StaleCommitNotice | null>(null);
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
            ? `An earlier Skills change completed on original Session ${reply.session_id}: ${reply.message ?? 'saved'}. Current Session was not modified.`
            : `An earlier Skills operation failed on original Session ${reply.session_id}. Current Session was not modified.`,
        });
        return false;
      }
      return true;
    },
    [scope, currentScopeKeyRef],
  );
  return { staleNotice, dismissStaleNotice: () => setStaleNotice(null), handleMutationOutcome };
}

function useSkillDetailLoader(
  scope: SkillsSessionScope | null,
  scopeKey: string,
  currentScopeKeyRef: { readonly current: string },
) {
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<SkillDetail | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  const [detailError, setDetailError] = useState<SkillError | null>(null);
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
        const reply = await skillsApi.getSkill({
          session_id: scope.sessionId,
          expected_instance_id: scope.instanceId,
          skill_instance_id: instanceId,
        });
        if (detailReqRef.current !== reqId || currentScopeKeyRef.current !== capturedKey) {
          return;
        }
        if (reply.ok && reply.detail) {
          setDetail(reply.detail);
        } else {
          setDetail(null);
          setDetailError(reply.error ?? { kind: 'not_found', message: 'Skill details unavailable' });
        }
      } catch (err) {
        if (detailReqRef.current !== reqId || currentScopeKeyRef.current !== capturedKey) {
          return;
        }
        setDetail(null);
        setDetailError({
          kind: 'io_error',
          message: err instanceof Error ? err.message : 'Failed to load Skill details',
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

export function useSkillsInventory(scope: SkillsSessionScope | null, active: boolean) {
  const [adapters, setAdapters] = useState<SkillAdapterInfo[]>([]);
  const [groups, setGroups] = useState<SkillGroup[]>([]);
  const [partialErrors, setPartialErrors] = useState<SkillAdapterPartialError[]>([]);
  const [error, setError] = useState<SkillError | null>(null);

  const scopeKey = makeScopeKey(scope);
  const currentScopeKeyRef = useRef(scopeKey);
  const detailState = useSkillDetailLoader(scope, scopeKey, currentScopeKeyRef);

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
    context: ['skills', scope?.agentId ?? '', scope?.sessionId ?? '', scope?.instanceId ?? ''],
    active,
    enabled: Boolean(scope && scope.online && scope.instanceId),
    label: 'skills.list',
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
      return skillsApi.listSkills({
        session_id: scope.sessionId,
        expected_instance_id: scope.instanceId,
      });
    },
    apply: (reply) => {
      if (!reply) {
        return;
      }
      if (!reply.ok) {
        setError(reply.error ?? { kind: 'io_error', message: 'Failed to load Skills inventory' });
        return;
      }
      setError(null);
      setAdapters(reply.adapters);
      setGroups(reply.groups);
      setPartialErrors(reply.partial_errors);
    },
  });

  const notice = useSkillsMutationNotice(scope, currentScopeKeyRef);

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
