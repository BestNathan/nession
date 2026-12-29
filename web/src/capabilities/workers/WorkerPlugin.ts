import {
  WIRE as CREATE_WIRE,
  type WorkerCleanupPolicy,
  type WorkerCreatePayload,
  type WorkerDefinition,
  type WorkerEnvSelection,
  type WorkerErrorKind,
  type WorkerLaunchMode,
  type WorkerMutationResponsePayload,
  type WorkerPermissionScope,
  type WorkerProviderId,
  type WorkerTarget,
  type WorkerWorkRef,
  type WorkerWorkRefKind,
} from '@/generated/protocol/core/server-worker-create/v1';
import {
  WIRE as DELETE_WIRE,
  type WorkerDeletePayload,
  type WorkerDeleteResponsePayload,
} from '@/generated/protocol/core/server-worker-delete/v1';
import {
  WIRE as GET_WIRE,
  type WorkerGetResponsePayload,
} from '@/generated/protocol/core/server-worker-get/v1';
import {
  WIRE as LIST_WIRE,
  type WorkerListPayload,
  type WorkerListResponsePayload,
} from '@/generated/protocol/core/server-worker-list/v1';
import {
  WIRE as RUN_WIRE,
  type SessionWorkerProvenance,
  type WorkerRunPayload,
  type WorkerRunResponsePayload,
  type WorkerWorkSessionBindingReceipt,
} from '@/generated/protocol/core/server-worker-run/v1';
import {
  WIRE as UPDATE_WIRE,
  type WorkerUpdatePayload,
} from '@/generated/protocol/core/server-worker-update/v1';
import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

export const WORKERS_CHANGED_WIRE = 'server.workers.changed';

export type {
  SessionWorkerProvenance,
  WorkerCleanupPolicy,
  WorkerCreatePayload,
  WorkerDefinition,
  WorkerDeletePayload,
  WorkerDeleteResponsePayload,
  WorkerEnvSelection,
  WorkerErrorKind,
  WorkerGetResponsePayload,
  WorkerLaunchMode,
  WorkerListPayload,
  WorkerListResponsePayload,
  WorkerMutationResponsePayload,
  WorkerPermissionScope,
  WorkerProviderId,
  WorkerRunPayload,
  WorkerRunResponsePayload,
  WorkerTarget,
  WorkerUpdatePayload,
  WorkerWorkRef,
  WorkerWorkRefKind,
  WorkerWorkSessionBindingReceipt,
};

/**
 * Server-owned reusable Worker V1 configuration templates (#5770).
 *
 * Transport plugin only — zero presence policy or UI concerns live here.
 */
export class WorkerPlugin implements TransportPlugin {
  readonly name = 'workers';

  private connection: PluginSurface | null = null;
  private generation = 0;

  install(connection: PluginSurface): () => void {
    const generation = ++this.generation;
    this.connection = connection;
    return () => {
      if (this.generation === generation && this.connection === connection) {
        this.connection = null;
      }
    };
  }

  async list(payload: WorkerListPayload = {}): Promise<WorkerListResponsePayload> {
    return this.requireConnection().request<WorkerListResponsePayload>(LIST_WIRE, payload);
  }

  async get(workerId: string): Promise<WorkerGetResponsePayload> {
    return this.requireConnection().request<WorkerGetResponsePayload>(GET_WIRE, {
      worker_id: workerId,
    });
  }

  async create(payload: WorkerCreatePayload): Promise<WorkerMutationResponsePayload> {
    return this.requireConnection().request<WorkerMutationResponsePayload>(CREATE_WIRE, payload);
  }

  async update(payload: WorkerUpdatePayload): Promise<WorkerMutationResponsePayload> {
    return this.requireConnection().request<WorkerMutationResponsePayload>(UPDATE_WIRE, payload);
  }

  async delete(workerId: string, expectedRevision: number): Promise<WorkerDeleteResponsePayload> {
    return this.requireConnection().request<WorkerDeleteResponsePayload>(DELETE_WIRE, {
      worker_id: workerId,
      expected_revision: expectedRevision,
    });
  }

  async run(payload: WorkerRunPayload): Promise<WorkerRunResponsePayload> {
    return this.requireConnection().request<WorkerRunResponsePayload>(RUN_WIRE, payload);
  }

  subscribeChanged(handler: (payload: unknown) => void): () => void {
    const conn = this.connection;
    if (!conn || typeof conn.subscribe !== 'function') {
      return () => {};
    }
    return conn.subscribe(WORKERS_CHANGED_WIRE, handler);
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('Worker transport is not connected');
    }
    return this.connection;
  }
}

export const workersApi = new WorkerPlugin();
