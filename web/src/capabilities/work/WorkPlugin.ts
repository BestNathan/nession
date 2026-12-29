import {
  WIRE as WORK_LIST_WIRE,
  type NativeWork,
  type NativeWorkStatus,
  type WorkListPayload,
  type WorkListResponsePayload,
} from '@/generated/protocol/core/server-work-list/v1';
import {
  WIRE as WORK_GET_WIRE,
  type WorkGetResponsePayload,
} from '@/generated/protocol/core/server-work-get/v1';
import {
  WIRE as WORK_CREATE_WIRE,
  type WorkCreatePayload,
  type WorkCreateResponsePayload,
} from '@/generated/protocol/core/server-work-create/v1';
import {
  WIRE as WORK_UPDATE_WIRE,
  type WorkUpdatePayload,
  type WorkUpdateResponsePayload,
} from '@/generated/protocol/core/server-work-update/v1';
import {
  WIRE as WORK_DELETE_WIRE,
  type WorkDeleteResponsePayload,
} from '@/generated/protocol/core/server-work-delete/v1';
import {
  WIRE as WORK_BINDING_LIST_WIRE,
  type WorkBindingListPayload,
  type WorkBindingListResponsePayload,
  type WorkDispatchMeta,
  type WorkRefKind,
  type WorkRelationState,
  type WorkSessionBinding,
} from '@/generated/protocol/core/server-work-binding-list/v1';
import {
  WIRE as WORK_BINDING_CREATE_WIRE,
  type WorkBindingCreatePayload,
  type WorkBindingCreateResponsePayload,
} from '@/generated/protocol/core/server-work-binding-create/v1';
import {
  WIRE as WORK_BINDING_UPDATE_WIRE,
  type WorkBindingUpdatePayload,
  type WorkBindingUpdateResponsePayload,
} from '@/generated/protocol/core/server-work-binding-update/v1';
import {
  WIRE as WORK_BINDING_DELETE_WIRE,
  type WorkBindingDeleteResponsePayload,
} from '@/generated/protocol/core/server-work-binding-delete/v1';
import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

export type {
  NativeWork,
  NativeWorkStatus,
  WorkBindingCreatePayload,
  WorkBindingCreateResponsePayload,
  WorkBindingDeleteResponsePayload,
  WorkBindingListPayload,
  WorkBindingListResponsePayload,
  WorkBindingUpdatePayload,
  WorkBindingUpdateResponsePayload,
  WorkCreatePayload,
  WorkCreateResponsePayload,
  WorkDeleteResponsePayload,
  WorkDispatchMeta,
  WorkGetResponsePayload,
  WorkListPayload,
  WorkListResponsePayload,
  WorkRefKind,
  WorkRelationState,
  WorkSessionBinding,
  WorkUpdatePayload,
  WorkUpdateResponsePayload,
};

/**
 * Work V1 transport plugin (`server.work.*`, #2541).
 *
 * Pure-reference boundary: only communicates Native Works and M:N Session
 * bindings with the Server. External GitHub Issue reads stay on `githubApi`.
 */
export class WorkPlugin implements TransportPlugin {
  readonly name = 'work';

  private connection: PluginSurface | null = null;

  install(connection: PluginSurface): () => void {
    this.connection = connection;
    return () => {
      if (this.connection === connection) {
        this.connection = null;
      }
    };
  }

  async listWorks(filter: WorkListPayload = {}): Promise<WorkListResponsePayload> {
    return this.requireConnection().request<WorkListResponsePayload>(WORK_LIST_WIRE, {
      ...(filter.status ? { status: filter.status } : {}),
      ...(filter.project_id ? { project_id: filter.project_id } : {}),
    });
  }

  async getWork(workId: string): Promise<WorkGetResponsePayload> {
    return this.requireConnection().request<WorkGetResponsePayload>(WORK_GET_WIRE, {
      work_id: workId,
    });
  }

  async createWork(payload: WorkCreatePayload): Promise<WorkCreateResponsePayload> {
    return this.requireConnection().request<WorkCreateResponsePayload>(WORK_CREATE_WIRE, {
      title: payload.title,
      ...(payload.description !== undefined ? { description: payload.description } : {}),
      ...(payload.status !== undefined ? { status: payload.status } : {}),
      ...(payload.project_id !== undefined ? { project_id: payload.project_id } : {}),
    });
  }

  async updateWork(payload: WorkUpdatePayload): Promise<WorkUpdateResponsePayload> {
    return this.requireConnection().request<WorkUpdateResponsePayload>(WORK_UPDATE_WIRE, {
      work_id: payload.work_id,
      title: payload.title,
      ...(payload.description !== undefined ? { description: payload.description } : {}),
      status: payload.status,
      ...(payload.project_id !== undefined ? { project_id: payload.project_id } : {}),
    });
  }

  async deleteWork(workId: string): Promise<WorkDeleteResponsePayload> {
    return this.requireConnection().request<WorkDeleteResponsePayload>(WORK_DELETE_WIRE, {
      work_id: workId,
    });
  }

  async listBindings(filter: WorkBindingListPayload = {}): Promise<WorkBindingListResponsePayload> {
    return this.requireConnection().request<WorkBindingListResponsePayload>(WORK_BINDING_LIST_WIRE, {
      ...(filter.work_ref_kind ? { work_ref_kind: filter.work_ref_kind } : {}),
      ...(filter.work_ref_key ? { work_ref_key: filter.work_ref_key } : {}),
      ...(filter.agent_id ? { agent_id: filter.agent_id } : {}),
      ...(filter.session_id ? { session_id: filter.session_id } : {}),
      ...(filter.instance_id ? { instance_id: filter.instance_id } : {}),
      ...(filter.relation_state ? { relation_state: filter.relation_state } : {}),
    });
  }

  async createBinding(payload: WorkBindingCreatePayload): Promise<WorkBindingCreateResponsePayload> {
    return this.requireConnection().request<WorkBindingCreateResponsePayload>(WORK_BINDING_CREATE_WIRE, {
      work_ref_kind: payload.work_ref_kind,
      work_ref_key: payload.work_ref_key,
      agent_id: payload.agent_id,
      session_id: payload.session_id,
      instance_id: payload.instance_id,
      ...(payload.relation_state !== undefined ? { relation_state: payload.relation_state } : {}),
      ...(payload.sort_order !== undefined ? { sort_order: payload.sort_order } : {}),
      ...(payload.dispatch_meta !== undefined ? { dispatch_meta: payload.dispatch_meta } : {}),
    });
  }

  async updateBinding(payload: WorkBindingUpdatePayload): Promise<WorkBindingUpdateResponsePayload> {
    return this.requireConnection().request<WorkBindingUpdateResponsePayload>(WORK_BINDING_UPDATE_WIRE, {
      binding_id: payload.binding_id,
      relation_state: payload.relation_state,
      ...(payload.sort_order !== undefined ? { sort_order: payload.sort_order } : {}),
      ...(payload.dispatch_meta !== undefined ? { dispatch_meta: payload.dispatch_meta } : {}),
    });
  }

  async deleteBinding(bindingId: string): Promise<WorkBindingDeleteResponsePayload> {
    return this.requireConnection().request<WorkBindingDeleteResponsePayload>(WORK_BINDING_DELETE_WIRE, {
      binding_id: bindingId,
    });
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('Work capability is not connected');
    }
    return this.connection;
  }
}

export const workApi = new WorkPlugin();
