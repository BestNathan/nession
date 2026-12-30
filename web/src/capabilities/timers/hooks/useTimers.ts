import { useCallback, useEffect, useState } from 'react';
import {
  timersApi,
  type TimerRunLogPayload,
  type TimerRunLogResponsePayload,
  type TimerRunRecord,
  type TimerRunTimelineResponsePayload,
  type TimerSummary,
  type WorkerDefinition,
} from '../TimerPlugin';
import { buildPayloadFromDraft, type TimerDraft } from '../model';

export interface UseTimersResult {
  timers: TimerSummary[];
  workers: WorkerDefinition[];
  loading: boolean;
  error: string | null;
  runsByTimer: Record<string, TimerRunRecord[]>;
  runsLoading: boolean;
  mutating: boolean;
  refresh: () => Promise<void>;
  loadRuns: (timerId: string) => Promise<void>;
  createTimer: (draft: TimerDraft) => Promise<{ ok: boolean; error?: string; timerId?: string }>;
  updateTimer: (timerId: string, expectedRevision: number, draft: TimerDraft) => Promise<{ ok: boolean; error?: string }>;
  pauseTimer: (timerId: string, expectedRevision: number) => Promise<{ ok: boolean; error?: string }>;
  resumeTimer: (timerId: string, expectedRevision: number) => Promise<{ ok: boolean; error?: string }>;
  deleteTimer: (timerId: string, expectedRevision: number) => Promise<{ ok: boolean; error?: string }>;
  triggerNow: (timerId: string) => Promise<{ ok: boolean; error?: string; run?: TimerRunRecord }>;
  cancelRun: (timerId: string, runId: string) => Promise<{ ok: boolean; error?: string }>;
  keepSession: (timerId: string, runId: string) => Promise<{ ok: boolean; error?: string }>;
  loadRunTimeline: (timerId: string, runId: string) => Promise<TimerRunTimelineResponsePayload>;
  loadRunLog: (payload: TimerRunLogPayload) => Promise<TimerRunLogResponsePayload>;
}

