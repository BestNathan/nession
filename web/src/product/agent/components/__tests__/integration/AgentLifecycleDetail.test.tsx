import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { AgentLifecycleDetail } from '@/product/agent/components/AgentLifecycleDetail';
import type {
  AgentRemovePreviewResponse,
  AgentRemoveResponse,
} from '@/product/agent/types';
import type { Agent, Session } from '@/types';

const offlineAgent: Agent = {
  agent_id: 'retired-box',
  hostname: 'retired-box.old',
  display_name: 'retired-box',
  ip_address: '10.0.9.40',
  port: 19091,
  status: 'offline',
  session_count: 0,
  last_heartbeat: '2026-08-29T04:00:00Z',
  registered_at: '2026-06-01T00:00:00Z',
  registry_revision: 5,
  connectivity_generation: 1,
};

const blockedPreview: AgentRemovePreviewResponse = {
  agent_id: 'gpu-remote-03',
  display_name: 'gpu-remote-03',
  hostname: 'gpu-remote-03.internal',
  status: 'offline',
  registry_revision: 9,
  connectivity_generation: 3,
  permitted: false,
  blockers: [
    {
      kind: 'attention',
      code: 'unresolved_attention',
      ref_id: 'attn-1',
      display_name: 'Unresolved attention request',
      remediation: 'Resolve the pending attention request.',
      redacted: false,
    },
    {
      kind: 'timer',
      code: 'timer_assigned',
      ref_id: null,
      display_name: 'Restricted timer assignment (redacted)',
      remediation: 'Contact a workspace owner.',
      redacted: true,
    },
  ],
  historical_records_preserved: true,
  scope_summary: 'Server registry only.',
};

const permittedPreview: AgentRemovePreviewResponse = {
  agent_id: 'retired-box',
  display_name: 'retired-box',
  hostname: 'retired-box.old',
  status: 'offline',
  registry_revision: 5,
  connectivity_generation: 1,
  permitted: true,
  blockers: [],
  historical_records_preserved: true,
  scope_summary: 'Deletes only the Server registry record.',
};

const sessions: Session[] = [];

describe('AgentLifecycleDetail', () => {
  it('shows stale snapshot banner and Unavailable metrics (never 0%)', () => {
    render(
      <AgentLifecycleDetail
        agent={offlineAgent}
        agentId={offlineAgent.agent_id}
        sessions={sessions}
        staleAgentIds={[]}
        openRemovalPreview={false}
        committedRemoval={null}
        committedAgentLabel={null}
        onViewSessions={vi.fn()}
        onPreviewRemove={vi.fn()}
        onConfirmRemove={vi.fn()}
        onCancelRemove={vi.fn()}
      />,
    );

    expect(screen.getByTestId('stale-snapshot-notice')).toBeInTheDocument();
    expect(screen.getByTestId('metrics-status')).toHaveTextContent('Unavailable');
    expect(screen.getByTestId('metrics-status')).not.toHaveTextContent('0%');
  });

  it('lists blockers including redacted entries and keeps confirm disabled', async () => {
    const onPreviewRemove = vi.fn().mockResolvedValue(blockedPreview);
    render(
      <AgentLifecycleDetail
        agent={{ ...offlineAgent, agent_id: 'gpu-remote-03', display_name: 'gpu-remote-03' }}
        agentId="gpu-remote-03"
        sessions={sessions}
        staleAgentIds={[]}
        openRemovalPreview
        committedRemoval={null}
        committedAgentLabel={null}
        onViewSessions={vi.fn()}
        onPreviewRemove={onPreviewRemove}
        onConfirmRemove={vi.fn()}
        onCancelRemove={vi.fn()}
      />,
    );

    const list = await screen.findByTestId('removal-blocker-list');
    expect(within(list).getByText('Unresolved attention request')).toBeInTheDocument();
    expect(within(list).getByText('Restricted timer assignment (redacted)')).toBeInTheDocument();
    expect(screen.getByTestId('btn-confirm-remove')).toBeDisabled();
  });

  it('supports safe cancel, pending lock, and refusal error alert with refreshed preview', async () => {
    const user = userEvent.setup();
    const onPreviewRemove = vi
      .fn()
      .mockResolvedValueOnce(permittedPreview)
      .mockResolvedValueOnce(permittedPreview)
      .mockResolvedValueOnce({ ...permittedPreview, registry_revision: 6 });
    const onCancelRemove = vi.fn();

    let rejectConfirm!: (err: Error) => void;
    const onConfirmRemove = vi.fn(
      () =>
        new Promise<AgentRemoveResponse>((_resolve, reject) => {
          rejectConfirm = reject;
        }),
    );

    render(
      <AgentLifecycleDetail
        agent={offlineAgent}
        agentId={offlineAgent.agent_id}
        sessions={sessions}
        staleAgentIds={[]}
        openRemovalPreview
        committedRemoval={null}
        committedAgentLabel={null}
        onViewSessions={vi.fn()}
        onPreviewRemove={onPreviewRemove}
        onConfirmRemove={onConfirmRemove}
        onCancelRemove={onCancelRemove}
      />,
    );

    const confirmBtn = await screen.findByTestId('btn-confirm-remove');
    await waitFor(() => expect(confirmBtn).toBeEnabled());

    await user.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onCancelRemove).toHaveBeenCalledTimes(1);

    await user.click(screen.getByTestId('agent-detail-remove'));
    const confirmBtn2 = await screen.findByTestId('btn-confirm-remove');
    await waitFor(() => expect(confirmBtn2).toBeEnabled());

    await user.click(confirmBtn2);
    expect(confirmBtn2).toBeDisabled();
    expect(confirmBtn2).toHaveTextContent('Removing…');

    rejectConfirm(new Error('Registry revision changed'));
    expect(await screen.findByTestId('removal-error-alert')).toHaveTextContent(
      'Registry revision changed',
    );
    await waitFor(() => expect(onPreviewRemove).toHaveBeenCalledTimes(3));
    expect(screen.getByTestId('removal-error-alert')).toHaveTextContent(
      'Registry revision changed',
    );
  });

  it('renders committed tombstone banner after the agent leaves the live list', () => {
    const committed: AgentRemoveResponse = {
      success: true,
      agent_id: 'retired-box',
      committed_revision: 6,
      fenced_through_generation: 1,
      idempotency_key: 'rm-1',
      replayed: true,
      historical_records_preserved: true,
    };

    render(
      <AgentLifecycleDetail
        agent={null}
        agentId="retired-box"
        sessions={sessions}
        staleAgentIds={[]}
        openRemovalPreview={false}
        committedRemoval={committed}
        committedAgentLabel="retired-box"
        onViewSessions={vi.fn()}
        onPreviewRemove={vi.fn()}
        onConfirmRemove={vi.fn()}
        onCancelRemove={vi.fn()}
      />,
    );

    const banner = screen.getByTestId('removal-committed-banner');
    expect(banner).toHaveTextContent('retired-box removed from the Server registry');
    expect(banner).toHaveTextContent('idempotent replay');
  });
});
