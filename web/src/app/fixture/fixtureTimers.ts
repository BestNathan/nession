import { ProtocolDirectory } from '@/platform/protocol';
import type { PluginSurface, SocketMessage } from '@/platform/socket/types';
import { WIRE as ASSIGNMENTS_WIRE } from '@/generated/protocol/core/server-timer-assignments/v1';
import { WIRE as CANCEL_RUN_WIRE } from '@/generated/protocol/core/server-timer-cancel-run/v1';
import {
  WIRE as CREATE_WIRE,
  type TimerCreatePayload,
  type TimerRunRecord,
} from '@/generated/protocol/core/server-timer-create/v1';
import { WIRE as DELETE_WIRE } from '@/generated/protocol/core/server-timer-delete/v1';
import { WIRE as GET_WIRE } from '@/generated/protocol/core/server-timer-get/v1';
import { WIRE as KEEP_SESSION_WIRE } from '@/generated/protocol/core/server-timer-keep-session/v1';
import {
  WIRE as LIST_WIRE,
  type TimerSummary,
} from '@/generated/protocol/core/server-timer-list/v1';
import { WIRE as PAUSE_WIRE } from '@/generated/protocol/core/server-timer-pause/v1';
import { WIRE as RESUME_WIRE } from '@/generated/protocol/core/server-timer-resume/v1';
import { WIRE as RUNS_WIRE } from '@/generated/protocol/core/server-timer-runs/v1';
import { WIRE as RUN_LOG_WIRE } from '@/generated/protocol/core/server-timer-run-log/v1';
import {
  WIRE as RUN_TIMELINE_WIRE,
  type TimerRunEvent,
} from '@/generated/protocol/core/server-timer-run-timeline/v1';
import { WIRE as TRIGGER_WIRE } from '@/generated/protocol/core/server-timer-trigger/v1';
import {
  WIRE as UPDATE_WIRE,
  type TimerUpdatePayload,
} from '@/generated/protocol/core/server-timer-update/v1';
import {
  WIRE as WORKER_LIST_WIRE,
  type WorkerDefinition,
} from '@/generated/protocol/core/server-worker-list/v1';
import { FIXTURE_AGENTS } from './fixtureData';

interface FixtureRunLogLine {
  offset: number;
  ts: string;
  stage: string;
  level: 'info' | 'warn' | 'error';
  message: string;
  text: string;
}

interface FixtureTimerState {
  timers: TimerSummary[];
  workers: WorkerDefinition[];
  runs: Record<string, TimerRunRecord[]>;
  timelines: Record<string, { events: TimerRunEvent[]; truncated: boolean; quiet_terminal_count?: number; pruned?: boolean }>;
  logs: Record<string, { lines: FixtureRunLogLine[]; truncated: boolean; pruned?: boolean }>;
  forceConflict: boolean;
  seq: number;
}

function fixtureOfflineAgentId(): string {
  return FIXTURE_AGENTS.find((a) => a.status === 'offline')?.agent_id ?? 'sg-prod';
}

function seedWorkers(): WorkerDefinition[] {
  const onlineAgent = FIXTURE_AGENTS[0]?.agent_id ?? 'agent-alpha';
  const offlineAgent = fixtureOfflineAgentId();
  return [
    {
      worker_id: 'worker-audit',
      name: 'Repo Health Auditor',
      description: 'Read-only repository health and CI audit Worker.',
      revision: 3,
      target: { kind: 'project', project_id: 'nession', agent_id: onlineAgent, path: '/srv/nession' },
      env_selection: { kind: 'replace', env_files: ['audit.env'] },
      sandbox_profile: 'read_only',
      permission_scope: 'read_only',
      provider_id: 'codex',
      launch_mode: 'managed_acp',
      base_prompt: 'Inspect build/test health and summarize blockers.\n\n{{work}}',
      cleanup_policy: 'reclaim_on_success',
      default_timeout_seconds: 600,
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_000,
    },
    {
      worker_id: 'worker-offline-check',
      name: 'Offline Diagnostics Worker',
      description: 'Pinned Worker template for disconnected Agent execution.',
      revision: 2,
      target: { kind: 'direct', agent_id: offlineAgent, working_dir: '/srv/diag' },
      env_selection: { kind: 'replace', env_files: [] },
      sandbox_profile: 'read_only',
      permission_scope: 'read_only',
      provider_id: 'claude-code',
      launch_mode: 'interactive_tui',
      base_prompt: 'Collect local health diagnostics.',
      cleanup_policy: 'retain_always',
      default_timeout_seconds: 300,
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_000,
    },
  ];
}

