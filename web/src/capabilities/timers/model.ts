import type { CapabilityId } from '@/product/capability';
import type {
  SessionExecutorConfig,
  SessionSubmitExecutionConfig,
  TimerAssignment,
  TimerDefinition,
  TimerDeploymentStatus,
  TimerExecutionPolicy,
  TimerOwner,
  TimerPlacementPolicy,
  TimerRunStatus,
  TimerSchedule,
  TimerSummary,
  WorkerCleanupPolicy,
  WorkerDefinition,
  WorkerExecutionConfig,
  WorkerProviderId,
  WorkerVersionMode,
  WorkerWorkRef,
  WorkerWorkRefKind,
} from './TimerPlugin';

export const TIMERS_CAPABILITY_ID: CapabilityId = 'timers';
export const TIMERS_TITLE = 'Timers';
export const WORKER_EXECUTOR_TYPE = 'worker_execution';
export const WORKER_EXECUTOR_VERSION = 1;
export const SESSION_SUBMIT_EXECUTOR_TYPE = 'session_submit_execution';
export const SESSION_SUBMIT_EXECUTOR_VERSION = 1;

export type TimerExecutionType = 'worker_execution' | 'session_submit_execution';
export type TimerFilterMode = 'all' | 'worker_execution' | 'session_submit_execution' | 'pending';
export type TimerWorkRefDraftKind = 'none' | WorkerWorkRefKind;
export type TimerCleanupOverride = 'inherit' | WorkerCleanupPolicy;

/**
 * Unified multi-execution Timer draft (#5771).
 * Intentionally excludes `model` and `account_ref`: both are owned solely by
 * `#170` ENV profiles referenced by the Worker or Session.
 */
export interface TimerDraft {
  name: string;
  description: string;
  ownerKind: 'user' | 'project';
  ownerId: string;
  scheduleKind: 'daily' | 'interval' | 'once';
  timeHHMM: string;
  timezone: string;
  intervalSeconds: number;
  onceLocalDateTime: string;
  executionType: TimerExecutionType;
  // worker_execution fields
  workerId: string;
  versionMode: WorkerVersionMode;
  pinnedRevision: string;
  extraPrompt: string;
  cleanupPolicyOverride: TimerCleanupOverride;
  // session_submit_execution fields
  agentId: string;
  targetSession: string;
  targetInstanceId: string;
  submitProviderId: '' | WorkerProviderId;
  expectedConversationId: string;
  prompt: string;
  // shared optional pure Work reference (#2541)
  workRefKind: TimerWorkRefDraftKind;
  workRefKey: string;
  // execution policy
  connectivityMode: 'online_required' | 'offline_allowed';
  leaseTtlSeconds: number;
  overlapKind: 'skip' | 'queue';
  maxQueueDepth: number;
  timeoutSeconds: number;
  missedSlot: 'skip' | 'run_once' | 'bounded_catch_up';
  enabled: boolean;
}

function defaultOnceLocalValue(): string {
  const d = new Date(Date.now() + 3600_000);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function createDefaultTimerDraft(defaults: {
  agentId?: string;
  projectId?: string;
  sessionName?: string;
  instanceId?: string;
  defaultWorkerId?: string;
}): TimerDraft {
  return {
    name: '',
    description: '',
    ownerKind: defaults.projectId ? 'project' : 'user',
    ownerId: defaults.projectId ?? 'owner',
    scheduleKind: 'daily',
    timeHHMM: '09:00',
    timezone: 'Asia/Shanghai',
    intervalSeconds: 3600,
    onceLocalDateTime: defaultOnceLocalValue(),
    executionType: 'worker_execution',
    workerId: defaults.defaultWorkerId ?? '',
    versionMode: 'follow_latest',
    pinnedRevision: '1',
    extraPrompt: '',
    cleanupPolicyOverride: 'inherit',
    agentId: defaults.agentId ?? '',
    targetSession: defaults.sessionName ?? '',
    targetInstanceId: defaults.instanceId ?? '',
    submitProviderId: '',
    expectedConversationId: '',
    prompt: '',
    workRefKind: 'none',
    workRefKey: '',
    connectivityMode: 'offline_allowed',
    leaseTtlSeconds: 3600,
    overlapKind: 'queue',
    maxQueueDepth: 4,
    timeoutSeconds: 600,
    missedSlot: 'skip',
    enabled: true,
  };
}

function asString(value: unknown): string | null {
  return typeof value === 'string' ? value : null;
}

function parseWorkRef(raw: unknown): WorkerWorkRef | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  if ((obj.kind === 'native' || obj.kind === 'github_issue') && typeof obj.ref_key === 'string') {
    return { kind: obj.kind, ref_key: obj.ref_key };
  }
  return null;
}

