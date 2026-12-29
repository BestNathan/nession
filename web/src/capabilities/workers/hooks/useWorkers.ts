import { useCallback, useEffect, useState } from 'react';
import { usePullRefresh } from '@/platform/refresh';
import {
  workersApi,
  type WorkerDefinition,
  type WorkerRunPayload,
  type WorkerRunResponsePayload,
} from '../WorkerPlugin';
import { buildCreatePayloadFromDraft, type WorkerDraft } from '../model';

export interface WorkerMutationResult {
  ok: boolean;
  error?: string;
  errorKind?: string;
  currentRevision?: number;
  worker?: WorkerDefinition;
}

export interface UseWorkersResult {
  workers: WorkerDefinition[];
  loading: boolean;
  error: string | null;
  mutating: boolean;
  refresh: () => Promise<void>;
  createWorker: (draft: WorkerDraft) => Promise<WorkerMutationResult>;
  updateWorker: (
    workerId: string,
    expectedRevision: number,
    draft: WorkerDraft,
  ) => Promise<WorkerMutationResult>;
  deleteWorker: (workerId: string, expectedRevision: number) => Promise<WorkerMutationResult>;
  runWorker: (payload: WorkerRunPayload) => Promise<WorkerRunResponsePayload>;
}

const WORKERS_REFRESH_POLICY = {
  intervalMs: 30_000,
  timeoutMs: 10_000,
  onForeground: true,
  onReconnect: true,
  onActivate: true,
} as const;

function useWorkerMutations(
  setMutating: (value: boolean) => void,
  triggerRefresh: () => Promise<unknown>,
) {
  const createWorker = useCallback(async (draft: WorkerDraft): Promise<WorkerMutationResult> => {
    setMutating(true);
    try {
      const resp = await workersApi.create(buildCreatePayloadFromDraft(draft));
      if (!resp.success) {
        return { ok: false, error: resp.error ?? 'Failed to create Worker.', errorKind: resp.error_kind ?? undefined, currentRevision: resp.current_revision ?? undefined };
      }
      await triggerRefresh();
      return { ok: true, worker: resp.worker ?? undefined };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : 'Failed to create Worker.' };
    } finally {
      setMutating(false);
    }
  }, [setMutating, triggerRefresh]);

  const updateWorker = useCallback(async (workerId: string, expectedRevision: number, draft: WorkerDraft): Promise<WorkerMutationResult> => {
    setMutating(true);
    try {
      const { worker_id: _omittedWorkerId, ...body } = buildCreatePayloadFromDraft(draft);
      void _omittedWorkerId;
      const resp = await workersApi.update({ ...body, worker_id: workerId, expected_revision: expectedRevision });
      if (!resp.success) {
        return {
          ok: false,
          error: resp.error_kind === 'revision_conflict'
            ? `Revision conflict: Worker changed on Server (current rev ${resp.current_revision ?? '?'}). Draft preserved — review and save again.`
            : (resp.error ?? 'Failed to update Worker.'),
          errorKind: resp.error_kind ?? undefined,
          currentRevision: resp.current_revision ?? undefined,
        };
      }
      await triggerRefresh();
      return { ok: true, worker: resp.worker ?? undefined };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : 'Failed to update Worker.' };
    } finally {
      setMutating(false);
    }
  }, [setMutating, triggerRefresh]);

  const deleteWorker = useCallback(async (workerId: string, expectedRevision: number): Promise<WorkerMutationResult> => {
    setMutating(true);
    try {
      const resp = await workersApi.delete(workerId, expectedRevision);
      if (!resp.success) {
        return {
          ok: false,
          error: resp.error_kind === 'revision_conflict' ? 'Revision conflict: Worker changed before delete. Refresh and retry.' : (resp.error ?? 'Failed to delete Worker.'),
          errorKind: resp.error_kind ?? undefined,
          currentRevision: resp.current_revision ?? undefined,
        };
      }
      await triggerRefresh();
      return { ok: true };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : 'Failed to delete Worker.' };
    } finally {
      setMutating(false);
    }
  }, [setMutating, triggerRefresh]);

  const runWorker = useCallback(async (payload: WorkerRunPayload): Promise<WorkerRunResponsePayload> => {
    setMutating(true);
    try {
      return await workersApi.run(payload);
    } catch (err) {
      return { success: false, provider_entered: false, prompt_submitted: false, error: err instanceof Error ? err.message : 'Failed to run Worker.', error_kind: 'unavailable' };
    } finally {
      setMutating(false);
    }
  }, [setMutating]);

  return { createWorker, updateWorker, deleteWorker, runWorker };
}

export function useWorkers(scope: { projectId?: string; agentId?: string; active?: boolean } = {}): UseWorkersResult {
  const [workers, setWorkers] = useState<WorkerDefinition[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [mutating, setMutating] = useState(false);

  const projectId = scope.projectId;
  const agentId = scope.agentId;
  const active = scope.active ?? true;

  const pull = useCallback(async () => {
    return workersApi.list({
      ...(projectId ? { project_id: projectId } : {}),
      ...(agentId ? { agent_id: agentId } : {}),
    });
  }, [agentId, projectId]);

  const apply = useCallback((resp: { workers: WorkerDefinition[]; error?: string | null }) => {
    setError(resp.error ?? null);
    setWorkers(resp.workers ?? []);
    setLoading(false);
  }, []);

  const refreshHandle = usePullRefresh({
    context: ['workers', projectId ?? '', agentId ?? ''],
    active,
    enabled: true,
    label: 'workers',
    policy: WORKERS_REFRESH_POLICY,
    pull,
    apply,
  });

  useEffect(() => {
    return workersApi.subscribeChanged(() => {
      refreshHandle.invalidate('invalidate');
    });
  }, [refreshHandle]);

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      await refreshHandle.refresh('manual');
    } finally {
      setLoading(false);
    }
  }, [refreshHandle]);

  const triggerMutationRefresh = useCallback(() => refreshHandle.refresh('mutation'), [refreshHandle]);
  const mutations = useWorkerMutations(setMutating, triggerMutationRefresh);

  return { workers, loading, error, mutating, refresh, ...mutations };
}