function seedWorkerTimers(onlineAgent: string, offlineAgent: string): TimerSummary[] {
  return [
    {
      timer: {
        timer_id: 'timer-01',
        owner: { kind: 'project', project_id: 'nession' },
        name: 'Daily repo audit',
        description: 'Follow latest Worker revision and auto-reclaim on success.',
        schedule: { kind: 'cron', expression: '0 9 * * *', timezone: 'Asia/Shanghai' },
        executor: {
          executor_type: 'worker_execution',
          executor_version: 1,
          config_revision: 1,
          config: {
            worker_id: 'worker-audit',
            version_mode: 'follow_latest',
            pinned_revision: null,
            work_ref: { kind: 'github_issue', ref_key: 'BestNathan/nession#5771' },
            extra_prompt: 'Focus on timer lifecycle invariants.',
            cleanup_policy_override: null,
          },
        },
        placement_policy: { kind: 'project_location_affinity', project_id: 'nession', agent_id: onlineAgent, path: '/srv/nession' },
        execution_policy: {
          connectivity_mode: { kind: 'offline_allowed', lease_ttl_seconds: 3600 },
          overlap: { kind: 'queue', max_depth: 4 },
          timeout_seconds: 600,
          max_retries: 0,
          missed_slot: 'skip',
          missing_target: 'block',
        },
        enabled: true,
        revision: 3,
        created_at_ms: 1_700_000_000_000,
        updated_at_ms: 1_700_000_000_000,
      },
      assignment: {
        timer_id: 'timer-01',
        agent_id: onlineAgent,
        epoch: 1,
        desired_revision: 3,
        applied_revision: 3,
        deployment_status: 'ready',
        provider_kind: 'systemd',
        next_due_at_ms: 1_735_092_000_000,
        materialized_worker_id: 'worker-audit',
        materialized_worker_revision: 3,
        materialized_working_dir: '/srv/nession',
        materialized_provider_id: 'codex',
        materialized_launch_mode: 'managed_acp',
        materialized_cleanup_policy: 'reclaim_on_success',
        materialized_env_files: ['audit.env'],
        updated_at_ms: 1_700_000_000_000,
      },
    },
    {
      timer: {
        timer_id: 'timer-02',
        owner: { kind: 'user', owner_id: 'owner' },
        name: 'Pinned offline check',
        description: 'Pinned to worker-offline-check@r2 for offline execution.',
        schedule: { kind: 'interval', every_seconds: 3600, start_at_ms: null },
        executor: {
          executor_type: 'worker_execution',
          executor_version: 1,
          config_revision: 1,
          config: {
            worker_id: 'worker-offline-check',
            version_mode: 'pinned',
            pinned_revision: 2,
            work_ref: null,
            extra_prompt: null,
            cleanup_policy_override: null,
          },
        },
        placement_policy: { kind: 'agent', agent_id: offlineAgent },
        execution_policy: {
          connectivity_mode: { kind: 'offline_allowed', lease_ttl_seconds: 7200 },
          overlap: { kind: 'skip' },
          timeout_seconds: 300,
          max_retries: 0,
          missed_slot: 'bounded_catch_up',
          missing_target: 'block',
        },
        enabled: true,
        revision: 1,
        created_at_ms: 1_700_000_000_000,
        updated_at_ms: 1_700_000_000_000,
      },
      assignment: {
        timer_id: 'timer-02',
        agent_id: offlineAgent,
        epoch: 1,
        desired_revision: 1,
        applied_revision: null,
        deployment_status: 'pending',
        provider_kind: null,
        next_due_at_ms: null,
        materialized_worker_id: 'worker-offline-check',
        materialized_worker_revision: 2,
        materialized_working_dir: '/srv/diag',
        materialized_provider_id: 'claude-code',
        materialized_launch_mode: 'interactive_tui',
        materialized_cleanup_policy: 'retain_always',
        materialized_env_files: [],
        updated_at_ms: 1_700_000_000_000,
      },
    },
  ];
}

