import { describe, expect, it } from 'vitest';
import {
  projectOrthogonalSessionStatus,
  resolveSessionCodingAgentBinding,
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
  last_heartbeat: '2026-12-25T12:00:00Z',
};

const BASE_SESSION: Session = {
  session_id: 'devbox-01:work',
  agent_id: 'devbox-01',
  session_name: 'work',
  status: 'active',
  window_count: 1,
  attached_clients: 0,
  foreground_command: 'zsh',
  instance_id: '11111111-1111-4111-8111-111111111111',
  last_activity: '2026-12-25T12:00:00Z',
  coding_agent_binding: {
    provider_id: 'agy',
    binding_state: 'verified',
    conversation_id: 'conv-live-1',
    storage_scope_id: 'scope-agy',
    last_verified_conversation_id: 'conv-live-1',
    last_verified_storage_scope_id: 'scope-agy',
    runtime_instance_id: 'rt-1',
    activity: 'busy',
    waiting_reason: null,
    binding_reason: null,
    control_mode: 'observation_only',
    freshness: 'current',
    updated_at_ms: 1000,
  },
};

describe('Coding Agent binding projection parity (#5707)', () => {
  it('prefers matching SSE execution binding, fences incarnations, and degrades freshness offline', () => {
    const online = resolveSessionCodingAgentBinding(BASE_SESSION, new Map(), true);
    expect(online?.freshness).toBe('current');
    expect(online?.conversation_id).toBe('conv-live-1');

    const offline = resolveSessionCodingAgentBinding(BASE_SESSION, new Map(), false);
    expect(offline?.freshness).toBe('stale');
    expect(offline?.last_verified_conversation_id).toBe('conv-live-1');

    const status = projectOrthogonalSessionStatus({
      session: BASE_SESSION,
      agent: ONLINE_AGENT,
      staleAgentIds: new Set(),
      serverConnected: true,
      openAttentionBySession: new Map(),
      executionBySession: new Map(),
    });
    expect(status.provider).toBe('agy');
    expect(status.execution).toBe('running');

    const staleExec = new Map<string, SessionExecutionProjection>([
      [
        BASE_SESSION.session_id,
        {
          agent_id: BASE_SESSION.agent_id,
          session_id: BASE_SESSION.session_id,
          instance_id: '99999999-9999-4999-8999-999999999999',
          execution: 'idle',
          provider_id: 'codex',
          provenance: 'native',
          updated_at_ms: 2000,
          last_meaningful_at_ms: 2000,
          coding_agent_binding: {
            provider_id: 'codex',
            binding_state: 'verified',
            conversation_id: 'conv-stale-incarnation',
            activity: 'idle',
            freshness: 'current',
            updated_at_ms: 2000,
          },
        },
      ],
    ]);
    const fenced = resolveSessionCodingAgentBinding(BASE_SESSION, staleExec, true);
    expect(fenced?.provider_id).toBe('agy');
    expect(fenced?.conversation_id).toBe('conv-live-1');

    const matchingExec = new Map<string, SessionExecutionProjection>([
      [
        BASE_SESSION.session_id,
        {
          agent_id: BASE_SESSION.agent_id,
          session_id: BASE_SESSION.session_id,
          instance_id: BASE_SESSION.instance_id!,
          execution: 'unknown',
          provider_id: 'claude-code',
          provenance: 'native',
          updated_at_ms: 3000,
          last_meaningful_at_ms: 3000,
          coding_agent_binding: {
            provider_id: 'claude-code',
            binding_state: 'verified',
            conversation_id: 'conv-live-2',
            activity: 'waiting',
            waiting_reason: 'permission_required',
            freshness: 'current',
            updated_at_ms: 3000,
          },
        },
      ],
    ]);
    const liveStatus = projectOrthogonalSessionStatus({
      session: BASE_SESSION,
      agent: ONLINE_AGENT,
      staleAgentIds: new Set(),
      serverConnected: true,
      openAttentionBySession: new Map(),
      executionBySession: matchingExec,
    });
    expect(liveStatus.provider).toBe('claude-code');
    expect(liveStatus.execution).toBe('waiting');
  });
});
