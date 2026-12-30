import {
  WIRE as ASSIGNMENTS_WIRE,
  type TimerAssignment,
  type TimerAssignmentsResponsePayload,
} from '@/generated/protocol/core/server-timer-assignments/v1';
import {
  WIRE as CANCEL_RUN_WIRE,
  type TimerCancelRunResponsePayload,
} from '@/generated/protocol/core/server-timer-cancel-run/v1';
import {
  WIRE as CREATE_WIRE,
  type SessionCleanupPolicy,
  type SessionExecutorConfig,
  type SessionExecutorMode,
  type SessionPermissionScope,
  type SessionSubmitExecutionConfig,
  type TimerCreatePayload,
  type TimerDefinition,
  type TimerDeploymentStatus,
  type TimerErrorKind,
  type TimerExecutionPolicy,
  type TimerExecutorBinding,
  type TimerMutationResponsePayload,
  type TimerOwner,
  type TimerPlacementPolicy,
  type TimerRunRecord,
  type TimerRunStatus,
  type TimerSchedule,
  type TimerSessionCleanupStatus,
  type WorkerCleanupPolicy,
  type WorkerExecutionConfig,
  type WorkerLaunchMode,
  type WorkerPermissionScope,
  type WorkerProviderId,
  type WorkerVersionMode,
  type WorkerWorkRef,
  type WorkerWorkRefKind,
} from '@/generated/protocol/core/server-timer-create/v1';
import {
  WIRE as DELETE_WIRE,
  type TimerDeleteResponsePayload,
} from '@/generated/protocol/core/server-timer-delete/v1';
import {
  WIRE as GET_WIRE,
  type TimerGetResponsePayload,
} from '@/generated/protocol/core/server-timer-get/v1';
import {
  WIRE as KEEP_SESSION_WIRE,
  type TimerKeepSessionResponsePayload,
} from '@/generated/protocol/core/server-timer-keep-session/v1';
import {
  WIRE as LIST_WIRE,
  type TimerListPayload,
  type TimerListResponsePayload,
  type TimerSummary,
} from '@/generated/protocol/core/server-timer-list/v1';
import { WIRE as PAUSE_WIRE } from '@/generated/protocol/core/server-timer-pause/v1';
import { WIRE as RESUME_WIRE } from '@/generated/protocol/core/server-timer-resume/v1';
import {
  WIRE as RUNS_WIRE,
  type TimerRunsListResponsePayload,
} from '@/generated/protocol/core/server-timer-runs/v1';
import {
  WIRE as RUN_LOG_WIRE,
  type TimerRunLogChunk,
  type TimerRunLogPayload,
  type TimerRunLogResponsePayload,
} from '@/generated/protocol/core/server-timer-run-log/v1';
import {
  WIRE as RUN_TIMELINE_WIRE,
  type TimerRunEvent,
  type TimerRunEventLevel,
  type TimerRunEventMetadataEntry,
  type TimerRunEventStage,
  type TimerRunObservabilityUnavailableReason,
  type TimerRunTimelineResponsePayload,
} from '@/generated/protocol/core/server-timer-run-timeline/v1';
import {
  WIRE as TRIGGER_WIRE,
  type TimerTriggerNowResponsePayload,
} from '@/generated/protocol/core/server-timer-trigger/v1';
import {
  WIRE as UPDATE_WIRE,
  type TimerUpdatePayload,
} from '@/generated/protocol/core/server-timer-update/v1';
import {
  WIRE as WORKER_LIST_WIRE,
  type WorkerDefinition,
  type WorkerListResponsePayload,
} from '@/generated/protocol/core/server-worker-list/v1';
import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

export const TIMERS_CHANGED_WIRE = 'server.timers.changed';

export type {
  SessionCleanupPolicy,
  SessionExecutorConfig,
  SessionExecutorMode,
  SessionPermissionScope,
  SessionSubmitExecutionConfig,
  TimerAssignment,
  TimerAssignmentsResponsePayload,
  TimerCancelRunResponsePayload,
  TimerCreatePayload,
  TimerDefinition,
  TimerDeleteResponsePayload,
  TimerDeploymentStatus,
  TimerErrorKind,
  TimerExecutionPolicy,
  TimerExecutorBinding,
  TimerGetResponsePayload,
  TimerKeepSessionResponsePayload,
  TimerListPayload,
  TimerListResponsePayload,
  TimerMutationResponsePayload,
  TimerOwner,
  TimerPlacementPolicy,
  TimerRunEvent,
  TimerRunEventLevel,
  TimerRunEventMetadataEntry,
  TimerRunEventStage,
  TimerRunLogChunk,
  TimerRunLogPayload,
  TimerRunLogResponsePayload,
  TimerRunObservabilityUnavailableReason,
  TimerRunRecord,
  TimerRunStatus,
  TimerRunTimelineResponsePayload,
  TimerRunsListResponsePayload,
  TimerSchedule,
  TimerSessionCleanupStatus,
  TimerSummary,
  TimerTriggerNowResponsePayload,
  TimerUpdatePayload,
  WorkerCleanupPolicy,
  WorkerDefinition,
  WorkerExecutionConfig,
  WorkerLaunchMode,
  WorkerListResponsePayload,
  WorkerPermissionScope,
  WorkerProviderId,
  WorkerVersionMode,
  WorkerWorkRef,
  WorkerWorkRefKind,
};