export function parseWorkerExecutionConfig(raw: unknown): WorkerExecutionConfig | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  const workerId = asString(obj.worker_id);
  if (!workerId) {
    return null;
  }
  const cleanup =
    obj.cleanup_policy_override === 'reclaim_on_success' || obj.cleanup_policy_override === 'retain_always'
      ? obj.cleanup_policy_override
      : null;
  return {
    worker_id: workerId,
    version_mode: obj.version_mode === 'pinned' ? 'pinned' : 'follow_latest',
    pinned_revision: typeof obj.pinned_revision === 'number' ? obj.pinned_revision : null,
    work_ref: parseWorkRef(obj.work_ref),
    extra_prompt: asString(obj.extra_prompt),
    cleanup_policy_override: cleanup,
  };
}

export function parseSessionSubmitExecutionConfig(raw: unknown): SessionSubmitExecutionConfig | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  const targetSession = asString(obj.target_session);
  const targetInstanceId = asString(obj.target_instance_id);
  if (!targetSession || !targetInstanceId) {
    return null;
  }
  const provider =
    obj.provider_id === 'claude-code' || obj.provider_id === 'codex' || obj.provider_id === 'agy'
      ? obj.provider_id
      : null;
  return {
    target_session: targetSession,
    target_instance_id: targetInstanceId,
    provider_id: provider,
    expected_conversation_id: asString(obj.expected_conversation_id),
    prompt: asString(obj.prompt) ?? '',
    work_ref: parseWorkRef(obj.work_ref),
  };
}

export function parseLegacySessionExecutorConfig(raw: unknown): SessionExecutorConfig | null {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const obj = raw as Record<string, unknown>;
  return {
    mode: obj.mode === 'existing_session' ? 'existing_session' : 'new_session',
    prompt: asString(obj.prompt) ?? '',
    target_session: asString(obj.target_session),
    target_instance_id: asString(obj.target_instance_id),
    expected_conversation_id: asString(obj.expected_conversation_id),
    project_id: asString(obj.project_id),
    workspace_template: asString(obj.workspace_template),
    provider_id: asString(obj.provider_id),
    model: asString(obj.model),
    account_ref: asString(obj.account_ref),
    env_profile: asString(obj.env_profile),
    sandbox_profile: asString(obj.sandbox_profile),
    permission_scope: obj.permission_scope === 'workspace_write' ? 'workspace_write' : 'read_only',
    cleanup_policy: obj.cleanup_policy === 'retain_always' ? 'retain_always' : 'reclaim_on_success',
  };
}

export function executionLineageSummary(
  timer: TimerDefinition,
  assignment?: TimerAssignment | null,
): string {
  const execType = timer.executor.executor_type;
  if (execType === WORKER_EXECUTOR_TYPE) {
    const cfg = parseWorkerExecutionConfig(timer.executor.config);
    const rev = assignment?.materialized_worker_revision ?? cfg?.pinned_revision;
    const revPart = rev ? `@r${rev}` : '';
    const modePart = cfg?.version_mode === 'pinned' ? 'pinned' : 'follow_latest';
    return `${cfg?.worker_id ?? 'worker'}${revPart} · ${modePart}`;
  }
  if (execType === SESSION_SUBMIT_EXECUTOR_TYPE) {
    const cfg = parseSessionSubmitExecutionConfig(timer.executor.config);
    if (cfg) {
      return `session:${cfg.target_session}@${cfg.target_instance_id} · never reclaim`;
    }
    return 'session_submit_execution';
  }
  return `${execType} v${timer.executor.executor_version} (legacy)`;
}

