import type { CapabilityId } from '@/product/capability';
import type {
  SessionCleanupPolicy,
  SessionExecutorConfig,
  SessionExecutorMode,
  SessionPermissionScope,
  TimerAssignment,
  TimerDefinition,
  TimerDeploymentStatus,
  TimerExecutionPolicy,
  TimerOwner,
  TimerPlacementPolicy,
  TimerRunStatus,
  TimerSchedule,
  TimerSummary,
} from './TimerPlugin';

export const TIMERS_CAPABILITY_ID: CapabilityId = 'timers';
export const TIMERS_TITLE = 'Timers';
export const SESSION_EXECUTOR_TYPE = 'session';
export const SESSION_EXECUTOR_VERSION = 1;

export type TimerProviderId = 'claude-code' | 'codex' | 'agy';

export interface TimerProviderCapability {
  id: TimerProviderId;
  label: string;
  models: readonly string[];
  accounts: readonly string[];
  supportsSandboxOverride: boolean;
  note: string;
}

/**
 * Authoritative client projection of Rust `supported_provider_capabilities`
 * (`crates/nession-protocol/src/contracts/timer/v1.rs`).
 */
export const TIMER_PROVIDER_CAPABILITIES: Record<TimerProviderId, TimerProviderCapability> = {
  'claude-code': {
    id: 'claude-code',
    label: 'Claude Code',
    models: ['sonnet-4', 'opus-4'],
    accounts: ['default', 'team-eng'],
    supportsSandboxOverride: true,
    note: 'Supports read_only enforcement, model override, account ref, and sandbox override.',
  },
  codex: {
    id: 'codex',
    label: 'Codex',
    models: ['o4-mini', 'codex-1'],
    accounts: ['default'],
    supportsSandboxOverride: true,
    note: 'Supports read_only or workspace_write sandbox overrides.',
  },
  agy: {
    id: 'agy',
    label: 'Antigravity (agy)',
    models: ['gemini-pro', 'gemini-flash'],
    accounts: ['default', 'workspace-sso'],
    supportsSandboxOverride: false,
    note: 'Provider-managed isolation; explicit sandbox profile override is disabled.',
  },
};

export const TIMER_PROVIDER_LIST: readonly TimerProviderCapability[] = [
  TIMER_PROVIDER_CAPABILITIES['claude-code'],
  TIMER_PROVIDER_CAPABILITIES.codex,
  TIMER_PROVIDER_CAPABILITIES.agy,
];

export type TimerFilterMode = 'all' | 'existing_session' | 'new_session' | 'pending';

export interface TimerDraft {
  name: string;
  description: string;
  ownerKind: 'user' | 'project';
  ownerId: string;
  scheduleKind: 'daily' | 'interval' | 'once';
  timeHHMM: string;
  timezone: string;
  intervalSeconds: number;
  sessionMode: SessionExecutorMode;
  targetSession: string;
  targetInstanceId: string;
  expectedConversationId: string;
  projectId: string;
  workspaceTemplate: string;
  providerId: TimerProviderId;
  model: string;
  accountRef: string;
  envProfile: string;
  sandboxProfile: string;
  permissionScope: SessionPermissionScope;
  cleanupPolicy: SessionCleanupPolicy;
  prompt: string;
  placementKind: 'agent' | 'session_affinity' | 'project_location_affinity';
  agentId: string;
  locationPath: string;
  connectivityMode: 'online_required' | 'offline_allowed';
  leaseTtlSeconds: number;
  overlapKind: 'skip' | 'queue';
  maxQueueDepth: number;
  timeoutSeconds: number;
  missedSlot: 'skip' | 'run_once' | 'bounded_catch_up';
  enabled: boolean;
}

export function createDefaultTimerDraft(defaults: {
  agentId?: string;
  projectId?: string;
  sessionName?: string;
  instanceId?: string;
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
    sessionMode: 'new_session',
    targetSession: defaults.sessionName ?? '',
    targetInstanceId: defaults.instanceId ?? '',
    expectedConversationId: '',
    projectId: defaults.projectId ?? '',
    workspaceTemplate: 'default',
    providerId: 'claude-code',
    model: 'sonnet-4',
    accountRef: 'default',
    envProfile: 'default',
    sandboxProfile: 'read_only',
    permissionScope: 'read_only',
    cleanupPolicy: 'reclaim_on_success',
    prompt: '',
    placementKind: 'agent',
    agentId: defaults.agentId ?? '',
    locationPath: '',
    connectivityMode: 'online_required',
    leaseTtlSeconds: 3600,
    overlapKind: 'skip',
    maxQueueDepth: 4,
    timeoutSeconds: 300,
    missedSlot: 'skip',
    enabled: true,
  };
}

function asString(value: unknown): string | null {
  return typeof value === 'string' ? value : null;
}

