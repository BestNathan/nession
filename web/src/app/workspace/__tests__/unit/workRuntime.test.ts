import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Session } from '@/types';

const githubApi = {
  repository: vi.fn(),
  issues: vi.fn(),
  issueDetail: vi.fn(),
};

const codingAgentApi = {
  supportsUnifiedProtocol: vi.fn(),
  providersV3: vi.fn(),
  providers: vi.fn(),
  statusV2: vi.fn(),
  submitV2: vi.fn(),
  status: vi.fn(),
  submit: vi.fn(),
};

vi.mock('@/capabilities/git', () => ({ githubApi }));
vi.mock('@/capabilities/coding-agent', () => ({ codingAgentApi }));

const { buildWorkRuntimeBridge } = await import('../../workRuntime');

const SESSION_V2: Session = {
  agent_id: 'agent-1',
  session_id: 'agent-1:dev',
  session_name: 'dev',
  instance_id: 'inst-dev-01',
  server_instance_id: 'srv-01',
  status: 'active',
  window_count: 1,
  attached_clients: 1,
  last_activity: '2026-12-29T10:00:00Z',
};

const SESSION_NO_INC: Session = {
  ...SESSION_V2,
  instance_id: undefined,
};

const SESSION_LEGACY: Session = {
  ...SESSION_V2,
  server_instance_id: undefined,
};

