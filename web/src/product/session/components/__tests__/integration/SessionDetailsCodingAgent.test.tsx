import { beforeEach, describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import type { SessionExecutionProjection } from '@/generated/protocol/core/server-session-event-list/v1';
import type { DomainState } from '@/product/session/model/domainState';
import type { Session } from '@/types';

vi.mock('@/product/session', () => ({
  sessionsApi: {
    getMetadata: vi.fn(async () => ({ success: false, error: 'unavailable' })),
    updateMetadata: vi.fn(),
    connectionRevision: vi.fn(() => 1),
    onConnectionChange: vi.fn(() => () => {}),
  },
}));

import { SessionDetails } from '@/product/session/components/SessionDetails';
import {
  SessionAttentionContext,
  type SessionAttentionContextValue,
} from '@/product/session/hooks/sessionAttentionState';
import { resetSessionMetadataCache } from '@/product/session/state/metadata';

const baseSession: Session = {
  session_id: 'devbox-01:work',
  agent_id: 'devbox-01',
  session_name: 'work',
  status: 'active',
  window_count: 1,
  attached_clients: 0,
  instance_id: '11111111-1111-4111-8111-111111111111',
  last_activity: '2026-12-25T12:00:00Z',
};

const onlineState: DomainState = {
  agent: { channel: 'online', copy: null },
  session: { channel: 'active', copy: null },
  attachment: { channel: 'detached', copy: null },
};

const offlineState: DomainState = {
  agent: { channel: 'offline', copy: null },
  session: { channel: 'active', copy: null },
  attachment: { channel: 'detached', copy: null },
};

function renderWithAttention(
  session: Session,
  state: DomainState,
  executionBySession = new Map<string, SessionExecutionProjection>(),
) {
  const ctx: SessionAttentionContextValue = {
    openAttentionBySession: new Map(),
    executionBySession,
    projectAttentionCounts: [],
    acknowledgedRefs: new Set(),
    attentionSectionActive: false,
    streamStale: false,
    acknowledgeRequest: async () => {},
    dismissRequest: async () => {},
  };
  return render(
    <SessionAttentionContext.Provider value={ctx}>
      <SessionDetails session={session} state={state} />
    </SessionAttentionContext.Provider>,
  );
}

beforeEach(() => {
  resetSessionMetadataCache();
});

describe('SessionDetails Coding Agent binding (#5707)', () => {
  it('omits the Coding Agent section when no binding projection is present', () => {
    renderWithAttention(baseSession, onlineState);
    expect(screen.queryByTestId('session-coding-agent-section')).not.toBeInTheDocument();
  });

  it('renders verified binding facts from session.coding_agent_binding', () => {
    renderWithAttention(
      {
        ...baseSession,
        coding_agent_binding: {
          provider_id: 'claude-code',
          binding_state: 'verified',
          conversation_id: '12345678-aaaa-4bbb-cccc-999988887777',
          storage_scope_id: 'scope-1',
          last_verified_conversation_id: '12345678-aaaa-4bbb-cccc-999988887777',
          last_verified_storage_scope_id: 'scope-1',
          runtime_instance_id: 'rt-1',
          activity: 'busy',
          waiting_reason: null,
          binding_reason: null,
          control_mode: 'observation_only',
          freshness: 'current',
          updated_at_ms: 1000,
        },
      },
      onlineState,
    );

    expect(screen.getByTestId('session-coding-agent-section')).toBeInTheDocument();
    expect(screen.getByTestId('session-binding-provider')).toHaveTextContent('claude-code');
    expect(screen.getByTestId('session-binding-state')).toHaveTextContent('verified');
    expect(screen.getByTestId('session-binding-activity')).toHaveTextContent('busy');
    expect(screen.getByTestId('session-binding-freshness')).toHaveTextContent('current');
    expect(screen.getByTestId('session-binding-conversation')).toHaveTextContent('12345678…7777');
    expect(screen.queryByTestId('session-binding-last-verified')).not.toBeInTheDocument();
  });

  it('degrades freshness to stale when offline and surfaces last verified ID after invalidation', () => {
    renderWithAttention(
      {
        ...baseSession,
        coding_agent_binding: {
          provider_id: 'agy',
          binding_state: 'unbound',
          conversation_id: null,
          storage_scope_id: null,
          last_verified_conversation_id: 'abcdef01-2345-4678-9abc-def012345678',
          last_verified_storage_scope_id: 'scope-agy',
          runtime_instance_id: 'rt-agy',
          activity: 'unknown',
          waiting_reason: null,
          binding_reason: 'shared_server_hook_crosstalk_fenced',
          control_mode: 'observation_only',
          freshness: 'current',
          updated_at_ms: 2000,
        },
      },
      offlineState,
    );

    expect(screen.getByTestId('session-binding-state')).toHaveTextContent(
      'unbound (shared_server_hook_crosstalk_fenced)',
    );
    expect(screen.getByTestId('session-binding-freshness')).toHaveTextContent('stale');
    expect(screen.queryByTestId('session-binding-conversation')).not.toBeInTheDocument();
    expect(screen.getByTestId('session-binding-last-verified')).toHaveTextContent('abcdef01…5678');
  });

  it('ignores stale SSE execution binding projections from a previous Session incarnation', () => {
    const staleExec = new Map<string, SessionExecutionProjection>([
      [
        baseSession.session_id,
        {
          agent_id: baseSession.agent_id,
          session_id: baseSession.session_id,
          instance_id: '99999999-9999-4999-8999-999999999999',
          execution: 'running',
          provider_id: 'codex',
          provenance: 'native',
          updated_at_ms: 3000,
          last_meaningful_at_ms: 3000,
          coding_agent_binding: {
            provider_id: 'codex',
            binding_state: 'verified',
            conversation_id: 'old-incarnation-conv-id-1234567890',
            activity: 'busy',
            freshness: 'current',
            updated_at_ms: 3000,
          },
        },
      ],
    ]);

    renderWithAttention(baseSession, onlineState, staleExec);
    expect(screen.queryByTestId('session-coding-agent-section')).not.toBeInTheDocument();
  });
});