function seedSessionSubmitTimer(onlineAgent: string): TimerSummary {
  return {
    timer: {
      timer_id: 'timer-03',
      owner: { kind: 'project', project_id: 'nession' },
      name: 'Ping review session',
      description: 'Submit prompt to a pinned live Session (never auto-reclaimed).',
      schedule: { kind: 'once', run_at_ms: 1_735_200_000_000 },
      executor: {
        executor_type: 'session_submit_execution',
        executor_version: 1,
        config_revision: 1,
        config: {
          target_session: 'review',
          target_instance_id: 'inst-rev-01',
          provider_id: 'claude-code',
          expected_conversation_id: null,
          prompt: 'Check open review comments.',
          work_ref: { kind: 'github_issue', ref_key: 'BestNathan/nession#5771' },
        },
      },
      placement_policy: {
        kind: 'session_affinity',
        agent_id: onlineAgent,
        session_name: 'review',
        instance_id: 'inst-rev-01',
      },
      execution_policy: {
        connectivity_mode: { kind: 'online_required' },
        overlap: { kind: 'skip' },
        timeout_seconds: 180,
        max_retries: 0,
        missed_slot: 'skip',
        missing_target: 'block',
      },
      enabled: true,
      revision: 1,
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_000,
    },
    assignment: {
      timer_id: 'timer-03',
      agent_id: onlineAgent,
      epoch: 1,
      desired_revision: 1,
      applied_revision: 1,
      deployment_status: 'ready',
      provider_kind: 'launchd',
      next_due_at_ms: 1_735_200_000_000,
      updated_at_ms: 1_700_000_000_000,
    },
  };
}

function seedTimers(): TimerSummary[] {
  const onlineAgent = FIXTURE_AGENTS[0]?.agent_id ?? 'agent-alpha';
  const offlineAgent = fixtureOfflineAgentId();
  return [...seedWorkerTimers(onlineAgent, offlineAgent), seedSessionSubmitTimer(onlineAgent)];
}

function seedTimer01ActiveRuns(onlineAgent: string): TimerRunRecord[] {
  return [
    {
      run_id: 'run-9102',
      timer_id: 'timer-01',
      agent_id: onlineAgent,
      epoch: 1,
      desired_revision: 3,
      config_revision: 1,
      planned_slot_ms: 1_735_005_600_000,
      idempotency_key: 'slot:timer-01:1:1735005600000',
      trigger_source: 'native_scheduler',
      executor_type: 'worker_execution',
      executor_version: 1,
      status: 'running',
      attempt: 1,
      created_at_ms: 1_735_005_600_000,
      started_at_ms: 1_735_005_600_120,
      possible_external_side_effect: false,
      exactly_once_guaranteed: false,
      local_log_retained: true,
      updated_at_ms: 1_735_005_652_000,
      session_name: 'timer-run-9102',
      session_instance_id: 'inst-9102',
      runtime_instance_id: 'rt-9102',
      worker_id: 'worker-audit',
      worker_revision: 3,
      work_ref: 'github_issue:BestNathan/nession#5771',
      provider_id: 'codex',
      business_outcome: 'Waiting for #5581 session completion event…',
      cleanup_status: 'pending',
      keep_session: false,
    },
    {
      run_id: 'run-9103',
      timer_id: 'timer-01',
      agent_id: onlineAgent,
      epoch: 1,
      desired_revision: 3,
      config_revision: 1,
      planned_slot_ms: 1_735_009_200_000,
      idempotency_key: 'slot:timer-01:1:1735009200000',
      trigger_source: 'native_scheduler',
      executor_type: 'worker_execution',
      executor_version: 1,
      status: 'scheduled',
      attempt: 1,
      created_at_ms: 1_735_005_620_000,
      possible_external_side_effect: false,
      exactly_once_guaranteed: false,
      local_log_retained: false,
      updated_at_ms: 1_735_005_620_000,
      worker_id: 'worker-audit',
      worker_revision: 3,
      business_outcome: 'Queued behind active run-9102.',
      cleanup_status: 'pending',
      keep_session: false,
    },
  ];
}

