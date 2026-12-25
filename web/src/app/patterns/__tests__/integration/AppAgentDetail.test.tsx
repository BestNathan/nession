import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { AppAgentDetail } from '@/app/patterns/AppAgentDetail';
import type { Agent } from '@/types';

const agent: Agent = {
  agent_id: 'retired-box',
  hostname: 'retired-box.old',
  display_name: 'Retired Box',
  ip_address: '10.0.9.40',
  port: 19091,
  status: 'offline',
  session_count: 0,
  last_heartbeat: '2026-08-29T04:00:00Z',
};

describe('AppAgentDetail', () => {
  it('renders a single header with agent title and triggers onBack', async () => {
    const user = userEvent.setup();
    const onBack = vi.fn();

    render(
      <AppAgentDetail
        agent={agent}
        agentId={agent.agent_id}
        sessions={[]}
        staleAgentIds={[]}
        openRemovalPreview={false}
        committedRemoval={null}
        committedAgentLabel={null}
        onViewSessions={vi.fn()}
        onPreviewRemove={vi.fn()}
        onConfirmRemove={vi.fn()}
        onCancelRemove={vi.fn()}
        onBack={onBack}
      />,
    );

    const root = screen.getByTestId('app-agent-detail');
    expect(root.querySelectorAll('header')).toHaveLength(1);
    expect(screen.getByTestId('agent-detail-title')).toHaveTextContent('Retired Box');

    await user.click(screen.getByTestId('app-page-back'));
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it('falls back to committed label or agentId when agent is absent', () => {
    render(
      <AppAgentDetail
        agent={null}
        agentId="gone-box"
        sessions={[]}
        staleAgentIds={[]}
        openRemovalPreview={false}
        committedRemoval={null}
        committedAgentLabel="Gone Box"
        onViewSessions={vi.fn()}
        onPreviewRemove={vi.fn()}
        onConfirmRemove={vi.fn()}
        onCancelRemove={vi.fn()}
        onBack={vi.fn()}
      />,
    );

    expect(screen.getByTestId('agent-detail-title')).toHaveTextContent('Gone Box');
  });
});
