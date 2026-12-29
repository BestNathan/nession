import { ProtocolDirectory } from '@/platform/protocol';
import type { PluginSurface, SocketMessage } from '@/platform/socket/types';
import {
  WIRE as CREATE_WIRE,
  type WorkerCreatePayload,
  type WorkerDefinition,
} from '@/generated/protocol/core/server-worker-create/v1';
import {
  WIRE as DELETE_WIRE,
  type WorkerDeletePayload,
} from '@/generated/protocol/core/server-worker-delete/v1';
import { WIRE as GET_WIRE } from '@/generated/protocol/core/server-worker-get/v1';
import { WIRE as LIST_WIRE } from '@/generated/protocol/core/server-worker-list/v1';
import {
  WIRE as RUN_WIRE,
  type WorkerRunPayload,
} from '@/generated/protocol/core/server-worker-run/v1';
import {
  WIRE as UPDATE_WIRE,
  type WorkerUpdatePayload,
} from '@/generated/protocol/core/server-worker-update/v1';
import { FIXTURE_AGENTS } from './fixtureData';

interface FixtureWorkerState {
  workers: WorkerDefinition[];
  seq: number;
}

function seedWorkers(): WorkerDefinition[] {
  const firstAgent = FIXTURE_AGENTS[0]?.agent_id ?? 'agent-alpha';
  return [
    {
      worker_id: 'worker-pr-review',
      name: 'PR Reviewer',
      description: 'Read-only code review template inheriting Project ENV.',
      revision: 3,
      target: {
        kind: 'project',
        project_id: 'project-123e4567-e89b-42d3-a456-426614174000',
      },
      env_selection: { kind: 'inherit_project' },
      permission_scope: 'read_only',
      provider_id: 'claude-code',
      launch_mode: 'managed_acp',
      base_prompt: 'Review the target work carefully:\n\n{{work}}\n\nVerify invariants and tests.',
      cleanup_policy: 'reclaim_on_success',
      default_timeout_seconds: 900,
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_000,
    },
    {
      worker_id: 'worker-direct-ops',
      name: 'Direct Ops Runner',
      description: 'Project-optional Direct target with explicit ENV profile.',
      revision: 1,
      target: {
        kind: 'direct',
        agent_id: firstAgent,
        working_dir: '/srv/ops',
      },
      env_selection: {
        kind: 'replace',
        env_files: ['codex-default.env'],
      },
      permission_scope: 'workspace_write',
      provider_id: 'codex',
      launch_mode: 'interactive_tui',
      base_prompt: 'Inspect the operational directory and report findings.',
      cleanup_policy: 'retain_always',
      default_timeout_seconds: 600,
      created_at_ms: 1_700_000_100_000,
      updated_at_ms: 1_700_000_100_000,
    },
  ];
}

function handleCreate(state: FixtureWorkerState, body: WorkerCreatePayload): unknown {
  state.seq += 1;
  const now = Date.now();
  const worker: WorkerDefinition = {
    worker_id: `worker-fixture-${state.seq}`,
    name: body.name,
    description: body.description ?? '',
    revision: 1,
    target: body.target,
    env_selection: body.env_selection,
    ...(body.sandbox_profile ? { sandbox_profile: body.sandbox_profile } : {}),
    permission_scope: body.permission_scope ?? 'read_only',
    provider_id: body.provider_id,
    launch_mode: body.launch_mode ?? 'managed_acp',
    base_prompt: body.base_prompt,
    cleanup_policy: body.cleanup_policy ?? 'reclaim_on_success',
    default_timeout_seconds: body.default_timeout_seconds ?? 900,
    created_at_ms: now,
    updated_at_ms: now,
  };
  state.workers.unshift(worker);
  return { success: true, worker };
}

function handleUpdate(state: FixtureWorkerState, body: WorkerUpdatePayload): unknown {
  const idx = state.workers.findIndex((w) => w.worker_id === body.worker_id);
  if (idx < 0) {
    return { success: false, error: 'Worker not found', error_kind: 'not_found' };
  }
  const prev = state.workers[idx];
  if (prev.revision !== body.expected_revision) {
    return {
      success: false,
      current_revision: prev.revision,
      error: 'Revision conflict',
      error_kind: 'revision_conflict',
    };
  }
  const next: WorkerDefinition = {
    ...prev,
    name: body.name,
    description: body.description ?? '',
    revision: prev.revision + 1,
    target: body.target,
    env_selection: body.env_selection,
    sandbox_profile: body.sandbox_profile,
    permission_scope: body.permission_scope,
    provider_id: body.provider_id,
    launch_mode: body.launch_mode,
    base_prompt: body.base_prompt,
    cleanup_policy: body.cleanup_policy,
    default_timeout_seconds: body.default_timeout_seconds,
    updated_at_ms: Date.now(),
  };
  state.workers[idx] = next;
  return { success: true, worker: next };
}