function seedTimer01HistoryRuns(onlineAgent: string): TimerRunRecord[] {
  return [
    {
      run_id: 'run-9100',
      timer_id: 'timer-01',
      agent_id: onlineAgent,
      epoch: 1,
      desired_revision: 3,
      config_revision: 1,
      planned_slot_ms: 1_734_990_000_000,
      idempotency_key: 'slot:timer-01:1:1734990000000',
      trigger_source: 'native_scheduler',
      executor_type: 'worker_execution',
      executor_version: 1,
      status: 'completed',
      attempt: 1,
      created_at_ms: 1_734_990_000_000,
      started_at_ms: 1_734_990_000_090,
      finished_at_ms: 1_734_990_028_400,
      possible_external_side_effect: false,
      exactly_once_guaranteed: false,
      local_log_retained: true,
      updated_at_ms: 1_734_990_028_400,
      session_name: 'timer-run-9100',
      session_instance_id: 'inst-9100',
      runtime_instance_id: 'rt-9100',
      conversation_id: 'conv-9100',
      worker_id: 'worker-audit',
      worker_revision: 3,
      work_ref: 'github_issue:BestNathan/nession#5773',
      provider_id: 'claude-code',
      business_outcome: 'Audit finished cleanly; Session reclaimed.',
      cleanup_status: 'reclaimed',
      keep_session: false,
    },
    {
      run_id: 'run-9099',
      timer_id: 'timer-01',
      agent_id: onlineAgent,
      epoch: 1,
      desired_revision: 2,
      config_revision: 1,
      planned_slot_ms: 1_734_100_000_000,
      idempotency_key: 'slot:timer-01:1:1734100000000',
      trigger_source: 'native_scheduler',
      executor_type: 'worker_execution',
      executor_version: 1,
      status: 'completed',
      attempt: 1,
      created_at_ms: 1_734_100_000_000,
      started_at_ms: 1_734_100_000_100,
      finished_at_ms: 1_734_100_012_000,
      possible_external_side_effect: false,
      exactly_once_guaranteed: false,
      local_log_retained: false,
      updated_at_ms: 1_734_100_012_000,
      worker_id: 'worker-audit',
      worker_revision: 2,
      provider_id: 'codex',
      business_outcome: 'Older completed run whose local log was pruned.',
      cleanup_status: 'reclaimed',
      keep_session: false,
    },
    {
      run_id: 'run-8811',
      timer_id: 'timer-01',
      agent_id: onlineAgent,
      epoch: 1,
      desired_revision: 2,
      config_revision: 1,
      planned_slot_ms: 1_734_919_200_000,
      idempotency_key: 'slot:timer-01:1:1734919200000',
      trigger_source: 'native_scheduler',
      executor_type: 'worker_execution',
      executor_version: 1,
      status: 'unknown',
      attempt: 1,
      created_at_ms: 1_734_919_200_000,
      possible_external_side_effect: true,
      exactly_once_guaranteed: false,
      local_log_retained: true,
      updated_at_ms: 1_734_919_260_000,
      session_name: 'timer-run-8811',
      session_instance_id: 'inst-8811',
      runtime_instance_id: 'rt-8811',
      worker_id: 'worker-audit',
      worker_revision: 2,
      provider_id: 'codex',
      business_outcome: 'Lifecycle timeout reached with ambiguous stop receipt.',
      cleanup_status: 'retained',
      keep_session: false,
      attention_reason: 'Confirm turn state before re-running',
    },
  ];
}

function seedTimer01Runs(onlineAgent: string): TimerRunRecord[] {
  return [...seedTimer01ActiveRuns(onlineAgent), ...seedTimer01HistoryRuns(onlineAgent)];
}

function seedTimer02Runs(offlineAgent: string): TimerRunRecord[] {
  return [
    {
      run_id: 'run-8201',
      timer_id: 'timer-02',
      agent_id: offlineAgent,
      epoch: 1,
      desired_revision: 1,
      config_revision: 1,
      planned_slot_ms: 1_734_950_000_000,
      idempotency_key: 'slot:timer-02:1:1734950000000',
      trigger_source: 'native_scheduler',
      executor_type: 'worker_execution',
      executor_version: 1,
      status: 'failed',
      attempt: 1,
      created_at_ms: 1_734_950_000_000,
      started_at_ms: 1_734_950_000_090,
      finished_at_ms: 1_734_950_014_390,
      error_reason: [
        'provider enter refused: env profile claude-default.env missing required key',
        'worker=worker-offline-check@r2 cwd=/srv/diag',
        'session wk-diag-8201 retained for inspection (no token emitted)',
      ].join('\n'),
      possible_external_side_effect: false,
      exactly_once_guaranteed: false,
      local_log_retained: true,
      updated_at_ms: 1_734_950_014_390,
      session_name: 'wk-diag-8201',
      session_instance_id: 'inst-8201',
      worker_id: 'worker-offline-check',
      worker_revision: 2,
      provider_id: 'claude-code',
      cleanup_status: 'retained',
      keep_session: false,
    },
  ];
}

function seedRuns(): Record<string, TimerRunRecord[]> {
  const onlineAgent = FIXTURE_AGENTS[0]?.agent_id ?? 'agent-alpha';
  const offlineAgent = fixtureOfflineAgentId();
  return {
    'timer-01': seedTimer01Runs(onlineAgent),
    'timer-02': seedTimer02Runs(offlineAgent),
  };
}

function mkLogLines(items: Array<{ ts: string; stage: string; level: 'info' | 'warn' | 'error'; message: string }>): FixtureRunLogLine[] {
  let offset = 0;
  return items.map((item) => {
    const text = `[${item.ts}] [${item.stage}] [${item.level}] ${item.message}`;
    const line: FixtureRunLogLine = { offset, ...item, text };
    offset += text.length + 1;
    return line;
  });
}

