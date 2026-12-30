import { describe, expect, it } from 'vitest';
import {
  buildPayloadFromDraft,
  createDefaultTimerDraft,
  deriveTimerStatus,
  draftFromDefinition,
  executionLineageSummary,
  filterLogChunks,
  filterTimers,
  formatRunDuration,
  formatScheduleLabel,
  formatStepDeltaMs,
  formatTimelineStageLabel,
  formatUnavailableNotice,
  getRunDrillDown,
  parseSessionSubmitExecutionConfig,
  parseWorkerExecutionConfig,
  SESSION_SUBMIT_EXECUTOR_TYPE,
  splitFailureSummaryLines,
  validateTimerDraft,
  WORKER_EXECUTOR_TYPE,
} from '../../model';
import type { TimerSummary, WorkerDefinition } from '../../TimerPlugin';

const WORKERS: WorkerDefinition[] = [
  {
    worker_id: 'worker-audit',
    name: 'Auditor',
    description: 'Read-only auditor',
    revision: 3,
    target: { kind: 'project', project_id: 'nession', agent_id: 'agent-a', path: '/srv/nession' },
    env_selection: { kind: 'replace', env_files: ['audit.env'] },
    sandbox_profile: 'read_only',
    permission_scope: 'read_only',
    provider_id: 'codex',
    launch_mode: 'managed_acp',
    base_prompt: 'Inspect repo.',
    cleanup_policy: 'reclaim_on_success',
    default_timeout_seconds: 600,
    created_at_ms: 1,
    updated_at_ms: 1,
  },
  {
    worker_id: 'worker-other-proj',
    name: 'Other Project Worker',
    description: 'Targets different project',
    revision: 1,
    target: { kind: 'project', project_id: 'other', agent_id: 'agent-a', path: '/srv/other' },
    env_selection: { kind: 'inherit_project' },
    sandbox_profile: 'read_only',
    permission_scope: 'read_only',
    provider_id: 'claude-code',
    launch_mode: 'managed_acp',
    base_prompt: 'Check.',
    cleanup_policy: 'retain_always',
    default_timeout_seconds: 300,
    created_at_ms: 1,
    updated_at_ms: 1,
  },
];

function sampleWorkerSummary(overrides: Partial<TimerSummary['assignment']> = {}, enabled = true): TimerSummary {
  return {
    timer: {
      timer_id: 'timer-1',
      owner: { kind: 'project', project_id: 'nession' },
      name: 'Audit',
      description: 'Read-only health check',
      schedule: { kind: 'cron', expression: '0 9 * * *', timezone: 'Asia/Shanghai' },
      executor: {
        executor_type: WORKER_EXECUTOR_TYPE,
        executor_version: 1,
        config_revision: 1,
        config: {
          worker_id: 'worker-audit',
          version_mode: 'follow_latest',
          pinned_revision: null,
          work_ref: { kind: 'github_issue', ref_key: '#5771' },
          extra_prompt: 'Focus on lifecycle.',
          cleanup_policy_override: null,
        },
      },
      placement_policy: { kind: 'project_location_affinity', project_id: 'nession', agent_id: 'agent-a', path: '/srv/nession' },
      execution_policy: {
        connectivity_mode: { kind: 'offline_allowed', lease_ttl_seconds: 3600 },
        overlap: { kind: 'queue', max_depth: 4 },
        timeout_seconds: 600,
        max_retries: 0,
        missed_slot: 'skip',
        missing_target: 'block',
      },
      enabled,
      revision: 2,
      created_at_ms: 1,
      updated_at_ms: 1,
    },
    assignment: {
      timer_id: 'timer-1',
      agent_id: 'agent-a',
      epoch: 1,
      desired_revision: 2,
      applied_revision: 2,
      deployment_status: 'ready',
      provider_kind: 'systemd',
      materialized_worker_id: 'worker-audit',
      materialized_worker_revision: 3,
      updated_at_ms: 1,
      ...overrides,
    },
  };
}

