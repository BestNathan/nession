import { describe, expect, it, vi, beforeEach } from 'vitest';
import { act, renderHook } from '@testing-library/react';
import { useAgentShell } from '@/app/useAgentShell';
import { agentsApi } from '@/product/agent';
import type { useShellState } from '@/app/useShellState';
import type { Agent } from '@/types';
import type { AgentRemovePreviewResponse, AgentRemoveResponse } from '@/product/agent/types';

vi.mock('@/product/agent', () => ({
  agentsApi: {
    previewRemoveAgent: vi.fn(),
    removeAgent: vi.fn(),
  },
}));

const sampleAgent: Agent = {
  agent_id: 'retired-box',
  hostname: 'retired-box.old',
  display_name: 'Retired Box',
  ip_address: '10.0.9.40',
  port: 19091,
  status: 'offline',
  session_count: 0,
  last_heartbeat: '2026-08-29T04:00:00Z',
};

const previewRes: AgentRemovePreviewResponse = {
  agent_id: 'retired-box',
  display_name: 'Retired Box',
  hostname: 'retired-box.old',
  status: 'offline',
  registry_revision: 5,
  connectivity_generation: 1,
  permitted: true,
  blockers: [],
  historical_records_preserved: true,
  scope_summary: 'Registry only.',
};

const removeRes: AgentRemoveResponse = {
  success: true,
  agent_id: 'retired-box',
  committed_revision: 6,
  fenced_through_generation: 1,
  idempotency_key: 'rm-1',
  replayed: false,
  historical_records_preserved: true,
};

function makeState(overrides?: Partial<ReturnType<typeof useShellState>>) {
  return {
    selectedAgentId: 'retired-box',
    handleSelectAgent: vi.fn(),
    handleCloseAgent: vi.fn(),
    handleCloseProject: vi.fn(),
    data: {
      agents: [sampleAgent],
      refreshAgents: vi.fn().mockResolvedValue(undefined),
    },
    ...overrides,
  } as unknown as ReturnType<typeof useShellState>;
}

describe('useAgentShell', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('opens details, starts removal, cancels removal, and closes details', () => {
    const state = makeState();
    const { result } = renderHook(() => useAgentShell(state));

    act(() => result.current.onOpenDetails(sampleAgent));
    expect(state.handleSelectAgent).toHaveBeenCalledWith('retired-box');
    expect(result.current.removalIntentAgentId).toBeNull();

    act(() => result.current.onStartRemove(sampleAgent));
    expect(result.current.removalIntentAgentId).toBe('retired-box');

    act(() => result.current.onCancelRemove());
    expect(result.current.removalIntentAgentId).toBeNull();

    act(() => result.current.onCloseDetails());
    expect(state.handleCloseAgent).toHaveBeenCalledTimes(1);
  });

  it('closes overlays and bumps filter nonce on onViewSessions', () => {
    const state = makeState();
    const { result } = renderHook(() => useAgentShell(state));

    act(() => result.current.onViewSessions(sampleAgent));
    expect(state.handleCloseAgent).toHaveBeenCalledTimes(1);
    expect(state.handleCloseProject).toHaveBeenCalledTimes(1);
    expect(result.current.agentFilterRequest).toEqual({ agentId: 'retired-box', nonce: 1 });

    act(() => result.current.onViewSessions(sampleAgent));
    expect(result.current.agentFilterRequest).toEqual({ agentId: 'retired-box', nonce: 2 });
  });

  it('delegates preview and commits removal with captured label and agent refresh', async () => {
    vi.mocked(agentsApi.previewRemoveAgent).mockResolvedValue(previewRes);
    vi.mocked(agentsApi.removeAgent).mockResolvedValue(removeRes);

    const state = makeState();
    const { result } = renderHook(() => useAgentShell(state));

    await expect(result.current.onPreviewRemove('retired-box')).resolves.toEqual(previewRes);
    expect(agentsApi.previewRemoveAgent).toHaveBeenCalledWith('retired-box');

    await act(async () => {
      await result.current.onConfirmRemove({
        agent_id: 'retired-box',
        expected_revision: 5,
        expected_connectivity_generation: 1,
        idempotency_key: 'rm-1',
      });
    });

    expect(result.current.committedRemoval).toEqual(removeRes);
    expect(result.current.committedAgentLabel).toBe('Retired Box');
    expect(result.current.removalIntentAgentId).toBeNull();
    expect(state.data.refreshAgents).toHaveBeenCalledTimes(1);
  });

  it('falls back to agent_id when committed agent is already absent from list', async () => {
    vi.mocked(agentsApi.removeAgent).mockResolvedValue(removeRes);
    const state = makeState({ data: { agents: [], refreshAgents: vi.fn() } as never });
    const { result } = renderHook(() => useAgentShell(state));

    await act(async () => {
      await result.current.onConfirmRemove({
        agent_id: 'retired-box',
        expected_revision: 5,
        expected_connectivity_generation: 1,
        idempotency_key: 'rm-1',
      });
    });

    expect(result.current.committedAgentLabel).toBe('retired-box');
  });
});