function seedTimelines(): FixtureTimerState['timelines'] {
  return {
    'run-9100': {
      truncated: false,
      quiet_terminal_count: 3,
      events: [
        { seq: 1, ts_ms: 1_734_990_000_090, stage: 'trigger_received', level: 'info', summary: 'Triggered by native_scheduler (lag_ms=90ms)', metadata: [{ key: 'trigger_source', value: 'native_scheduler' }, { key: 'lag_ms', value: '90' }] },
        { seq: 2, ts_ms: 1_734_990_000_180, stage: 'policy_checked', level: 'info', summary: 'Epoch 1 valid · offline_allowed lease OK · overlap allowed', metadata: [{ key: 'epoch', value: '1' }, { key: 'overlap', value: 'allowed' }] },
        { seq: 3, ts_ms: 1_734_990_000_420, stage: 'prepared', level: 'info', summary: 'materialized worker-audit@r3 (claude-code)', metadata: [{ key: 'env_keys', value: '[ANTHROPIC_API_KEY,GITHUB_TOKEN]' }, { key: 'work_ref_status', value: 'present:github_issue:BestNathan/nession#5773' }] },
        { seq: 4, ts_ms: 1_734_990_001_900, stage: 'session_ready', level: 'info', summary: 'Session `timer-run-9100` verified and ready', metadata: [{ key: 'working_dir', value: '/srv/nession' }, { key: 'sandbox_profile', value: 'read_only' }] },
        { seq: 5, ts_ms: 1_734_990_002_600, stage: 'prompt_submitted', level: 'info', summary: 'Prompt submitted (receipt=turn-9100-a)', metadata: [{ key: 'submission_receipt', value: 'turn-9100-a' }, { key: 'conversation_id', value: 'conv-9100' }, { key: 'work_binding_status', value: 'bound' }] },
        { seq: 6, ts_ms: 1_734_990_018_000, stage: 'event_observed', level: 'warn', summary: 'Quiet terminal observed (collapsed count=3); never treated as completion', metadata: [{ key: 'quiet_terminal_collapsed', value: '3' }], quiet_terminal_count: 3 },
        { seq: 7, ts_ms: 1_734_990_027_800, stage: 'event_observed', level: 'info', summary: 'Execution completed (#5581): Audit finished cleanly', metadata: [{ key: 'transition', value: 'completed' }] },
        { seq: 8, ts_ms: 1_734_990_028_400, stage: 'finalized', level: 'info', summary: 'Finalized (completed) · cleanup: reclaimed', metadata: [{ key: 'cleanup', value: 'reclaimed' }] },
      ],
    },
    'run-9102': {
      truncated: false,
      quiet_terminal_count: 2,
      events: [
        { seq: 1, ts_ms: 1_735_005_600_120, stage: 'trigger_received', level: 'info', summary: 'Triggered by native_scheduler (lag_ms=120ms)', metadata: [{ key: 'trigger_source', value: 'native_scheduler' }] },
        { seq: 2, ts_ms: 1_735_005_600_260, stage: 'policy_checked', level: 'info', summary: 'Epoch 1 valid · offline_allowed lease OK · overlap allowed', metadata: [{ key: 'epoch', value: '1' }] },
        { seq: 3, ts_ms: 1_735_005_600_610, stage: 'prepared', level: 'info', summary: 'materialized worker-audit@r3 (codex)', metadata: [{ key: 'env_keys', value: '[OPENAI_API_KEY]' }] },
        { seq: 4, ts_ms: 1_735_005_602_000, stage: 'session_ready', level: 'info', summary: 'Session `timer-run-9102` verified and ready', metadata: [{ key: 'working_dir', value: '/srv/nession' }] },
        { seq: 5, ts_ms: 1_735_005_602_800, stage: 'prompt_submitted', level: 'info', summary: 'Prompt submitted (receipt=turn-9102-a)', metadata: [{ key: 'submission_receipt', value: 'turn-9102-a' }] },
        { seq: 6, ts_ms: 1_735_005_631_000, stage: 'event_observed', level: 'warn', summary: 'Quiet terminal observed (collapsed count=2); never treated as completion', metadata: [{ key: 'quiet_terminal_collapsed', value: '2' }], quiet_terminal_count: 2 },
      ],
    },
    'run-9099': { events: [], truncated: false, pruned: true },
  };
}