function handleDelete(state: FixtureWorkerState, body: WorkerDeletePayload): unknown {
  const idx = state.workers.findIndex((w) => w.worker_id === body.worker_id);
  if (idx < 0) {
    return { success: false, error: 'Worker not found', error_kind: 'not_found' };
  }
  state.workers.splice(idx, 1);
  return { success: true, worker_id: body.worker_id };
}

function handleRun(state: FixtureWorkerState, body: WorkerRunPayload): unknown {
  const worker = state.workers.find((w) => w.worker_id === body.worker_id);
  if (!worker) {
    return {
      success: false,
      provider_entered: false,
      prompt_submitted: false,
      error: 'Worker not found',
      error_kind: 'not_found',
    };
  }
  const agentId =
    worker.target.kind === 'direct'
      ? worker.target.agent_id
      : (worker.target.agent_id ?? FIXTURE_AGENTS[0]?.agent_id ?? 'agent-alpha');
  const sessionName = `wrk-fixture-${++state.seq}`;
  const sessionId = `${agentId}:${sessionName}`;
  return {
    success: true,
    session_id: sessionId,
    agent_id: agentId,
    session_name: sessionName,
    instance_id: `inst-fixture-${state.seq}`,
    provenance: {
      origin: 'worker',
      worker_id: worker.worker_id,
      worker_revision: worker.revision,
      ...(body.work_ref ? { work_ref: body.work_ref } : {}),
    },
    ...(body.work_ref
      ? {
          work_binding: {
            binding_id: `wb-fixture-${state.seq}`,
            work_ref: body.work_ref,
            agent_id: agentId,
            session_id: sessionId,
            instance_id: `inst-fixture-${state.seq}`,
            relation_state: 'active',
            bound_at: Math.floor(Date.now() / 1000),
          },
        }
      : {}),
    provider_entered: true,
    prompt_submitted: true,
    submission_receipt: `rcpt-fixture-${state.seq}`,
  };
}

function handleFixtureRequest(state: FixtureWorkerState, type: string, payload: unknown): unknown {
  const data = (payload ?? {}) as Record<string, unknown>;
  if (type === LIST_WIRE) {
    return { workers: [...state.workers] };
  }
  if (type === GET_WIRE) {
    const worker = state.workers.find((w) => w.worker_id === data.worker_id) ?? null;
    return worker
      ? { success: true, worker }
      : { success: false, error: 'Worker not found', error_kind: 'not_found' };
  }
  if (type === CREATE_WIRE) {
    return handleCreate(state, data as unknown as WorkerCreatePayload);
  }
  if (type === UPDATE_WIRE) {
    return handleUpdate(state, data as unknown as WorkerUpdatePayload);
  }
  if (type === DELETE_WIRE) {
    return handleDelete(state, data as unknown as WorkerDeletePayload);
  }
  if (type === RUN_WIRE) {
    return handleRun(state, data as unknown as WorkerRunPayload);
  }
  throw new Error(`Unexpected fixture worker request: ${type}`);
}

/** Deterministic transport stub for `#/fixture/workspace?capability=workers` and `#/fixture/app`. */
export function fixtureWorkersSurface(search: string): PluginSurface {
  const scenario = new URLSearchParams(search).get('workers');
  const state: FixtureWorkerState = {
    workers: scenario === 'empty' ? [] : seedWorkers(),
    seq: 10,
  };
  return {
    connectionState: 'connected',
    protocols: new ProtocolDirectory(),
    send: () => undefined,
    request: async <T = SocketMessage>(type: string, payload?: unknown): Promise<T> =>
      handleFixtureRequest(state, type, payload) as T,
    subscribe: () => () => {},
    onBinary: () => () => {},
    waitForConnection: async () => {},
    onConnectionStateChange: () => () => {},
  };
}
