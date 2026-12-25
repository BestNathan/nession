import { describe, expect, it, vi } from 'vitest';
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { SidebarAgents } from '@/app/patterns/SidebarAgents';
import { emptyAgentShell } from '@/product/agent/types';
import type { Agent } from '@/types';

const agents: Agent[] = [
  {
    agent_id: 'devbox-01',
    hostname: 'devbox-01',
    display_name: 'devbox-01',
    ip_address: '10.0.0.11',
    port: 19091,
    status: 'online',
    session_count: 2,
    last_heartbeat: '2026-09-01T08:00:00Z',
    registered_at: '2026-08-01T00:00:00Z',
  },
  {
    agent_id: 'macbook-pro',
    hostname: 'macbook-pro',
    display_name: 'macbook-pro',
    ip_address: '10.0.0.12',
    port: 19091,
    status: 'degraded',
    session_count: 1,
    last_heartbeat: '2026-09-01T07:50:00Z',
    registered_at: '2026-08-01T00:00:00Z',
  },
  {
    agent_id: 'retired-box',
    hostname: 'retired-box',
    display_name: 'retired-box',
    ip_address: '10.0.0.99',
    port: 19091,
    status: 'offline',
    session_count: 0,
    last_heartbeat: '2026-08-29T04:00:00Z',
    registered_at: '2026-06-01T00:00:00Z',
  },
];

describe('SidebarAgents', () => {
  it('draws its own section head unless the caller owns it', () => {
    // The default is the Web sidebar's arrangement and must not move when an
    // App-side caller (#1050) asks for the head to be its own disclosure
    // trigger instead. `showSectionHead={false}` exists for that caller only.
    const { rerender } = render(
      <SidebarAgents agents={agents.slice(0, 1)} activeAgentId="devbox-01" />,
    );
    expect(screen.getByText('Agents')).toBeInTheDocument();

    rerender(
      <SidebarAgents
        agents={agents.slice(0, 1)}
        activeAgentId="devbox-01"
        showSectionHead={false}
      />,
    );
    expect(screen.queryByText('Agents')).not.toBeInTheDocument();
    // The rows are unaffected either way — the flag moves no node below the head.
    expect(screen.getByTestId('sidebar-agent-devbox-01')).toBeInTheDocument();
    expect(screen.getByTestId('sidebar-agents')).toBeInTheDocument();
  });

  it('sets the row in the product face, keeping the count tabular', () => {
    // #1050 stage 4. A node row is infrastructure context — a name and how much
    // work is on it — and monospace is reserved for technical workload identity.
    // The digit alignment monospace was contributing is `tabular-nums`, which is
    // a font feature, so the family change takes nothing with it.
    render(<SidebarAgents agents={agents.slice(0, 1)} activeAgentId="devbox-01" />);

    const row = screen.getByTestId('sidebar-agent-devbox-01');
    expect(row.className).not.toMatch(/font-mono/);
    expect(within(row).getByText('devbox-01').className).not.toMatch(/font-mono/);

    const count = within(row).getByText(String(agents[0].session_count));
    expect(count.className).toMatch(/tabular-nums/);
  });

  it('opens an anchored non-modal row menu with disabled Remove for online and stale/degraded agents', async () => {
    const user = userEvent.setup();
    const onOpenDetails = vi.fn();
    const onViewSessions = vi.fn();
    const onStartRemove = vi.fn();

    render(
      <SidebarAgents
        agents={agents}
        activeAgentId="devbox-01"
        staleAgentIds={['macbook-pro']}
        agentShell={{
          ...emptyAgentShell(),
          onOpenDetails,
          onViewSessions,
          onStartRemove,
        }}
      />,
    );

    // Online agent: Remove disabled with reason.
    await user.click(screen.getByTestId('agent-row-menu-trigger-devbox-01'));
    const onlineMenu = screen.getByTestId('agent-row-menu');
    expect(within(onlineMenu).getByTestId('agent-menu-remove')).toBeDisabled();
    expect(within(onlineMenu).getByText(/Online agents cannot be removed/i)).toBeInTheDocument();
    await user.click(within(onlineMenu).getByTestId('agent-menu-details'));
    expect(onOpenDetails).toHaveBeenCalledWith(agents[0]);

    // Stale/degraded agent: Remove disabled with unknown/stale explanation.
    await user.click(screen.getByTestId('agent-row-menu-trigger-macbook-pro'));
    const staleMenu = screen.getByTestId('agent-row-menu');
    expect(within(staleMenu).getByTestId('agent-menu-remove')).toBeDisabled();
    expect(within(staleMenu).getByText(/unknown\/stale/i)).toBeInTheDocument();
    await user.click(within(staleMenu).getByTestId('agent-menu-view-sessions'));
    expect(onViewSessions).toHaveBeenCalledWith(agents[1]);

    // Offline agent: Remove enabled and fires callback.
    await user.click(screen.getByTestId('agent-row-menu-trigger-retired-box'));
    const offlineMenu = screen.getByTestId('agent-row-menu');
    expect(within(offlineMenu).getByTestId('agent-menu-remove')).toBeEnabled();
    await user.click(within(offlineMenu).getByTestId('agent-menu-remove'));
    expect(onStartRemove).toHaveBeenCalledWith(agents[2]);
  });
});