describe('timer multi-execution model', () => {
  it('validates worker_execution and session_submit_execution without model/account_ref duplication', () => {
    const base = createDefaultTimerDraft({
      agentId: 'agent-a',
      projectId: 'nession',
      defaultWorkerId: 'worker-audit',
    });
    expect('model' in base).toBe(false);
    expect('accountRef' in base).toBe(false);
    expect(validateTimerDraft(base, WORKERS)).toMatch(/Name is required/);

    base.name = 'Health check';
    base.timeHHMM = '99:99';
    expect(validateTimerDraft(base, WORKERS)).toMatch(/HH:MM/);

    base.timeHHMM = '09:30';
    expect(validateTimerDraft(base, WORKERS)).toBeNull();

    expect(
      validateTimerDraft({ ...base, versionMode: 'pinned', pinnedRevision: '0' }, WORKERS),
    ).toMatch(/Pinned revision/);
    expect(
      validateTimerDraft({ ...base, versionMode: 'pinned', pinnedRevision: '2' }, WORKERS),
    ).toBeNull();

    // cross-project worker refused for project-owned Timer
    expect(
      validateTimerDraft({ ...base, workerId: 'worker-other-proj' }, WORKERS),
    ).toMatch(/different Project/);

    // session_submit_execution requires agent, session, instance_id, and prompt
    const submitDraft = {
      ...base,
      executionType: 'session_submit_execution' as const,
      targetSession: '',
      targetInstanceId: '',
      prompt: '',
    };
    expect(validateTimerDraft(submitDraft, WORKERS)).toMatch(/instance_id/);
    expect(
      validateTimerDraft({ ...submitDraft, targetSession: 'dev', targetInstanceId: 'inst-1' }, WORKERS),
    ).toMatch(/Prompt/);
    expect(
      validateTimerDraft(
        { ...submitDraft, targetSession: 'dev', targetInstanceId: 'inst-1', prompt: 'Check status' },
        WORKERS,
      ),
    ).toBeNull();
  });

  it('builds strict worker_execution and session_submit_execution payloads', () => {
    const workerDraft = createDefaultTimerDraft({
      agentId: 'agent-a',
      projectId: 'nession',
      defaultWorkerId: 'worker-audit',
    });
    workerDraft.name = 'Worker audit';
    workerDraft.workRefKind = 'github_issue';
    workerDraft.workRefKey = '#5771';
    const workerPayload = buildPayloadFromDraft(workerDraft, WORKERS);
    expect(workerPayload.executor.executor_type).toBe(WORKER_EXECUTOR_TYPE);
    expect(workerPayload.placement_policy.kind).toBe('project_location_affinity');
    expect('model' in (workerPayload.executor.config as Record<string, unknown>)).toBe(false);
    expect('account_ref' in (workerPayload.executor.config as Record<string, unknown>)).toBe(false);

    const submitDraft = {
      ...workerDraft,
      executionType: 'session_submit_execution' as const,
      targetSession: 'review',
      targetInstanceId: 'inst-9',
      prompt: 'Summarize diff',
    };
    const submitPayload = buildPayloadFromDraft(submitDraft, WORKERS);
    expect(submitPayload.executor.executor_type).toBe(SESSION_SUBMIT_EXECUTOR_TYPE);
    expect(submitPayload.placement_policy).toEqual({
      kind: 'session_affinity',
      agent_id: 'agent-a',
      session_name: 'review',
      instance_id: 'inst-9',
    });
    expect('model' in (submitPayload.executor.config as Record<string, unknown>)).toBe(false);
  });

  it('derives desired vs observed status honestly', () => {
    const ready = sampleWorkerSummary();
    expect(deriveTimerStatus(ready.timer, ready.assignment, true).isReady).toBe(true);
    expect(deriveTimerStatus(ready.timer, ready.assignment, false).label).toMatch(/Agent offline/);
    expect(deriveTimerStatus(ready.timer, { ...ready.assignment!, deployment_status: 'blocked' }, true).tone).toBe('danger');
    expect(deriveTimerStatus(ready.timer, { ...ready.assignment!, applied_revision: 1 }, true).label).toMatch(/Pending/);
    expect(deriveTimerStatus(sampleWorkerSummary({}, false).timer, ready.assignment, true).label).toBe('Paused');
  });

  it('round-trips definitions, summarizes lineage, formats local once schedule, and filters', () => {
    const s = sampleWorkerSummary();
    const roundTripped = draftFromDefinition(s.timer);
    expect(roundTripped.executionType).toBe('worker_execution');
    expect(roundTripped.workerId).toBe('worker-audit');
    expect(roundTripped.timeHHMM).toBe('09:00');
    expect(executionLineageSummary(s.timer, s.assignment)).toContain('worker-audit@r3');
    expect(parseWorkerExecutionConfig(s.timer.executor.config)?.version_mode).toBe('follow_latest');
    expect(parseSessionSubmitExecutionConfig({ target_session: 's1', target_instance_id: 'i1', prompt: 'hi' })?.target_session).toBe('s1');
    expect(formatScheduleLabel(s.timer.schedule)).toContain('Asia/Shanghai');
    expect(formatScheduleLabel({ kind: 'interval', every_seconds: 3600 })).toBe('Every hour');
    expect(formatScheduleLabel({ kind: 'once', run_at_ms: 1_735_200_000_000 })).toContain('local TZ');
    expect(filterTimers([s], 'worker-audit@r3', 'worker_execution', () => true)).toHaveLength(1);
    expect(filterTimers([s], '', 'session_submit_execution', () => true)).toHaveLength(0);
    expect(filterTimers([s], '', 'pending', () => false)).toHaveLength(1);
  });

  it('computes run duration, drill-down targets, failure summary lines, unavailable notices, and log filters (#5773)', () => {
    expect(
      formatRunDuration({
        created_at_ms: 1000,
        started_at_ms: 1000,
        finished_at_ms: 15_300,
        updated_at_ms: 15_300,
        status: 'completed',
      }),
    ).toBe('14.3s');
    expect(
      formatRunDuration({
        created_at_ms: 1000,
        started_at_ms: 1000,
        updated_at_ms: 10_000,
        status: 'running',
      }),
    ).toBe('running · 9.0s');

    expect(splitFailureSummaryLines('err\nctx1\nctx2\nctx3\nctx4')).toEqual(['err', 'ctx1', 'ctx2', 'ctx3']);

    expect(
      getRunDrillDown({ status: 'running', cleanup_status: 'pending', session_name: 'wk-1', conversation_id: 'c-1' })?.kind,
    ).toBe('open_session');
    expect(
      getRunDrillDown({ status: 'completed', cleanup_status: 'retained', session_name: 'wk-1', conversation_id: 'c-1' })?.kind,
    ).toBe('open_session');
    expect(
      getRunDrillDown({ status: 'completed', cleanup_status: 'reclaimed', session_name: 'wk-1', conversation_id: 'c-1' })?.kind,
    ).toBe('view_conversation');
    expect(
      getRunDrillDown({ status: 'completed', cleanup_status: 'reclaimed', session_name: 'wk-1', conversation_id: null }),
    ).toBeNull();

    expect(formatStepDeltaMs(null, 1000)).toBe('+0.0s');
    expect(formatStepDeltaMs(1000, 1250)).toBe('+250ms');
    expect(formatStepDeltaMs(1000, 3500)).toBe('+2.5s');

    expect(formatUnavailableNotice('agent_offline').title).toMatch(/Agent offline/i);
    expect(formatUnavailableNotice('pruned_locally').title).toMatch(/Pruned locally/i);
    expect(formatUnavailableNotice('capability_unavailable').title).toMatch(/upgrade required/i);
    expect(formatUnavailableNotice('not_found').title).toMatch(/Unavailable on Agent/i);

    expect(formatTimelineStageLabel('trigger_received')).toBe('Trigger received');
    expect(formatTimelineStageLabel('policy_checked')).toBe('Policy checked');
    expect(formatTimelineStageLabel('prepared')).toBe('Prepared');
    expect(formatTimelineStageLabel('session_ready')).toBe('Session ready');
    expect(formatTimelineStageLabel('prompt_submitted')).toBe('Prompt submitted');
    expect(formatTimelineStageLabel('event_observed')).toBe('Event observed');
    expect(formatTimelineStageLabel('user_action')).toBe('User action');
    expect(formatTimelineStageLabel('timeout_triggered')).toBe('Timeout triggered');
    expect(formatTimelineStageLabel('finalized')).toBe('Finalized');
    expect(formatTimelineStageLabel('custom_stage')).toBe('custom_stage');
    expect(formatRunDuration({ created_at_ms: 0, started_at_ms: 0, finished_at_ms: 450, updated_at_ms: 450, status: 'completed' })).toBe('450ms');
    expect(formatRunDuration({ created_at_ms: 0, started_at_ms: 0, finished_at_ms: 125_000, updated_at_ms: 125_000, status: 'completed' })).toBe('2m 5s');

    const chunks = [
      { level: 'info', stage: 'prepared', message: 'env_keys=[API_KEY]', text: '[t] [prepared] [info] env_keys=[API_KEY]' },
      { level: 'error', stage: 'session_ready', message: 'missing key', text: '[t] [session_ready] [error] missing key' },
    ];
    expect(filterLogChunks(chunks, 'error', '')).toHaveLength(1);
    expect(filterLogChunks(chunks, 'all', 'env_keys')).toHaveLength(1);
  });
});