function seedLogs(): FixtureTimerState['logs'] {
  return {
    'run-9100': {
      truncated: false,
      lines: mkLogLines([
        { ts: '2026-12-30T01:00:00.090Z', stage: 'trigger_received', level: 'info', message: 'source=native_scheduler lag_ms=90ms' },
        { ts: '2026-12-30T01:00:00.420Z', stage: 'prepared', level: 'info', message: 'env_keys=[ANTHROPIC_API_KEY,GITHUB_TOKEN] token=[REDACTED]' },
        { ts: '2026-12-30T01:00:18.000Z', stage: 'event_observed', level: 'warn', message: 'Quiet terminal observed (count=3); keeping status=running' },
        { ts: '2026-12-30T01:00:25.100Z', stage: 'event_observed', level: 'error', message: 'Transient retry warning while checking remote ref (token=[REDACTED])' },
        { ts: '2026-12-30T01:00:28.400Z', stage: 'finalized', level: 'info', message: 'Finalized completed cleanup=reclaimed' },
      ]),
    },
    'run-9102': {
      truncated: false,
      lines: mkLogLines([
        { ts: '2026-12-30T02:00:00.120Z', stage: 'trigger_received', level: 'info', message: 'source=native_scheduler lag_ms=120ms' },
        { ts: '2026-12-30T02:00:00.610Z', stage: 'prepared', level: 'info', message: 'env_keys=[OPENAI_API_KEY] (values omitted)' },
        { ts: '2026-12-30T02:00:31.000Z', stage: 'event_observed', level: 'warn', message: 'Quiet terminal observed (count=2); keeping status=running' },
      ]),
    },
    'run-9099': { lines: [], truncated: false, pruned: true },
  };
}

function isRunAgentOnline(state: FixtureTimerState, timerId: string, runId: string): boolean {
  const run = (state.runs[timerId] ?? []).find((r) => r.run_id === runId);
  return FIXTURE_AGENTS.find((a) => a.agent_id === run?.agent_id)?.status === 'online';
}

function handleRunTimelineRead(state: FixtureTimerState, payload: Record<string, unknown>): unknown {
  const timerId = String(payload.timer_id ?? '');
  const runId = String(payload.run_id ?? '');
  if (!isRunAgentOnline(state, timerId, runId)) {
    return { success: true, available: false, unavailable_reason: 'agent_offline', events: [], truncated: false };
  }
  const tl = state.timelines[runId];
  if (!tl || tl.pruned) {
    return { success: true, available: false, unavailable_reason: 'pruned_locally', events: [], truncated: false };
  }
  return {
    success: true,
    available: true,
    events: [...tl.events],
    truncated: tl.truncated,
    quiet_terminal_count: tl.quiet_terminal_count ?? null,
  };
}

function selectFixtureLogLines(log: FixtureTimerState['logs'][string], runId: string, payload: Record<string, unknown>): FixtureRunLogLine[] {
  const cursor = typeof payload.cursor_offset === 'number' ? payload.cursor_offset : undefined;
  const tail = typeof payload.tail_lines === 'number' ? payload.tail_lines : undefined;
  if (cursor !== undefined && tail === undefined) {
    if (runId === 'run-9102' && log.lines.length < 4) {
      const prev = log.lines[log.lines.length - 1];
      const nextOff = prev ? prev.offset + prev.text.length + 1 : 0;
      const msg = 'Live tail tick observed (#5581 still running)';
      const ts = '2026-12-30T02:00:52.000Z';
      const line: FixtureRunLogLine = { offset: nextOff, ts, stage: 'event_observed', level: 'info', message: msg, text: `[${ts}] [event_observed] [info] ${msg}` };
      log.lines.push(line);
      return [line];
    }
    return log.lines.filter((l) => l.offset >= cursor);
  }
  if (cursor !== undefined && tail !== undefined) {
    return log.lines.filter((l) => l.offset < cursor).slice(-tail);
  }
  return tail !== undefined ? log.lines.slice(-tail) : [...log.lines];
}

function handleRunLogRead(state: FixtureTimerState, payload: Record<string, unknown>): unknown {
  const timerId = String(payload.timer_id ?? '');
  const runId = String(payload.run_id ?? '');
  if (!isRunAgentOnline(state, timerId, runId)) {
    return { success: true, available: false, unavailable_reason: 'agent_offline', chunks: [], next_offset: 0, has_more: false, truncated: false };
  }
  const log = state.logs[runId];
  if (!log || log.pruned) {
    return { success: true, available: false, unavailable_reason: 'pruned_locally', chunks: [], next_offset: 0, has_more: false, truncated: false };
  }
  const lines = selectFixtureLogLines(log, runId, payload);
  const last = log.lines[log.lines.length - 1];
  const endOff = last ? last.offset + last.text.length + 1 : 0;
  return {
    success: true,
    available: true,
    chunks: lines.map((l) => ({ offset: l.offset, text: l.text, ts: l.ts, stage: l.stage, level: l.level, message: l.message })),
    next_offset: endOff,
    has_more: lines.length > 0 && lines[0].offset > 0,
    truncated: log.truncated,
  };
}

