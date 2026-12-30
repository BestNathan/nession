import { describe, expect, it } from 'vitest';
import {
  projectOrthogonalSessionStatus,
  resolveSessionRowActivity,
} from '@/product/session/model/sessionAttention';
import type { SessionExecutionProjection } from '@/generated/protocol/core/server-session-event-list/v1';
import type { Agent, Session } from '@/types';

const ONLINE_AGENT: Agent = {
  agent_id: 'devbox-01',
  hostname: 'devbox-01',
  display_name: 'devbox-01',
  ip_address: '10.0.0.1',
  port: 19091,
  status: 'online',
  session_count: 1,
  last_heartbeat: '2026-09-01T08:00:00Z',
  registered_at: '2026-08-01T00:00:00Z',
};

const FENCED_AGY_SESSION: Session = {
  session_id: 'devbox-01:agy-fenced',
  agent_id: 'devbox-01',
  session_name: 'agy-fenced',
  status: 'active',
  window_count: 1,
  attached_clients: 0,
  foreground_command: 'agy',
  last_activity: '2026-09-01T08:00:00Z',
  instance_id: 'inst-agy-1',
  coding_agent_binding: {
    provider_id: 'agy',
    binding_state: 'fenced',
    activity: 'unknown',
    binding_reason: 'shared_server_hook_crosstalk_fenced',
    control_mode: 'observation_only',
    freshness: 'current',
    updated_at_ms: 1000,
  },
};

function makeExecution(
  overrides: Partial<SessionExecutionProjection> = {},
): SessionExecutionProjection {
  return {
    agent_id: FENCED_AGY_SESSION.agent_id,
    session_id: FENCED_AGY_SESSION.session_id,
    instance_id: FENCED_AGY_SESSION.instance_id!,
    execution: 'running',
    provider_id: 'agy',
    provenance: 'native',
    updated_at_ms: 2000,
    last_meaningful_at_ms: 2000,
    ...overrides,
  };
}