/**
 * Server-owned Timer definitions, assignments, run history, manual trigger,
 * cancel, atomic `keep_session` detach, and read-only Worker listing for
 * `worker_execution` binding (#3810 / #5675 / #5771).
 *
 * Transport plugin only — zero presence policy, sibling capability imports, or
 * UI concerns live here.
 */
export class TimerPlugin implements TransportPlugin {
  readonly name = 'timers';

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

  async list(payload: Partial<TimerListPayload> = {}): Promise<TimerListResponsePayload> {
    return this.requireConnection().request<TimerListResponsePayload>(LIST_WIRE, {
      include_deleted: false,
      ...payload,
    });
  }

  async listWorkers(): Promise<WorkerListResponsePayload> {
    return this.requireConnection().request<WorkerListResponsePayload>(WORKER_LIST_WIRE, {});
  }

  async get(timerId: string): Promise<TimerGetResponsePayload> {
    return this.requireConnection().request<TimerGetResponsePayload>(GET_WIRE, {
      timer_id: timerId,
    });
  }

  async create(payload: TimerCreatePayload): Promise<TimerMutationResponsePayload> {
    return this.requireConnection().request<TimerMutationResponsePayload>(CREATE_WIRE, payload);
  }

  async update(payload: TimerUpdatePayload): Promise<TimerMutationResponsePayload> {
    return this.requireConnection().request<TimerMutationResponsePayload>(UPDATE_WIRE, payload);
  }

  async pause(timerId: string, expectedRevision: number): Promise<TimerMutationResponsePayload> {
    return this.requireConnection().request<TimerMutationResponsePayload>(PAUSE_WIRE, {
      timer_id: timerId,
      expected_revision: expectedRevision,
    });
  }

  async resume(timerId: string, expectedRevision: number): Promise<TimerMutationResponsePayload> {
    return this.requireConnection().request<TimerMutationResponsePayload>(RESUME_WIRE, {
      timer_id: timerId,
      expected_revision: expectedRevision,
    });
  }

  async delete(timerId: string, expectedRevision: number): Promise<TimerDeleteResponsePayload> {
    return this.requireConnection().request<TimerDeleteResponsePayload>(DELETE_WIRE, {
      timer_id: timerId,
      expected_revision: expectedRevision,
    });
  }

  async assignments(params: {
    timerId?: string;
    agentId?: string;
  } = {}): Promise<TimerAssignmentsResponsePayload> {
    return this.requireConnection().request<TimerAssignmentsResponsePayload>(ASSIGNMENTS_WIRE, {
      ...(params.timerId ? { timer_id: params.timerId } : {}),
      ...(params.agentId ? { agent_id: params.agentId } : {}),
    });
  }

  async runs(timerId: string, limit = 50): Promise<TimerRunsListResponsePayload> {
    return this.requireConnection().request<TimerRunsListResponsePayload>(RUNS_WIRE, {
      timer_id: timerId,
      limit,
    });
  }

  async trigger(timerId: string, idempotencyKey: string): Promise<TimerTriggerNowResponsePayload> {
    return this.requireConnection().request<TimerTriggerNowResponsePayload>(TRIGGER_WIRE, {
      timer_id: timerId,
      idempotency_key: idempotencyKey,
    });
  }

  async cancelRun(timerId: string, runId: string): Promise<TimerCancelRunResponsePayload> {
    return this.requireConnection().request<TimerCancelRunResponsePayload>(CANCEL_RUN_WIRE, {
      timer_id: timerId,
      run_id: runId,
    });
  }

  async keepSession(timerId: string, runId: string): Promise<TimerKeepSessionResponsePayload> {
    return this.requireConnection().request<TimerKeepSessionResponsePayload>(KEEP_SESSION_WIRE, {
      timer_id: timerId,
      run_id: runId,
    });
  }

  async runTimeline(timerId: string, runId: string): Promise<TimerRunTimelineResponsePayload> {
    return this.requireConnection().request<TimerRunTimelineResponsePayload>(RUN_TIMELINE_WIRE, {
      timer_id: timerId,
      run_id: runId,
    });
  }

  async runLog(payload: TimerRunLogPayload): Promise<TimerRunLogResponsePayload> {
    return this.requireConnection().request<TimerRunLogResponsePayload>(RUN_LOG_WIRE, payload);
  }

  subscribeChanged(handler: (payload: unknown) => void): () => void {
    const conn = this.connection;
    if (!conn || typeof conn.subscribe !== 'function') {
      return () => {};
    }
    return conn.subscribe(TIMERS_CHANGED_WIRE, handler);
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('Timer transport is not connected');
    }
    return this.connection;
  }
}

export const timersApi = new TimerPlugin();