function extractScheduleFields(schedule: TimerSchedule) {
  if (schedule.kind === 'cron') {
    const parts = schedule.expression.trim().split(/\s+/);
    const min = parts[0]?.padStart(2, '0') ?? '00';
    const hr = parts[1]?.padStart(2, '0') ?? '09';
    return {
      scheduleKind: 'daily' as const,
      timeHHMM: `${hr}:${min}`,
      timezone: schedule.timezone,
      intervalSeconds: 3600,
      onceLocalDateTime: defaultOnceLocalValue(),
    };
  }
  if (schedule.kind === 'interval') {
    return {
      scheduleKind: 'interval' as const,
      timeHHMM: '09:00',
      timezone: 'UTC',
      intervalSeconds: schedule.every_seconds,
      onceLocalDateTime: defaultOnceLocalValue(),
    };
  }
  const d = new Date(schedule.run_at_ms);
  const pad = (n: number) => String(n).padStart(2, '0');
  return {
    scheduleKind: 'once' as const,
    timeHHMM: '09:00',
    timezone: 'UTC',
    intervalSeconds: 3600,
    onceLocalDateTime: `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`,
  };
}

function applyExecutorConfigToDraft(base: TimerDraft, def: TimerDefinition): void {
  if (def.executor.executor_type === WORKER_EXECUTOR_TYPE) {
    const cfg = parseWorkerExecutionConfig(def.executor.config);
    if (cfg) {
      base.workerId = cfg.worker_id;
      base.versionMode = cfg.version_mode;
      base.pinnedRevision = cfg.pinned_revision ? String(cfg.pinned_revision) : '1';
      base.extraPrompt = cfg.extra_prompt ?? '';
      base.cleanupPolicyOverride = cfg.cleanup_policy_override ?? 'inherit';
      base.workRefKind = cfg.work_ref?.kind ?? 'none';
      base.workRefKey = cfg.work_ref?.ref_key ?? '';
    }
    return;
  }
  if (def.executor.executor_type === SESSION_SUBMIT_EXECUTOR_TYPE) {
    const cfg = parseSessionSubmitExecutionConfig(def.executor.config);
    if (cfg) {
      base.targetSession = cfg.target_session;
      base.targetInstanceId = cfg.target_instance_id;
      base.submitProviderId = cfg.provider_id ?? '';
      base.expectedConversationId = cfg.expected_conversation_id ?? '';
      base.prompt = cfg.prompt;
      base.workRefKind = cfg.work_ref?.kind ?? 'none';
      base.workRefKey = cfg.work_ref?.ref_key ?? '';
    }
    return;
  }
  const legacy = parseLegacySessionExecutorConfig(def.executor.config);
  if (legacy) {
    base.executionType = 'session_submit_execution';
    base.prompt = legacy.prompt;
    base.targetSession = legacy.target_session ?? base.targetSession;
    base.targetInstanceId = legacy.target_instance_id ?? base.targetInstanceId;
  }
}

export function draftFromDefinition(def: TimerDefinition): TimerDraft {
  const conn = def.execution_policy.connectivity_mode;
  const overlap = def.execution_policy.overlap;
  const base: TimerDraft = {
    name: def.name,
    description: def.description ?? '',
    ownerKind: def.owner.kind,
    ownerId: def.owner.kind === 'project' ? def.owner.project_id : def.owner.owner_id,
    ...extractScheduleFields(def.schedule),
    executionType: def.executor.executor_type === SESSION_SUBMIT_EXECUTOR_TYPE ? 'session_submit_execution' : 'worker_execution',
    workerId: '',
    versionMode: 'follow_latest',
    pinnedRevision: '1',
    extraPrompt: '',
    cleanupPolicyOverride: 'inherit',
    agentId: def.placement_policy.agent_id ?? '',
    targetSession: def.placement_policy.kind === 'session_affinity' ? def.placement_policy.session_name : '',
    targetInstanceId: def.placement_policy.kind === 'session_affinity' ? def.placement_policy.instance_id : '',
    submitProviderId: '',
    expectedConversationId: '',
    prompt: '',
    workRefKind: 'none',
    workRefKey: '',
    connectivityMode: conn.kind,
    leaseTtlSeconds: conn.kind === 'offline_allowed' ? conn.lease_ttl_seconds : 3600,
    overlapKind: overlap.kind === 'queue' ? 'queue' : 'skip',
    maxQueueDepth: overlap.kind === 'queue' ? overlap.max_depth : 4,
    timeoutSeconds: def.execution_policy.timeout_seconds,
    missedSlot: def.execution_policy.missed_slot,
    enabled: def.enabled,
  };
  applyExecutorConfigToDraft(base, def);
  return base;
}

