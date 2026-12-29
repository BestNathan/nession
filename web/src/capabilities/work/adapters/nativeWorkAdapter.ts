import { workApi, type NativeWork, type NativeWorkStatus } from '../WorkPlugin';
import { formatWorkRef, formatWorkRefShortLabel, type WorkRef } from '../model/workRef';
import type {
  WorkAdapterContext,
  WorkItemDetail,
  WorkItemSummary,
  WorkMutationResult,
  WorkNativeDraft,
  WorkSourceAdapter,
  WorkSourceDetailResult,
  WorkSourceListResult,
} from '../model/types';

function formatUnixSeconds(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) {
    return '';
  }
  return new Date(seconds * 1000).toISOString().slice(0, 16).replace('T', ' ');
}

function toSummary(work: NativeWork): WorkItemSummary {
  return {
    ref: { work_ref_kind: 'native', work_ref_key: work.work_id },
    title: work.title,
    status: work.status,
    descriptionPreview: work.description ?? null,
    projectId: work.project_id ?? null,
    updatedAt: formatUnixSeconds(work.updated_at),
  };
}

function toDetail(work: NativeWork): WorkItemDetail {
  return {
    ...toSummary(work),
    description: work.description ?? null,
    createdAt: formatUnixSeconds(work.created_at),
  };
}

async function listNativeWorks(
  api: typeof workApi,
  ctx: WorkAdapterContext,
): Promise<WorkSourceListResult> {
  try {
    const status =
      ctx.statusFilter && ctx.statusFilter !== 'all'
        ? (ctx.statusFilter as NativeWorkStatus)
        : undefined;
    const response = await api.listWorks({ status });
    if (response.error) {
      return { kind: 'error', error: { code: 'unavailable', message: response.error } };
    }
    return { kind: 'ok', items: response.works.map(toSummary) };
  } catch (failure) {
    return {
      kind: 'error',
      error: {
        code: 'network_unavailable',
        message: failure instanceof Error ? failure.message : 'Works could not be loaded',
      },
    };
  }
}

async function getNativeWork(api: typeof workApi, ref: WorkRef): Promise<WorkSourceDetailResult> {
  try {
    const response = await api.getWork(ref.work_ref_key);
    if (!response.success || !response.work) {
      return {
        kind: 'error',
        error: {
          code: response.error_kind ?? 'not_found',
          message: response.error ?? 'Work not found',
        },
      };
    }
    return { kind: 'ok', item: toDetail(response.work) };
  } catch (failure) {
    return {
      kind: 'error',
      error: {
        code: 'network_unavailable',
        message: failure instanceof Error ? failure.message : 'Work could not be loaded',
      },
    };
  }
}

async function createNativeWork(
  api: typeof workApi,
  draft: WorkNativeDraft,
): Promise<WorkMutationResult> {
  try {
    const response = await api.createWork({
      title: draft.title,
      description: draft.description ?? null,
      status: draft.status,
      project_id: draft.project_id ?? null,
    });
    if (!response.success || !response.work) {
      return {
        success: false,
        error: response.error ?? 'Work could not be created',
        errorKind: response.error_kind ?? 'invalid',
      };
    }
    return { success: true, item: toDetail(response.work) };
  } catch (failure) {
    return {
      success: false,
      error: failure instanceof Error ? failure.message : 'Work could not be created',
      errorKind: 'unavailable',
    };
  }
}

async function updateNativeWork(
  api: typeof workApi,
  workId: string,
  draft: WorkNativeDraft,
): Promise<WorkMutationResult> {
  try {
    const response = await api.updateWork({
      work_id: workId,
      title: draft.title,
      description: draft.description ?? null,
      status: draft.status,
      project_id: draft.project_id ?? null,
    });
    if (!response.success || !response.work) {
      return {
        success: false,
        error: response.error ?? 'Work could not be saved',
        errorKind: response.error_kind ?? 'invalid',
      };
    }
    return { success: true, item: toDetail(response.work) };
  } catch (failure) {
    return {
      success: false,
      error: failure instanceof Error ? failure.message : 'Work could not be saved',
      errorKind: 'unavailable',
    };
  }
}

async function deleteNativeWork(api: typeof workApi, workId: string): Promise<WorkMutationResult> {
  try {
    const response = await api.deleteWork(workId);
    if (!response.success) {
      return {
        success: false,
        error: response.error ?? 'Work could not be deleted',
        errorKind: response.error_kind ?? 'unavailable',
      };
    }
    return { success: true, deletedBindingsCount: response.deleted_bindings_count };
  } catch (failure) {
    return {
      success: false,
      error: failure instanceof Error ? failure.message : 'Work could not be deleted',
      errorKind: 'unavailable',
    };
  }
}

export function createNativeWorkAdapter(api: typeof workApi = workApi): WorkSourceAdapter {
  return {
    kind: 'native',
    label: 'Nession',
    capabilities: {
      canCreate: true,
      canEdit: true,
      canChangeStatus: true,
      canDelete: true,
      canRefresh: true,
      isExternal: false,
    },
    formatKey: formatWorkRef,
    formatShortLabel: formatWorkRefShortLabel,
    list: (ctx) => listNativeWorks(api, ctx),
    get: (ref) => getNativeWork(api, ref),
    create: (draft) => createNativeWork(api, draft),
    update: (workId, draft) => updateNativeWork(api, workId, draft),
    delete: (workId) => deleteNativeWork(api, workId),
  };
}