describe('sessionActivityProjection (#5807 SC-06)', () => {
  it('prevents generic shell running claims from spinning a live fenced AGY session', () => {
    const shellRunning = makeExecution({
      provider_id: 'shell',
      provenance: 'observed',
      execution: 'running',
    });

    expect(
      resolveSessionRowActivity({
        session: FENCED_AGY_SESSION,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: shellRunning,
      }),
    ).toEqual({ state: 'unknown', attention: null, stale: false });

    expect(
      projectOrthogonalSessionStatus({
        session: FENCED_AGY_SESSION,
        agent: ONLINE_AGENT,
        staleAgentIds: new Set(),
        serverConnected: true,
        openAttentionBySession: new Map(),
        executionBySession: new Map([[FENCED_AGY_SESSION.session_id, shellRunning]]),
      }).execution,
    ).toBe('unknown');
  });

  it('lets authoritative agy or osc7501 execution projections drive every state over a fenced binding', () => {
    const cases: Array<{
      provider_id: string;
      execution: SessionExecutionProjection['execution'];
      expected: ReturnType<typeof resolveSessionRowActivity>;
    }> = [
      {
        provider_id: 'agy',
        execution: 'running',
        expected: { state: 'working', attention: null, stale: false },
      },
      {
        provider_id: 'osc7501',
        execution: 'running',
        expected: { state: 'working', attention: null, stale: false },
      },
      {
        provider_id: 'osc7501',
        execution: 'idle',
        expected: { state: 'idle', attention: null, stale: false },
      },
      {
        provider_id: 'agy',
        execution: 'completed',
        expected: { state: 'idle', attention: null, stale: false },
      },
      {
        provider_id: 'osc7501',
        execution: 'waiting',
        expected: { state: 'working', attention: 'input_required', stale: false },
      },
      {
        provider_id: 'agy',
        execution: 'failed',
        expected: { state: 'failed', attention: null, stale: false },
      },
      {
        provider_id: 'osc7501',
        execution: 'unknown',
        expected: { state: 'unknown', attention: null, stale: false },
      },
    ];

    for (const tc of cases) {
      expect(
        resolveSessionRowActivity({
          session: FENCED_AGY_SESSION,
          agentChannel: 'online',
          serverConnected: true,
          executionProjection: makeExecution({
            provider_id: tc.provider_id,
            execution: tc.execution,
          }),
        }),
      ).toEqual(tc.expected);
    }
  });

  it('prefers verified coding_agent_binding activity over stale generic shell running claims', () => {
    const shellRunning = makeExecution({
      provider_id: 'shell',
      provenance: 'observed',
      execution: 'running',
    });

    const cases: Array<{
      activity: 'idle' | 'busy' | 'waiting';
      expectedExecution: 'idle' | 'running' | 'waiting';
      expectedRow: ReturnType<typeof resolveSessionRowActivity>;
    }> = [
      {
        activity: 'idle',
        expectedExecution: 'idle',
        expectedRow: { state: 'idle', attention: null, stale: false },
      },
      {
        activity: 'busy',
        expectedExecution: 'running',
        expectedRow: { state: 'working', attention: null, stale: false },
      },
      {
        activity: 'waiting',
        expectedExecution: 'waiting',
        expectedRow: { state: 'working', attention: 'input_required', stale: false },
      },
    ];

    for (const tc of cases) {
      const verifiedSession: Session = {
        ...FENCED_AGY_SESSION,
        coding_agent_binding: {
          ...FENCED_AGY_SESSION.coding_agent_binding!,
          binding_state: 'verified',
          conversation_id: 'conv-1',
          activity: tc.activity,
        },
      };

      expect(
        projectOrthogonalSessionStatus({
          session: verifiedSession,
          agent: ONLINE_AGENT,
          staleAgentIds: new Set(),
          serverConnected: true,
          openAttentionBySession: new Map(),
          executionBySession: new Map([[verifiedSession.session_id, shellRunning]]),
        }).execution,
      ).toBe(tc.expectedExecution);

      expect(
        resolveSessionRowActivity({
          session: verifiedSession,
          agentChannel: 'online',
          serverConnected: true,
          executionProjection: shellRunning,
        }),
      ).toEqual(tc.expectedRow);
    }
  });

  it('always returns stale unknown when agent is offline/error or server is disconnected', () => {
    const running = makeExecution({ provider_id: 'agy', execution: 'running' });

    expect(
      resolveSessionRowActivity({
        session: FENCED_AGY_SESSION,
        agentChannel: 'offline',
        serverConnected: true,
        executionProjection: running,
        hasOpenAttention: true,
      }),
    ).toEqual({ state: 'unknown', attention: null, stale: true });

    expect(
      resolveSessionRowActivity({
        session: FENCED_AGY_SESSION,
        agentChannel: 'error',
        serverConnected: true,
        executionProjection: running,
      }),
    ).toEqual({ state: 'unknown', attention: null, stale: true });

    expect(
      resolveSessionRowActivity({
        session: FENCED_AGY_SESSION,
        agentChannel: 'online',
        serverConnected: false,
        executionProjection: running,
        hasOpenAttention: true,
      }),
    ).toEqual({ state: 'unknown', attention: null, stale: true });
  });

  it('surfaces open attention without fabricating working when execution is unknown', () => {
    expect(
      resolveSessionRowActivity({
        session: FENCED_AGY_SESSION,
        agentChannel: 'online',
        serverConnected: true,
        hasOpenAttention: true,
      }),
    ).toEqual({ state: 'unknown', attention: 'input_required', stale: false });

    expect(
      resolveSessionRowActivity({
        session: FENCED_AGY_SESSION,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: makeExecution({ provider_id: 'agy', execution: 'idle' }),
        hasOpenAttention: true,
      }),
    ).toEqual({ state: 'idle', attention: 'input_required', stale: false });

    expect(
      resolveSessionRowActivity({
        session: FENCED_AGY_SESSION,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: makeExecution({ provider_id: 'agy', execution: 'failed' }),
        hasOpenAttention: true,
      }),
    ).toEqual({ state: 'failed', attention: 'input_required', stale: false });
  });

  it('ignores stale execution projections from a prior Session incarnation', () => {
    const staleIncarnation = makeExecution({
      instance_id: 'inst-old',
      provider_id: 'agy',
      execution: 'running',
    });

    expect(
      resolveSessionRowActivity({
        session: FENCED_AGY_SESSION,
        agentChannel: 'online',
        serverConnected: true,
        executionProjection: staleIncarnation,
      }),
    ).toEqual({ state: 'unknown', attention: null, stale: false });
  });
});