function validateWorkerDraft(draft: TimerDraft, workers: readonly WorkerDefinition[]): string | null {
  if (!draft.workerId.trim()) {
    return 'Select a Worker template.';
  }
  if (draft.versionMode === 'pinned') {
    const rev = Number(draft.pinnedRevision);
    if (!Number.isInteger(rev) || rev < 1) {
      return 'Pinned revision must be an integer >= 1.';
    }
  }
  const chosen = workers.find((w) => w.worker_id === draft.workerId);
  if (chosen && draft.ownerKind === 'project' && chosen.target.kind === 'project' && chosen.target.project_id !== draft.ownerId.trim()) {
    return 'Project-owned Timer cannot reference a Worker targeting a different Project.';
  }
  return null;
}

function validateSessionSubmitDraft(draft: TimerDraft): string | null {
  if (!draft.agentId.trim()) {
    return 'Select the Agent hosting the target Session.';
  }
  if (!draft.targetSession.trim() || !draft.targetInstanceId.trim()) {
    return 'Session Submit Execution requires both target Session name and pinned instance_id.';
  }
  if (!draft.prompt.trim()) {
    return 'Prompt is required for Session Submit Execution.';
  }
  return null;
}

export function validateTimerDraft(draft: TimerDraft, workers: readonly WorkerDefinition[] = []): string | null {
  if (!draft.name.trim()) {
    return 'Name is required.';
  }
  if (draft.ownerKind === 'project' && !draft.ownerId.trim()) {
    return 'Select a Project owner.';
  }
  if (draft.scheduleKind === 'daily' && !/^([01]\d|2[0-3]):[0-5]\d$/.test(draft.timeHHMM.trim())) {
    return 'Enter a valid time in HH:MM format (e.g. 09:00).';
  }
  if (draft.scheduleKind === 'interval' && (!Number.isFinite(draft.intervalSeconds) || draft.intervalSeconds < 10)) {
    return 'Interval must be at least 10 seconds.';
  }
  if (draft.scheduleKind === 'once' && Number.isNaN(new Date(draft.onceLocalDateTime).getTime())) {
    return 'Enter a valid local date and time for a Once schedule.';
  }
  if (draft.workRefKind !== 'none' && !draft.workRefKey.trim()) {
    return 'Enter a Work reference key or select None.';
  }
  return draft.executionType === 'worker_execution'
    ? validateWorkerDraft(draft, workers)
    : validateSessionSubmitDraft(draft);
}

function buildSchedule(draft: TimerDraft): TimerSchedule {
  if (draft.scheduleKind === 'interval') {
    return { kind: 'interval', every_seconds: Math.max(10, Math.round(draft.intervalSeconds)), start_at_ms: null };
  }
  if (draft.scheduleKind === 'once') {
    const parsed = new Date(draft.onceLocalDateTime).getTime();
    return { kind: 'once', run_at_ms: Number.isNaN(parsed) ? Date.now() + 3600_000 : parsed };
  }
  const [hourRaw, minRaw] = draft.timeHHMM.trim().split(':');
  return {
    kind: 'cron',
    expression: `${Number(minRaw ?? 0)} ${Number(hourRaw ?? 9)} * * *`,
    timezone: draft.timezone.trim() || 'UTC',
  };
}