function useTimerRunActions(
  setMutating: (value: boolean) => void,
  loadRuns: (timerId: string) => Promise<void>,
  refresh: () => Promise<void>,
) {
  const triggerNow = useCallback(async (timerId: string) => {
    setMutating(true);
    try {
      const key = `manual-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
      const resp = await timersApi.trigger(timerId, key);
      if (!resp.success) {
        return { ok: false, error: resp.error ?? 'Failed to run Timer' };
      }
      await loadRuns(timerId);
      await refresh();
      return { ok: true, run: resp.run ?? undefined };
    } finally {
      setMutating(false);
    }
  }, [loadRuns, refresh, setMutating]);

  const cancelRun = useCallback(async (timerId: string, runId: string) => {
    setMutating(true);
    try {
      const resp = await timersApi.cancelRun(timerId, runId);
      if (!resp.success) {
        return { ok: false, error: resp.error ?? 'Failed to cancel run' };
      }
      await loadRuns(timerId);
      return { ok: true };
    } finally {
      setMutating(false);
    }
  }, [loadRuns, setMutating]);

  const keepSession = useCallback(async (timerId: string, runId: string) => {
    setMutating(true);
    try {
      const resp = await timersApi.keepSession(timerId, runId);
      if (!resp.success) {
        return { ok: false, error: resp.error ?? 'Failed to detach Session' };
      }
      await loadRuns(timerId);
      return { ok: true };
    } finally {
      setMutating(false);
    }
  }, [loadRuns, setMutating]);

  const loadRunTimeline = useCallback(async (timerId: string, runId: string) => {
    return timersApi.runTimeline(timerId, runId);
  }, []);

  const loadRunLog = useCallback(async (payload: TimerRunLogPayload) => {
    return timersApi.runLog(payload);
  }, []);

  return { triggerNow, cancelRun, keepSession, loadRunTimeline, loadRunLog };
}

function useTimerCrudActions(
  setMutating: (value: boolean) => void,
  refresh: () => Promise<void>,
  workers: readonly WorkerDefinition[],
) {
  const runSimple = useCallback(async (op: () => Promise<{ success: boolean; error?: string | null }>, fallback: string) => {
    setMutating(true);
    try {
      const resp = await op();
      if (!resp.success) {
        return { ok: false, error: resp.error ?? fallback };
      }
      await refresh();
      return { ok: true };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : fallback };
    } finally {
      setMutating(false);
    }
  }, [refresh, setMutating]);

  const createTimer = useCallback(async (draft: TimerDraft) => {
    setMutating(true);
    try {
      const resp = await timersApi.create(buildPayloadFromDraft(draft, workers));
      if (!resp.success) {
        return { ok: false, error: resp.error ?? 'Failed to create Timer' };
      }
      await refresh();
      return { ok: true, timerId: resp.timer?.timer_id };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : 'Failed to create Timer' };
    } finally {
      setMutating(false);
    }
  }, [refresh, setMutating, workers]);

  const updateTimer = useCallback(async (timerId: string, expectedRevision: number, draft: TimerDraft) => {
    setMutating(true);
    try {
      const body = buildPayloadFromDraft(draft, workers);
      const resp = await timersApi.update({ timer_id: timerId, expected_revision: expectedRevision, ...body });
      if (!resp.success) {
        return {
          ok: false,
          error: resp.error_kind === 'revision_conflict'
            ? 'Revision conflict: Timer changed on Server. Draft preserved — review and save again.'
            : (resp.error ?? 'Failed to update Timer'),
        };
      }
      await refresh();
      return { ok: true };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : 'Failed to update Timer' };
    } finally {
      setMutating(false);
    }
  }, [refresh, setMutating, workers]);

  const pauseTimer = useCallback((id: string, rev: number) => runSimple(() => timersApi.pause(id, rev), 'Failed to pause Timer'), [runSimple]);
  const resumeTimer = useCallback((id: string, rev: number) => runSimple(() => timersApi.resume(id, rev), 'Failed to resume Timer'), [runSimple]);
  const deleteTimer = useCallback((id: string, rev: number) => runSimple(() => timersApi.delete(id, rev), 'Failed to delete Timer'), [runSimple]);

  return { createTimer, updateTimer, pauseTimer, resumeTimer, deleteTimer };
}

export function useTimers(scopeAgentId?: string): UseTimersResult {
  const [timers, setTimers] = useState<TimerSummary[]>([]);
  const [workers, setWorkers] = useState<WorkerDefinition[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [runsByTimer, setRunsByTimer] = useState<Record<string, TimerRunRecord[]>>({});
  const [runsLoading, setRunsLoading] = useState(false);
  const [mutating, setMutating] = useState(false);

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [timersResp, workersResp] = await Promise.all([
        timersApi.list(scopeAgentId ? { agent_id: scopeAgentId } : {}),
        timersApi.listWorkers().catch(() => ({ workers: [] as WorkerDefinition[] })),
      ]);
      if (timersResp.error) {
        setError(timersResp.error);
      }
      setTimers(timersResp.timers ?? []);
      setWorkers(workersResp.workers ?? []);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Unable to load Timers');
    } finally {
      setLoading(false);
    }
  }, [scopeAgentId]);

  const loadRuns = useCallback(async (timerId: string) => {
    setRunsLoading(true);
    try {
      const resp = await timersApi.runs(timerId, 50);
      if (resp.success) {
        setRunsByTimer((prev) => ({ ...prev, [timerId]: resp.runs ?? [] }));
      }
    } finally {
      setRunsLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    return timersApi.subscribeChanged(() => {
      void refresh();
    });
  }, [refresh]);

  const crud = useTimerCrudActions(setMutating, refresh, workers);
  const runActions = useTimerRunActions(setMutating, loadRuns, refresh);

  return { timers, workers, loading, error, runsByTimer, runsLoading, mutating, refresh, loadRuns, ...crud, ...runActions };
}