function handleRead(state: FixtureTimerState, type: string, payload: Record<string, unknown>): unknown | undefined {
  if (type === LIST_WIRE) {
    return { timers: [...state.timers], error: null };
  }
  if (type === WORKER_LIST_WIRE) {
    return { workers: [...state.workers], error: null };
  }
  if (type === GET_WIRE) {
    const hit = state.timers.find((t) => t.timer.timer_id === String(payload.timer_id ?? ''));
    return { success: Boolean(hit), timer: hit?.timer ?? null, assignment: hit?.assignment ?? null };
  }
  if (type === ASSIGNMENTS_WIRE) {
    const agentFilter = typeof payload.agent_id === 'string' ? payload.agent_id : null;
    return {
      assignments: state.timers
        .map((t) => t.assignment)
        .filter((a): a is NonNullable<typeof a> => a !== null && a !== undefined && (!agentFilter || a.agent_id === agentFilter)),
    };
  }
  if (type === RUNS_WIRE) {
    return { success: true, runs: [...(state.runs[String(payload.timer_id ?? '')] ?? [])] };
  }
  if (type === RUN_TIMELINE_WIRE) {
    return handleRunTimelineRead(state, payload);
  }
  if (type === RUN_LOG_WIRE) {
    return handleRunLogRead(state, payload);
  }
  return undefined;
}

function handleCreate(state: FixtureTimerState, p: TimerCreatePayload): unknown {
  const id = p.timer_id ?? `timer-${++state.seq}`;
  const agentId = p.placement_policy.agent_id ?? FIXTURE_AGENTS[0]?.agent_id ?? 'agent-alpha';
  const isOnline = FIXTURE_AGENTS.find((a) => a.agent_id === agentId)?.status === 'online';
  const cfg = p.executor.config as Record<string, unknown>;
  const worker = typeof cfg?.worker_id === 'string' ? state.workers.find((w) => w.worker_id === cfg.worker_id) : undefined;
  const entry: TimerSummary = {
    timer: {
      timer_id: id,
      owner: p.owner,
      name: p.name,
      description: p.description ?? null,
      schedule: p.schedule,
      executor: p.executor,
      placement_policy: p.placement_policy,
      execution_policy: p.execution_policy,
      enabled: p.enabled,
      revision: 1,
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    },
    assignment: {
      timer_id: id,
      agent_id: agentId,
      epoch: 1,
      desired_revision: 1,
      applied_revision: isOnline ? 1 : null,
      deployment_status: isOnline ? 'ready' : 'pending',
      provider_kind: isOnline ? 'systemd' : null,
      materialized_worker_id: worker?.worker_id ?? null,
      materialized_worker_revision: worker ? (cfg.version_mode === 'pinned' && typeof cfg.pinned_revision === 'number' ? cfg.pinned_revision : worker.revision) : null,
      materialized_provider_id: worker?.provider_id ?? null,
      materialized_launch_mode: worker?.launch_mode ?? null,
      materialized_cleanup_policy: worker?.cleanup_policy ?? null,
      materialized_env_files: worker?.env_selection.kind === 'replace' ? worker.env_selection.env_files : [],
      updated_at_ms: Date.now(),
    },
  };
  state.timers = [entry, ...state.timers];
  return { success: true, timer: entry.timer, assignment: entry.assignment };
}

function handleUpdate(state: FixtureTimerState, p: TimerUpdatePayload): unknown {
  if (state.forceConflict) {
    state.forceConflict = false;
    return { success: false, error: 'revision conflict', error_kind: 'revision_conflict' };
  }
  const idx = state.timers.findIndex((t) => t.timer.timer_id === p.timer_id);
  if (idx < 0) {
    return { success: false, error: 'not found', error_kind: 'not_found' };
  }
  const prev = state.timers[idx];
  const nextRev = prev.timer.revision + 1;
  const next: TimerSummary = {
    timer: {
      ...prev.timer,
      name: p.name,
      description: p.description ?? null,
      schedule: p.schedule,
      executor: p.executor,
      placement_policy: p.placement_policy,
      execution_policy: p.execution_policy,
      enabled: p.enabled,
      revision: nextRev,
      updated_at_ms: Date.now(),
    },
    assignment: prev.assignment
      ? { ...prev.assignment, desired_revision: nextRev, applied_revision: nextRev }
      : null,
  };
  state.timers[idx] = next;
  return { success: true, timer: next.timer, assignment: next.assignment };
}