function buildWorkRef(draft: TimerDraft): WorkerWorkRef | null {
  if (draft.workRefKind === 'none' || !draft.workRefKey.trim()) {
    return null;
  }
  return { kind: draft.workRefKind, ref_key: draft.workRefKey.trim() };
}

function buildPlacementForWorker(draft: TimerDraft, workers: readonly WorkerDefinition[]): TimerPlacementPolicy {
  const chosen = workers.find((w) => w.worker_id === draft.workerId);
  if (chosen?.target.kind === 'project') {
    return {
      kind: 'project_location_affinity',
      project_id: chosen.target.project_id,
      agent_id: chosen.target.agent_id ?? (draft.agentId.trim() || null),
      path: chosen.target.path ?? null,
    };
  }
  if (chosen?.target.kind === 'direct') {
    return { kind: 'agent', agent_id: chosen.target.agent_id };
  }
  return { kind: 'agent', agent_id: draft.agentId.trim() };
}

export function buildPayloadFromDraft(
  draft: TimerDraft,
  workers: readonly WorkerDefinition[] = [],
): {
  owner: TimerOwner;
  name: string;
  description: string | null;
  schedule: TimerSchedule;
  executor: {
    executor_type: string;
    executor_version: number;
    config_revision: number;
    config: WorkerExecutionConfig | SessionSubmitExecutionConfig;
  };
  placement_policy: TimerPlacementPolicy;
  execution_policy: TimerExecutionPolicy;
  enabled: boolean;
} {
  const workRef = buildWorkRef(draft);
  const executor =
    draft.executionType === 'worker_execution'
      ? {
          executor_type: WORKER_EXECUTOR_TYPE,
          executor_version: WORKER_EXECUTOR_VERSION,
          config_revision: 1,
          config: {
            worker_id: draft.workerId.trim(),
            version_mode: draft.versionMode,
            pinned_revision: draft.versionMode === 'pinned' ? Number(draft.pinnedRevision) : null,
            work_ref: workRef,
            extra_prompt: draft.extraPrompt.trim() || null,
            cleanup_policy_override: draft.cleanupPolicyOverride === 'inherit' ? null : draft.cleanupPolicyOverride,
          } satisfies WorkerExecutionConfig,
        }
      : {
          executor_type: SESSION_SUBMIT_EXECUTOR_TYPE,
          executor_version: SESSION_SUBMIT_EXECUTOR_VERSION,
          config_revision: 1,
          config: {
            target_session: draft.targetSession.trim(),
            target_instance_id: draft.targetInstanceId.trim(),
            provider_id: draft.submitProviderId || null,
            expected_conversation_id: draft.expectedConversationId.trim() || null,
            prompt: draft.prompt.trim(),
            work_ref: workRef,
          } satisfies SessionSubmitExecutionConfig,
        };

  const placementPolicy: TimerPlacementPolicy =
    draft.executionType === 'session_submit_execution'
      ? {
          kind: 'session_affinity',
          agent_id: draft.agentId.trim(),
          session_name: draft.targetSession.trim(),
          instance_id: draft.targetInstanceId.trim(),
        }
      : buildPlacementForWorker(draft, workers);

  return {
    owner:
      draft.ownerKind === 'project'
        ? { kind: 'project', project_id: draft.ownerId.trim() }
        : { kind: 'user', owner_id: draft.ownerId.trim() || 'owner' },
    name: draft.name.trim(),
    description: draft.description.trim() || null,
    schedule: buildSchedule(draft),
    executor,
    placement_policy: placementPolicy,
    execution_policy: {
      connectivity_mode:
        draft.connectivityMode === 'offline_allowed'
          ? { kind: 'offline_allowed', lease_ttl_seconds: Math.max(60, Math.round(draft.leaseTtlSeconds)) }
          : { kind: 'online_required' },
      overlap:
        draft.overlapKind === 'queue'
          ? { kind: 'queue', max_depth: Math.max(1, Math.round(draft.maxQueueDepth)) }
          : { kind: 'skip' },
      timeout_seconds: Math.max(5, Math.round(draft.timeoutSeconds)),
      max_retries: 0,
      missed_slot: draft.missedSlot,
      missing_target: 'block',
    },
    enabled: draft.enabled,
  };
}