describe('buildWorkRuntimeBridge', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('delegates refreshSessions and githubApi calls cleanly', async () => {
    githubApi.repository.mockResolvedValueOnce({ resolution: 'resolved' });
    githubApi.issues.mockResolvedValueOnce({ items: [] });
    githubApi.issueDetail.mockResolvedValueOnce({ issue: null });

    const onRefreshSessions = vi.fn();
    const bridge = buildWorkRuntimeBridge({ sessions: [SESSION_V2], onRefreshSessions });

    await bridge.refreshSessions?.();
    expect(onRefreshSessions).toHaveBeenCalledTimes(1);
    expect(buildWorkRuntimeBridge({ sessions: [] }).refreshSessions).toBeUndefined();

    await bridge.github.repository({ agent_id: 'agent-1', session: 'dev' });
    await bridge.github.issues({ agent_id: 'agent-1', session: 'dev' });
    await bridge.github.issueDetail({ agent_id: 'agent-1', session: 'dev', number: 2541 });
    expect(githubApi.issues).toHaveBeenCalledWith({
      agent_id: 'agent-1',
      session: 'dev',
      state: 'open',
    });
    expect(githubApi.issueDetail).toHaveBeenCalledWith({
      agent_id: 'agent-1',
      session: 'dev',
      number: 2541,
    });
  });

  it('lists providers via v3 for unified agents and v1 otherwise', async () => {
    const bridge = buildWorkRuntimeBridge({ sessions: [SESSION_V2] });

    codingAgentApi.supportsUnifiedProtocol.mockReturnValueOnce(true);
    codingAgentApi.providersV3.mockResolvedValueOnce({
      providers: [{ provider_id: 'claude-code', display_name: 'Claude Code', extra: 1 }],
    });
    expect(await bridge.codingAgent.listProviders('agent-1')).toEqual([
      { provider_id: 'claude-code', display_name: 'Claude Code' },
    ]);

    codingAgentApi.supportsUnifiedProtocol.mockReturnValueOnce(false);
    codingAgentApi.providers.mockResolvedValueOnce({
      result: [{ provider_id: 'codex', display_name: 'Codex' }],
    });
    expect(await bridge.codingAgent.listProviders('agent-1')).toEqual([
      { provider_id: 'codex', display_name: 'Codex' },
    ]);
  });

  it('fails closed when target Session lacks instance_id or dispatch throws', async () => {
    const bridge = buildWorkRuntimeBridge({ sessions: [SESSION_NO_INC] });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_NO_INC,
        providerId: 'claude-code',
        prompt: 'go',
      }),
    ).toEqual({
      ok: false,
      code: 'missing_incarnation',
      message: 'Target Session has no verified incarnation instance_id.',
    });

    codingAgentApi.supportsUnifiedProtocol.mockReturnValueOnce(true);
    codingAgentApi.statusV2.mockRejectedValueOnce(new Error('boom'));
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'go',
      }),
    ).toEqual({ ok: false, code: 'unavailable', message: 'boom' });

    codingAgentApi.supportsUnifiedProtocol.mockReturnValueOnce(true);
    codingAgentApi.statusV2.mockRejectedValueOnce('plain');
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'go',
      }),
    ).toEqual({ ok: false, code: 'unavailable', message: 'Coding Agent dispatch failed.' });
  });

  it('handles unified v2 status refusals, receipt failures, and accepted dispatch', async () => {
    const bridge = buildWorkRuntimeBridge({ sessions: [SESSION_V2] });
    codingAgentApi.supportsUnifiedProtocol.mockReturnValue(true);

    codingAgentApi.statusV2.mockResolvedValueOnce({ entries: [] });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'go',
      }),
    ).toMatchObject({ ok: false, code: 'runtime_not_running' });

    const baseEntry = {
      provider_id: 'claude-code',
      runtime_ref: { session_instance_id: 'inst-dev-01', runtime_generation: 2 },
      binding: { state: 'verified', conversation_ref: 'conv-1' },
      active_turn: { turn_id: 'turn-1' },
      revision: 3,
      state: 'idle',
      capabilities: [{ operation: 'submit_text', availability: 'available' }],
    };

    codingAgentApi.statusV2.mockResolvedValueOnce({
      entries: [{ ...baseEntry, state: 'working' }],
    });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'go',
      }),
    ).toMatchObject({ ok: false, code: 'runtime_busy' });

    codingAgentApi.statusV2.mockResolvedValueOnce({
      entries: [
        {
          ...baseEntry,
          capabilities: [
            {
              operation: 'submit_text',
              availability: 'blocked',
              reason_code: 'awaiting_permission',
              reason_detail: 'Needs approval',
            },
          ],
        },
      ],
    });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'go',
      }),
    ).toEqual({
      ok: false,
      code: 'awaiting_permission',
      message: 'Needs approval',
    });

    codingAgentApi.statusV2.mockResolvedValueOnce({ entries: [baseEntry] });
    codingAgentApi.submitV2.mockResolvedValueOnce({
      error: { code: 'rejected', message: 'Denied by runtime' },
      receipt: { transport_ack: 'admitted', native_submit: 'rejected' },
    });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'go',
      }),
    ).toEqual({ ok: false, code: 'rejected', message: 'Denied by runtime' });

    codingAgentApi.statusV2.mockResolvedValueOnce({ entries: [baseEntry] });
    codingAgentApi.submitV2.mockResolvedValueOnce({
      receipt: {
        transport_ack: 'admitted',
        native_submit: 'accepted',
        request_id: 'req_v2_1',
        recorded_at_ms: 1_767_000_500_000,
      },
    });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'hello',
      }),
    ).toEqual({
      ok: true,
      providerId: 'claude-code',
      operationRequestId: 'req_v2_1',
      outcomeLabel: 'Accepted',
      dispatchedAt: 1_767_000_500,
    });
    expect(codingAgentApi.submitV2).toHaveBeenLastCalledWith(
      expect.objectContaining({
        agent_id: 'agent-1',
        blocks: [{ block_kind: 'text', text: 'hello' }],
        envelope: expect.objectContaining({
          session_ref: {
            agent_id: 'agent-1',
            session: 'agent-1:dev',
            session_instance_id: 'inst-dev-01',
          },
          expected_conversation_ref: 'conv-1',
          expected_turn_ref: 'turn-1',
        }),
      }),
    );

    codingAgentApi.statusV2.mockResolvedValueOnce({ entries: [baseEntry] });
    codingAgentApi.submitV2.mockResolvedValueOnce({
      receipt: {
        transport_ack: 'admitted',
        execution_outcome: 'pending',
        native_submit: 'unknown',
        request_id: 'req_v2_pty_1',
        recorded_at_ms: 1_767_000_600_000,
      },
    });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'hello pty',
      }),
    ).toEqual({
      ok: true,
      providerId: 'claude-code',
      operationRequestId: 'req_v2_pty_1',
      outcomeLabel: 'InputDispatched',
      dispatchedAt: 1_767_000_600,
    });

    codingAgentApi.statusV2.mockResolvedValueOnce({ entries: [baseEntry] });
    codingAgentApi.submitV2.mockResolvedValueOnce({
      receipt: {
        transport_ack: 'admitted',
        execution_outcome: 'unknown',
        native_submit: 'unknown',
        request_id: 'req_v2_indet',
        recorded_at_ms: 1_767_000_601_000,
      },
    });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'indeterminate',
      }),
    ).toMatchObject({ ok: false, code: 'unknown' });

    codingAgentApi.statusV2.mockResolvedValueOnce({ entries: [baseEntry] });
    codingAgentApi.submitV2.mockResolvedValueOnce({
      receipt: {
        transport_ack: 'admitted',
        execution_outcome: 'pending',
        native_submit: 'unknown',
        error: { code: 'conflict', message: 'Receipt error' },
        request_id: 'req_v2_receipt_err',
        recorded_at_ms: 1_767_000_602_000,
      },
    });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'receipt error',
      }),
    ).toEqual({ ok: false, code: 'conflict', message: 'Receipt error' });

    codingAgentApi.statusV2.mockResolvedValueOnce({ entries: [baseEntry] });
    codingAgentApi.submitV2.mockResolvedValueOnce({
      receipt: {
        transport_ack: 'rejected',
        execution_outcome: 'pending',
        native_submit: 'unknown',
        request_id: 'req_v2_rejected_ack',
        recorded_at_ms: 1_767_000_603_000,
      },
    });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_V2,
        providerId: 'claude-code',
        prompt: 'rejected ack',
      }),
    ).toMatchObject({ ok: false, code: 'unknown' });
  });

  it('handles legacy v1 dispatch outcomes cleanly', async () => {
    const bridge = buildWorkRuntimeBridge({ sessions: [SESSION_LEGACY] });
    codingAgentApi.supportsUnifiedProtocol.mockReturnValue(false);

    codingAgentApi.status.mockResolvedValueOnce({ result: [] });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_LEGACY,
        providerId: 'claude-code',
        prompt: 'go',
      }),
    ).toMatchObject({ ok: false, code: 'runtime_not_running' });

    const present = {
      provider_id: 'claude-code',
      discovery: {
        state: 'present',
        observation: {
          activity: 'idle',
          binding: { state: 'unbound' },
          runtime_ref: { session_instance_id: 'inst-dev-01', runtime_instance_id: 'rt-1' },
        },
      },
    };

    codingAgentApi.status.mockResolvedValueOnce({
      result: [
        {
          ...present,
          discovery: {
            state: 'present',
            observation: { ...present.discovery.observation, activity: 'busy' },
          },
        },
      ],
    });
    expect(
      await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_LEGACY,
        providerId: 'claude-code',
        prompt: 'go',
      }),
    ).toMatchObject({ ok: false, code: 'runtime_busy' });

    for (const [outcome, expected] of [
      ['accepted', { ok: true, outcomeLabel: 'Accepted' }],
      ['input_dispatched', { ok: true, outcomeLabel: 'InputDispatched' }],
      ['refused_before_send', { ok: false, code: 'busy_pane' }],
      ['unknown', { ok: false, code: 'indeterminate' }],
    ] as const) {
      codingAgentApi.status.mockResolvedValueOnce({ result: [present] });
      codingAgentApi.submit.mockResolvedValueOnce({
        result:
          outcome === 'refused_before_send'
            ? { outcome, reason: 'busy_pane' }
            : { outcome },
      });
      const res = await bridge.codingAgent.dispatchPrompt({
        agentId: 'agent-1',
        session: SESSION_LEGACY,
        providerId: 'claude-code',
        prompt: 'go',
      });
      expect(res).toMatchObject(expected);
    }
    expect(codingAgentApi.submit).toHaveBeenCalledWith(
      expect.objectContaining({ session: 'dev', expected_conversation_ref: null }),
    );
  });
});