function handleRunAction(state: FixtureTimerState, type: string, payload: Record<string, unknown>): unknown | undefined {
  const id = String(payload.timer_id ?? '');
  if (type === TRIGGER_WIRE) {
    const hit = state.timers.find((t) => t.timer.timer_id === id);
    const run: TimerRunRecord = {
      run_id: `run-${++state.seq}`,
      timer_id: id,
      agent_id: hit?.assignment?.agent_id ?? 'agent-alpha',
      epoch: 1,
      desired_revision: hit?.timer.revision ?? 1,
      config_revision: 1,
      planned_slot_ms: Date.now(),
      idempotency_key: String(payload.idempotency_key ?? `manual-${state.seq}`),
      trigger_source: 'manual',
      executor_type: hit?.timer.executor.executor_type ?? 'worker_execution',
      executor_version: 1,
      status: 'completed',
      attempt: 1,
      created_at_ms: Date.now(),
      business_outcome: 'Simulated manual run completed (fixture).',
      possible_external_side_effect: false,
      exactly_once_guaranteed: false,
      local_log_retained: false,
      updated_at_ms: Date.now(),
    };
    state.runs[id] = [run, ...(state.runs[id] ?? [])];
    return { success: true, run };
  }
  const runId = String(payload.run_id ?? '');
  const hit = (state.runs[id] ?? []).find((r) => r.run_id === runId);
  if (type === CANCEL_RUN_WIRE) {
    if (hit) {
      hit.status = 'cancelled';
      hit.business_outcome = 'Cancellation confirmed by fixture.';
    }
    return { success: Boolean(hit), run: hit ?? null };
  }
  if (type === KEEP_SESSION_WIRE) {
    if (hit) {
      hit.keep_session = true;
      hit.cleanup_status = 'detached_keep_session';
      hit.attention_reason = null;
    }
    return { success: Boolean(hit), run: hit ?? null };
  }
  return undefined;
}

function handleToggleOrDelete(state: FixtureTimerState, type: string, payload: Record<string, unknown>): unknown | undefined {
  const id = String(payload.timer_id ?? '');
  if (type === DELETE_WIRE) {
    state.timers = state.timers.filter((t) => t.timer.timer_id !== id);
    return { success: true };
  }
  if (type === PAUSE_WIRE || type === RESUME_WIRE) {
    const idx = state.timers.findIndex((t) => t.timer.timer_id === id);
    if (idx < 0) {
      return { success: false, error: 'not found' };
    }
    const prev = state.timers[idx];
    const enabled = type === RESUME_WIRE;
    const nextRev = prev.timer.revision + 1;
    const next: TimerSummary = {
      timer: { ...prev.timer, enabled, revision: nextRev, updated_at_ms: Date.now() },
      assignment: prev.assignment
        ? {
            ...prev.assignment,
            desired_revision: nextRev,
            applied_revision: nextRev,
            deployment_status: enabled ? 'ready' : 'disabled',
          }
        : null,
    };
    state.timers[idx] = next;
    return { success: true, timer: next.timer, assignment: next.assignment };
  }
  return undefined;
}

/** Deterministic transport stub for `#/fixture/workspace?capability=timers` and `#/fixture/app`. */
export function fixtureTimersSurface(search: string): PluginSurface {
  const scenario = new URLSearchParams(search).get('timers');
  const state: FixtureTimerState = {
    timers: scenario === 'empty' ? [] : seedTimers(),
    workers: seedWorkers(),
    runs: scenario === 'empty' ? {} : seedRuns(),
    timelines: scenario === 'empty' ? {} : seedTimelines(),
    logs: scenario === 'empty' ? {} : seedLogs(),
    forceConflict: scenario === 'conflict',
    seq: 100,
  };
  const listeners = new Set<(payload: unknown, raw: SocketMessage) => void>();
  const protocols = new ProtocolDirectory();

  const request = async <T>(type: string, payload: Record<string, unknown>): Promise<T> => {
    const read = handleRead(state, type, payload);
    if (read !== undefined) {
      return read as T;
    }
    if (type === CREATE_WIRE) {
      return handleCreate(state, payload as unknown as TimerCreatePayload) as T;
    }
    if (type === UPDATE_WIRE) {
      return handleUpdate(state, payload as unknown as TimerUpdatePayload) as T;
    }
    const toggled = handleToggleOrDelete(state, type, payload);
    if (toggled !== undefined) {
      return toggled as T;
    }
    const runResult = handleRunAction(state, type, payload);
    if (runResult !== undefined) {
      return runResult as T;
    }
    throw new Error(`Unhandled fixture timer wire: ${type}`);
  };

  return {
    connectionState: 'connected',
    protocols,
    send() {},
    subscribe(_type, handler) {
      listeners.add(handler);
      return () => {
        listeners.delete(handler);
      };
    },
    request,
    onBinary() {
      return () => {};
    },
    waitForConnection: async () => {},
    onConnectionStateChange() {
      return () => {};
    },
  };
}