export function formatScheduleLabel(schedule: TimerSchedule): string {
  if (schedule.kind === 'interval') {
    if (schedule.every_seconds % 3600 === 0) {
      const hours = schedule.every_seconds / 3600;
      return hours === 1 ? 'Every hour' : `Every ${hours}h`;
    }
    if (schedule.every_seconds % 60 === 0) {
      return `Every ${schedule.every_seconds / 60}m`;
    }
    return `Every ${schedule.every_seconds}s`;
  }
  if (schedule.kind === 'once') {
    return `Once · ${new Date(schedule.run_at_ms).toLocaleString()} (local TZ)`;
  }
  return `Cron · ${schedule.expression} (${schedule.timezone})`;
}

export interface TimerStatusDisplay {
  label: string;
  tone: 'neutral' | 'warn' | 'danger';
  isReady: boolean;
}

export function deriveTimerStatus(
  timer: TimerDefinition,
  assignment: TimerAssignment | null | undefined,
  agentOnline: boolean,
): TimerStatusDisplay {
  if (!timer.enabled) {
    return { label: 'Paused', tone: 'neutral', isReady: false };
  }
  if (!assignment) {
    return { label: 'Pending · unassigned', tone: 'warn', isReady: false };
  }
  const st: TimerDeploymentStatus = assignment.deployment_status;
  if (st === 'blocked') {
    return { label: 'Blocked', tone: 'danger', isReady: false };
  }
  if (st === 'degraded') {
    return { label: 'Degraded', tone: 'danger', isReady: false };
  }
  if (!agentOnline) {
    return { label: 'Pending · Agent offline', tone: 'warn', isReady: false };
  }
  if (st === 'pending' || (assignment.applied_revision ?? 0) < assignment.desired_revision) {
    return { label: 'Pending reconciliation', tone: 'warn', isReady: false };
  }
  if (st === 'ready') {
    return { label: 'Ready', tone: 'neutral', isReady: true };
  }
  return { label: st, tone: 'warn', isReady: false };
}

export function runOutcomeTone(status: TimerRunStatus): 'neutral' | 'warn' | 'danger' {
  if (status === 'failed' || status === 'blocked') {
    return 'danger';
  }
  if (status === 'unknown' || status === 'waiting_attention' || status === 'running' || status === 'scheduled') {
    return 'warn';
  }
  return 'neutral';
}

export function filterTimers(
  summaries: readonly TimerSummary[],
  search: string,
  filter: TimerFilterMode,
  isAgentOnline: (agentId: string) => boolean,
): TimerSummary[] {
  const q = search.trim().toLowerCase();
  return summaries.filter((entry) => {
    const execType = entry.timer.executor.executor_type;
    if (filter === 'worker_execution' && execType !== WORKER_EXECUTOR_TYPE) {
      return false;
    }
    if (filter === 'session_submit_execution' && execType !== SESSION_SUBMIT_EXECUTOR_TYPE) {
      return false;
    }
    if (filter === 'pending') {
      const online = entry.assignment ? isAgentOnline(entry.assignment.agent_id) : false;
      if (!deriveTimerStatus(entry.timer, entry.assignment, online).label.startsWith('Pending')) {
        return false;
      }
    }
    if (!q) {
      return true;
    }
    const owner = entry.timer.owner.kind === 'project' ? entry.timer.owner.project_id : entry.timer.owner.owner_id;
    return [
      entry.timer.name,
      entry.timer.timer_id,
      owner,
      execType,
      executionLineageSummary(entry.timer, entry.assignment),
      entry.assignment?.agent_id ?? '',
    ]
      .join(' ')
      .toLowerCase()
      .includes(q);
  });
}

// ── Run Timeline & Execution Log helpers (#5773) ────────────────────────

export interface RunDrillDownTarget {
  kind: 'open_session' | 'view_conversation';
  label: string;
}