export function parseSessionExecutorConfig(raw: unknown): SessionExecutorConfig | null {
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

function parseProviderId(raw: string | null | undefined): TimerProviderId {
  if (raw === 'codex' || raw === 'agy') {
    return raw;
  }
  return 'claude-code';
}

function extractScheduleFields(schedule: TimerSchedule): {
  scheduleKind: TimerDraft['scheduleKind'];
  timeHHMM: string;
  timezone: string;
  intervalSeconds: number;
} {
  if (schedule.kind === 'cron') {
    const parts = schedule.expression.trim().split(/\s+/);
    const min = parts[0]?.padStart(2, '0') ?? '00';
    const hr = parts[1]?.padStart(2, '0') ?? '09';
    return { scheduleKind: 'daily', timeHHMM: `${hr}:${min}`, timezone: schedule.timezone, intervalSeconds: 3600 };
  }
  if (schedule.kind === 'interval') {
    return { scheduleKind: 'interval', timeHHMM: '09:00', timezone: 'UTC', intervalSeconds: schedule.every_seconds };
  }
  return { scheduleKind: 'once', timeHHMM: '09:00', timezone: 'UTC', intervalSeconds: 3600 };
}

function extractSessionFields(def: TimerDefinition) {
  const cfg = parseSessionExecutorConfig(def.executor.config);
  const providerId = parseProviderId(cfg?.provider_id);
  const placement = def.placement_policy;
  const projectOwner = def.owner.kind === 'project' ? def.owner.project_id : '';
  return {
    sessionMode: cfg?.mode ?? 'new_session',
    targetSession: cfg?.target_session ?? (placement.kind === 'session_affinity' ? placement.session_name : ''),
    targetInstanceId: cfg?.target_instance_id ?? (placement.kind === 'session_affinity' ? placement.instance_id : ''),
    expectedConversationId: cfg?.expected_conversation_id ?? '',
    projectId: cfg?.project_id ?? projectOwner,
    workspaceTemplate: cfg?.workspace_template ?? 'default',
    providerId,
    model: cfg?.model ?? TIMER_PROVIDER_CAPABILITIES[providerId].models[0],
    accountRef: cfg?.account_ref ?? 'default',
    envProfile: cfg?.env_profile ?? 'default',
    sandboxProfile: cfg?.sandbox_profile ?? '',
    permissionScope: cfg?.permission_scope ?? 'read_only',
    cleanupPolicy: cfg?.cleanup_policy ?? 'retain_always',
    prompt: cfg?.prompt ?? '',
  };
}

export function draftFromDefinition(def: TimerDefinition): TimerDraft {
  const placement = def.placement_policy;
  const conn = def.execution_policy.connectivity_mode;
  const overlap = def.execution_policy.overlap;
  return {
    name: def.name,
    description: def.description ?? '',
    ownerKind: def.owner.kind,
    ownerId: def.owner.kind === 'project' ? def.owner.project_id : def.owner.owner_id,
    ...extractScheduleFields(def.schedule),
    ...extractSessionFields(def),
    placementKind: placement.kind,
    agentId: placement.agent_id ?? '',
    locationPath: placement.kind === 'project_location_affinity' ? (placement.path ?? '') : '',
    connectivityMode: conn.kind,
    leaseTtlSeconds: conn.kind === 'offline_allowed' ? conn.lease_ttl_seconds : 3600,
    overlapKind: overlap.kind === 'queue' ? 'queue' : 'skip',
    maxQueueDepth: overlap.kind === 'queue' ? overlap.max_depth : 4,
    timeoutSeconds: def.execution_policy.timeout_seconds,
    missedSlot: def.execution_policy.missed_slot,
    enabled: def.enabled,
  };
}

function validateSessionSection(draft: TimerDraft): string | null {
  if (draft.sessionMode === 'existing_session') {
    if (!draft.targetSession.trim() || !draft.targetInstanceId.trim()) {
      return 'Existing Session mode requires exact session name and instance_id.';
    }
    return null;
  }
  if (!draft.projectId.trim()) {
    return 'New Session mode requires a project_id.';
  }
  if (!TIMER_PROVIDER_CAPABILITIES[draft.providerId].supportsSandboxOverride && draft.sandboxProfile.trim() !== '') {
    return `Provider ${draft.providerId} does not support sandbox_profile override.`;
  }
  if (draft.ownerKind === 'project' && draft.projectId.trim() !== draft.ownerId.trim()) {
    return 'Project-owned Timer cannot create a Session in a different Project.';
  }
  return null;
}

function validatePlacementSection(draft: TimerDraft): string | null {
  if (draft.placementKind === 'agent' && !draft.agentId.trim()) {
    return 'Select a target Agent.';
  }
  if (draft.placementKind === 'session_affinity' && (!draft.agentId.trim() || !draft.targetSession.trim() || !draft.targetInstanceId.trim())) {
    return 'Session affinity requires Agent, session name, and instance_id.';
  }
  if (draft.placementKind === 'project_location_affinity' && !draft.projectId.trim()) {
    return 'Project Location affinity requires a project_id.';
  }
  return null;
}

export function validateTimerDraft(draft: TimerDraft): string | null {
  if (!draft.name.trim()) {
    return 'Name is required.';
  }
  if (draft.scheduleKind === 'daily' && !/^([01]\d|2[0-3]):[0-5]\d$/.test(draft.timeHHMM.trim())) {
    return 'Enter a valid time in HH:MM format (e.g. 09:00).';
  }
  if (draft.scheduleKind === 'interval' && (!Number.isFinite(draft.intervalSeconds) || draft.intervalSeconds < 10)) {
    return 'Interval must be at least 10 seconds.';
  }
  if (!draft.prompt.trim()) {
    return 'Prompt is required for session v1.';
  }
  return validateSessionSection(draft) ?? validatePlacementSection(draft);
}

function buildSchedule(draft: TimerDraft): TimerSchedule {
  if (draft.scheduleKind === 'interval') {
    return { kind: 'interval', every_seconds: Math.max(10, Math.round(draft.intervalSeconds)), start_at_ms: null };
  }
  if (draft.scheduleKind === 'once') {
    return { kind: 'once', run_at_ms: Date.now() + 3600_000 };
  }
  const [hourRaw, minRaw] = draft.timeHHMM.trim().split(':');
  return {
    kind: 'cron',
    expression: `${Number(minRaw ?? 0)} ${Number(hourRaw ?? 9)} * * *`,
    timezone: draft.timezone.trim() || 'UTC',
  };
}

function buildExecutorConfig(draft: TimerDraft): SessionExecutorConfig {
  if (draft.sessionMode === 'existing_session') {
    return {
      mode: 'existing_session',
      prompt: draft.prompt.trim(),
      target_session: draft.targetSession.trim(),
      target_instance_id: draft.targetInstanceId.trim(),
      expected_conversation_id: draft.expectedConversationId.trim() || null,
      provider_id: draft.providerId,
      permission_scope: draft.permissionScope,
      cleanup_policy: 'retain_always',
    };
  }
  const caps = TIMER_PROVIDER_CAPABILITIES[draft.providerId];
  return {
    mode: 'new_session',
    prompt: draft.prompt.trim(),
    project_id: draft.projectId.trim(),
    workspace_template: draft.workspaceTemplate.trim() || null,
    provider_id: draft.providerId,
    model: draft.model.trim() || null,
    account_ref: draft.accountRef.trim() || null,
    env_profile: draft.envProfile.trim() || null,
    sandbox_profile: caps.supportsSandboxOverride ? (draft.sandboxProfile.trim() || null) : null,
    permission_scope: draft.permissionScope,
    cleanup_policy: draft.cleanupPolicy,
  };
}

function buildPlacement(draft: TimerDraft): TimerPlacementPolicy {
  if (draft.placementKind === 'session_affinity') {
    return {
      kind: 'session_affinity',
      agent_id: draft.agentId.trim(),
      session_name: draft.targetSession.trim(),
      instance_id: draft.targetInstanceId.trim(),
    };
  }
  if (draft.placementKind === 'project_location_affinity') {
    return {
      kind: 'project_location_affinity',
      project_id: draft.projectId.trim(),
      agent_id: draft.agentId.trim() || null,
      path: draft.locationPath.trim() || null,
    };
  }
  return { kind: 'agent', agent_id: draft.agentId.trim() };
}

export function buildPayloadFromDraft(draft: TimerDraft): {
  owner: TimerOwner;
  name: string;
  description: string | null;
  schedule: TimerSchedule;
  executor: {
    executor_type: string;
    executor_version: number;
    config_revision: number;
    config: SessionExecutorConfig;
  };
  placement_policy: TimerPlacementPolicy;
  execution_policy: TimerExecutionPolicy;
  enabled: boolean;
} {
  return {
    owner:
      draft.ownerKind === 'project'
        ? { kind: 'project', project_id: draft.ownerId.trim() }
        : { kind: 'user', owner_id: draft.ownerId.trim() || 'owner' },
    name: draft.name.trim(),
    description: draft.description.trim() || null,
    schedule: buildSchedule(draft),
    executor: {
      executor_type: SESSION_EXECUTOR_TYPE,
      executor_version: SESSION_EXECUTOR_VERSION,
      config_revision: 1,
      config: buildExecutorConfig(draft),
    },
    placement_policy: buildPlacement(draft),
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
    return `Once · ${new Date(schedule.run_at_ms).toISOString().slice(0, 16).replace('T', ' ')}`;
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
  if (status === 'unknown' || status === 'waiting_attention' || status === 'running') {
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
    const cfg = parseSessionExecutorConfig(entry.timer.executor.config);
    if (filter === 'existing_session' && cfg?.mode !== 'existing_session') {
      return false;
    }
    if (filter === 'new_session' && cfg?.mode !== 'new_session') {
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
    return [entry.timer.name, entry.timer.timer_id, owner, cfg?.mode ?? '', cfg?.provider_id ?? '', entry.assignment?.agent_id ?? '']
      .join(' ')
      .toLowerCase()
      .includes(q);
  });
}
