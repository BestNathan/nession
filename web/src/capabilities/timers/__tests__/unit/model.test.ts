import { describe, expect, it } from 'vitest';
import {
  buildPayloadFromDraft,
  createDefaultTimerDraft,
  deriveTimerStatus,
  draftFromDefinition,
  filterTimers,
  formatScheduleLabel,
  parseSessionExecutorConfig,
  validateTimerDraft,
} from '../../model';
import type { TimerSummary } from '../../TimerPlugin';

function sampleSummary(overrides: Partial<TimerSummary['assignment']> = {}, enabled = true): TimerSummary {
  return {
    timer: {
      timer_id: 'timer-1',
      owner: { kind: 'project', project_id: 'nession' },
      name: 'Audit',
      description: 'Read-only health check',
      schedule: { kind: 'cron', expression: '0 9 * * *', timezone: 'Asia/Shanghai' },
      executor: {
        executor_type: 'session',
        executor_version: 1,
        config_revision: 1,
        config: {
          mode: 'new_session',
          prompt: 'Inspect repo health',
          project_id: 'nession',
          provider_id: 'claude-code',
          model: 'sonnet-4',
          sandbox_profile: 'read_only',
          permission_scope: 'read_only',
          cleanup_policy: 'reclaim_on_success',
        },
      },
      placement_policy: { kind: 'agent', agent_id: 'agent-a' },
      execution_policy: {
        connectivity_mode: { kind: 'online_required' },
        overlap: { kind: 'skip' },
        timeout_seconds: 300,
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
      updated_at_ms: 1,
      ...overrides,
    },
  };
}

describe('timer model', () => {
  it('validates names, HH:MM, prompt, existing vs new mode, and agy sandbox cap', () => {
    const base = createDefaultTimerDraft({ agentId: 'agent-a', projectId: 'nession' });
    expect(validateTimerDraft(base)).toMatch(/Name is required/);

    base.name = 'Health check';
    base.timeHHMM = '99:99';
    expect(validateTimerDraft(base)).toMatch(/HH:MM/);

    base.timeHHMM = '09:30';
    expect(validateTimerDraft(base)).toMatch(/Prompt/);

    base.prompt = 'Audit repo';
    expect(validateTimerDraft(base)).toBeNull();

    // agy forbids explicit sandbox override
    expect(
      validateTimerDraft({ ...base, providerId: 'agy', sandboxProfile: 'read_only' }),
    ).toMatch(/sandbox_profile/);
    expect(
      validateTimerDraft({ ...base, providerId: 'agy', sandboxProfile: '' }),
    ).toBeNull();

    // cross-project refused
    expect(
      validateTimerDraft({ ...base, ownerKind: 'project', ownerId: 'nession', projectId: 'other' }),
    ).toMatch(/different Project/);

    // existing session requires both name and instance_id
    expect(
      validateTimerDraft({ ...base, sessionMode: 'existing_session', targetSession: '', targetInstanceId: '' }),
    ).toMatch(/instance_id/);
    expect(
      validateTimerDraft({ ...base, sessionMode: 'existing_session', targetSession: 'dev', targetInstanceId: 'i1' }),
    ).toBeNull();
  });

  it('builds session v1 payload forcing retain_always on existing_session and null sandbox on agy', () => {
    const existing = createDefaultTimerDraft({
      agentId: 'agent-a',
      projectId: 'nession',
      sessionName: 'dev',
      instanceId: 'inst-1',
    });
    existing.name = 'Review';
    existing.prompt = 'Review PR';
    existing.sessionMode = 'existing_session';
    existing.cleanupPolicy = 'reclaim_on_success';
    const existingPayload = buildPayloadFromDraft(existing);
    expect(existingPayload.executor.config.cleanup_policy).toBe('retain_always');

    const agyDraft = createDefaultTimerDraft({ agentId: 'agent-a', projectId: 'nession' });
    agyDraft.name = 'Agy audit';
    agyDraft.prompt = 'Audit';
    agyDraft.providerId = 'agy';
    agyDraft.sandboxProfile = 'read_only';
    const agyPayload = buildPayloadFromDraft(agyDraft);
    expect(agyPayload.executor.config.sandbox_profile).toBeNull();
  });

  it('derives desired vs observed status honestly', () => {
    const ready = sampleSummary();
    expect(deriveTimerStatus(ready.timer, ready.assignment, true).isReady).toBe(true);
    expect(deriveTimerStatus(ready.timer, ready.assignment, false).label).toMatch(/Agent offline/);
    expect(deriveTimerStatus(ready.timer, { ...ready.assignment!, deployment_status: 'blocked' }, true).tone).toBe('danger');
    expect(deriveTimerStatus(ready.timer, { ...ready.assignment!, applied_revision: 1 }, true).label).toMatch(/Pending/);
    expect(deriveTimerStatus(sampleSummary({}, false).timer, ready.assignment, true).label).toBe('Paused');
  });

  it('round-trips definition to draft, formats schedules, and filters', () => {
    const s = sampleSummary();
    const roundTripped = draftFromDefinition(s.timer);
    expect(roundTripped.timeHHMM).toBe('09:00');
    expect(formatScheduleLabel(s.timer.schedule)).toContain('Asia/Shanghai');
    expect(formatScheduleLabel({ kind: 'interval', every_seconds: 3600 })).toBe('Every hour');
    expect(parseSessionExecutorConfig(s.timer.executor.config)?.mode).toBe('new_session');
    expect(filterTimers([s], 'audit', 'new_session', () => true)).toHaveLength(1);
    expect(filterTimers([s], 'missing', 'all', () => true)).toHaveLength(0);
    expect(filterTimers([s], '', 'pending', () => false)).toHaveLength(1);
  });
});