export function formatRunDuration(run: {
  started_at_ms?: number | null;
  finished_at_ms?: number | null;
  created_at_ms: number;
  updated_at_ms: number;
  status: TimerRunStatus;
}): string {
  const start = run.started_at_ms ?? run.created_at_ms;
  const end = run.finished_at_ms ?? run.updated_at_ms;
  const diffMs = Math.max(0, end - start);
  const label =
    diffMs < 1000
      ? `${diffMs}ms`
      : diffMs < 60_000
        ? `${(diffMs / 1000).toFixed(1)}s`
        : `${Math.floor(diffMs / 60_000)}m ${Math.round((diffMs % 60_000) / 1000)}s`;
  return run.status === 'running' || run.status === 'waiting_attention' ? `running · ${label}` : label;
}

export function splitFailureSummaryLines(errorReason?: string | null): string[] {
  if (!errorReason) {
    return [];
  }
  return errorReason
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .slice(0, 4);
}

export function getRunDrillDown(run: {
  status: TimerRunStatus;
  cleanup_status?: string | null;
  session_name?: string | null;
  conversation_id?: string | null;
}): RunDrillDownTarget | null {
  const liveSession =
    run.status === 'running'
    || run.status === 'waiting_attention'
    || run.cleanup_status === 'retained'
    || run.cleanup_status === 'detached_keep_session';
  if (liveSession && run.session_name) {
    return { kind: 'open_session', label: `Open Session (${run.session_name})` };
  }
  if (run.cleanup_status === 'reclaimed' && run.conversation_id) {
    return { kind: 'view_conversation', label: `View Conversation (${run.conversation_id})` };
  }
  return null;
}

export function formatTimelineStageLabel(stage: string): string {
  switch (stage) {
    case 'trigger_received':
      return 'Trigger received';
    case 'policy_checked':
      return 'Policy checked';
    case 'prepared':
      return 'Prepared';
    case 'session_ready':
      return 'Session ready';
    case 'prompt_submitted':
      return 'Prompt submitted';
    case 'event_observed':
      return 'Event observed';
    case 'user_action':
      return 'User action';
    case 'timeout_triggered':
      return 'Timeout triggered';
    case 'finalized':
      return 'Finalized';
    default:
      return stage;
  }
}

export function formatStepDeltaMs(prevTsMs: number | null, currentTsMs: number): string {
  if (prevTsMs === null) {
    return '+0.0s';
  }
  const delta = Math.max(0, currentTsMs - prevTsMs);
  if (delta < 1000) {
    return `+${delta}ms`;
  }
  return `+${(delta / 1000).toFixed(1)}s`;
}

export function formatUnavailableNotice(reason?: string | null): { title: string; detail: string } {
  if (reason === 'agent_offline') {
    return {
      title: 'Agent offline',
      detail: 'Detailed Timeline and Execution Logs live strictly on the executing Agent. The Server-side 3-line summary remains visible above when present.',
    };
  }
  if (reason === 'pruned_locally') {
    return {
      title: 'Pruned locally on Agent',
      detail: 'This run’s local Timeline/Log files were pruned by Agent retention (latest 200 runs / 7 days). No history was fabricated.',
    };
  }
  if (reason === 'capability_unavailable') {
    return {
      title: 'Agent upgrade required',
      detail: 'The assigned Agent does not advertise on-demand Run Timeline/Log relay capability.',
    };
  }
  return {
    title: 'Unavailable on Agent',
    detail: 'No local Timeline or Execution Log artifact was found for this run.',
  };
}

export function filterLogChunks<T extends { level?: string | null; stage?: string | null; message?: string | null; text: string }>(
  chunks: readonly T[],
  levelFilter: 'all' | 'info' | 'warn' | 'error',
  query: string,
): T[] {
  const q = query.trim().toLowerCase();
  return chunks.filter((chunk) => {
    if (levelFilter !== 'all' && (chunk.level ?? 'info') !== levelFilter) {
      return false;
    }
    if (!q) {
      return true;
    }
    return `${chunk.stage ?? ''} ${chunk.message ?? chunk.text}`.toLowerCase().includes(q);
  });
}
