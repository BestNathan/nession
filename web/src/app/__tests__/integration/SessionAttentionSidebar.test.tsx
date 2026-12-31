import { beforeEach, describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Sidebar } from '@/app/Sidebar';
import { AppSessionsSurface } from '@/app/experiences/app/AppSessionsSurface';
import { SessionAttentionBanner } from '@/app/patterns/SessionAttentionBanner';
import { FixtureSessionAttentionProvider } from '@/app/fixture/fixtureSessionAttention';
import { LiveSessionAttentionProvider } from '@/product/session/hooks/useSessionAttention';
import { sessionsApi } from '@/product/session';
import { FIXTURE_AGENTS, FIXTURE_CLIENT_SESSION_ID, FIXTURE_SELECTED_ID, FIXTURE_SESSIONS } from '@/app/fixture/fixtureData';
import { PROJECT_ONE, PROJECT_TWO } from '@/app/fixture/fixtureProjects';
import {
  applySessionParents,
  applySessionProjectBindings,
  fixtureSessionBindings,
  fixtureSessionProjectRevisions,
} from '@/app/fixture/fixtureSessions';
import { emptyProjectShell, type Project } from '@/product/project/types';
import type { Session } from '@/types';

const TEST_PROJECTS: Project[] = [
  {
    project_id: PROJECT_ONE,
    name: 'Nession',
    locations: [],
    created_at: 1,
    updated_at: 1,
  },
  {
    project_id: PROJECT_TWO,
    name: 'Ops notes',
    locations: [],
    created_at: 1,
    updated_at: 1,
  },
];

function canonicalSessions(): Session[] {
  const search = '?sessionAttention=canonical&sessionProject=sidebar';
  return applySessionProjectBindings(
    applySessionParents(FIXTURE_SESSIONS, 'instances'),
    fixtureSessionBindings(search),
    fixtureSessionProjectRevisions(search),
  );
}

describe('Sidebar & AppSessionsSurface attention queue and non-modal multi-select Filters Popover (#5658)', () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it('supports multi-select OR/AND filtering in the Web non-modal popover while keeping Needs attention independent, and resolves only on source confirmation', async () => {
    const user = userEvent.setup();
    const sessions = canonicalSessions();
    const onSelect = vi.fn();

    render(
      <FixtureSessionAttentionProvider search="?sessionAttention=canonical">
        <Sidebar
          agents={FIXTURE_AGENTS}
          filteredSessions={sessions}
          sessions={sessions}
          serverScope="test-web"
          totalSessionCount={sessions.length}
          staleAgents={[]}
          selectedId={FIXTURE_SELECTED_ID}
          clientSessionId={FIXTURE_CLIENT_SESSION_ID}
          loadingSessions={false}
          searchQuery=""
          setSearchQuery={vi.fn()}
          statusFilter="all"
          setStatusFilter={vi.fn()}
          sortField="activity"
          sortDirection="desc"
          toggleSort={vi.fn()}
          isSearchActive={false}
          connectionStatus="connected"
          domain={null}
          onCreate={vi.fn()}
          onRefresh={vi.fn()}
          onSelect={onSelect}
          onConfigure={vi.fn()}
          onKill={vi.fn()}
          projectShell={{ ...emptyProjectShell(), projects: TEST_PROJECTS }}
        />
        <SessionAttentionBanner
          session={sessions[0]}
          agent={FIXTURE_AGENTS[0]}
          experience="web"
        />
      </FixtureSessionAttentionProvider>,
    );

    // Needs attention shows 3 distinct Sessions ordered urgent -> longest waiting -> tie-break
    expect(screen.getByTestId('needs-attention-count')).toHaveTextContent('3');
    const attentionRows = screen.getAllByTestId('attention-session-row');
    expect(attentionRows.map((el) => el.getAttribute('data-attention-session-id'))).toEqual([
      'devbox-01:fix-terminal-reconnect',
      'sg-prod:prod-shell',
      'macbook:review-pr-561',
    ]);
    expect(attentionRows[0]).toHaveTextContent('2 requests');

    // Ordinary Sessions list deduplicates the 3 attention sessions -> 3 ordinary rows initially
    expect(screen.getAllByTestId('session-item-row')).toHaveLength(3);

    // Open non-modal Filters Popover and select Running OR Completed, AND Provider Codex
    await user.click(screen.getByTestId('session-list-filters'));
    const panel = await screen.findByTestId('session-list-filters-panel');
    await user.click(within(panel).getByRole('button', { name: 'Running' }));
    await user.click(within(panel).getByRole('button', { name: 'Completed' }));
    expect(within(panel).getByTestId('session-filters-matching')).toHaveTextContent('2 matching');

    await user.click(within(panel).getByRole('button', { name: 'Codex' }));
    expect(within(panel).getByTestId('session-filters-matching')).toHaveTextContent('1 matching');
    expect(screen.getAllByTestId('session-item-row')).toHaveLength(1);

    // Needs attention remains completely unaffected by ordinary filters!
    expect(screen.getByTestId('needs-attention-count')).toHaveTextContent('3');

    // Dismiss popover via Done; applied filters persist
    await user.click(within(panel).getByTestId('session-filters-done'));
    await waitFor(() => {
      expect(screen.queryByTestId('session-list-filters-panel')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('session-list-filters-count')).toHaveTextContent('3');

    // Acknowledge marks read state without resolving or shrinking Needs attention
    await user.click(screen.getByTestId('attention-ack-perm-1'));
    expect(screen.getByTestId('needs-attention-count')).toHaveTextContent('3');

    // Authoritative source resolution of 1 of 2 requests leaves Session in queue; 2nd removes it
    act(() => {
      window.nessionFixtureSessionAttention?.resolveRequest(
        'devbox-01:fix-terminal-reconnect',
        'perm-1',
      );
    });
    expect(screen.getByTestId('needs-attention-count')).toHaveTextContent('3');

    act(() => {
      window.nessionFixtureSessionAttention?.resolveRequest(
        'devbox-01:fix-terminal-reconnect',
        'input-2',
      );
    });
    expect(screen.getByTestId('needs-attention-count')).toHaveTextContent('2');
  });

  it('provides the same anchored Filters Popover and persistent Needs attention queue on AppSessionsSurface', async () => {
    const user = userEvent.setup();
    const sessions = canonicalSessions();
    const onSelect = vi.fn();

    render(
      <FixtureSessionAttentionProvider search="?sessionAttention=canonical">
        <AppSessionsSurface
          agents={FIXTURE_AGENTS}
          filteredSessions={sessions}
          sessions={sessions}
          serverScope="test-app"
          totalSessionCount={sessions.length}
          staleAgents={[]}
          selectedId={FIXTURE_SELECTED_ID}
          clientSessionId={FIXTURE_CLIENT_SESSION_ID}
          loadingSessions={false}
          searchQuery=""
          setSearchQuery={vi.fn()}
          statusFilter="all"
          setStatusFilter={vi.fn()}
          sortField="activity"
          sortDirection="desc"
          toggleSort={vi.fn()}
          isSearchActive={false}
          connectionStatus="disconnected"
          domain={null}
          onCreate={vi.fn()}
          onRefresh={vi.fn()}
          onSelect={onSelect}
          onConfigure={vi.fn()}
          onKill={vi.fn()}
          projectShell={{ ...emptyProjectShell(), projects: TEST_PROJECTS }}
        />
      </FixtureSessionAttentionProvider>,
    );

    // While disconnected, open attention requests stay retained with degraded notice!
    expect(screen.getByTestId('needs-attention-count')).toHaveTextContent('3');
    expect(screen.getByTestId('needs-attention-stale')).toBeInTheDocument();

    // Selecting an attention row invokes onSelect with the exact Session
    await user.click(screen.getAllByTestId('attention-session-row')[0]);
    expect(onSelect).toHaveBeenCalledWith(
      expect.objectContaining({ session_id: 'devbox-01:fix-terminal-reconnect' }),
    );
  });

  it('calls onSelectAttention with primary request metadata when provided (#5755)', async () => {
    const user = userEvent.setup();
    const sessions = canonicalSessions();
    const onSelect = vi.fn();
    const onSelectAttention = vi.fn();

    render(
      <FixtureSessionAttentionProvider search="?sessionAttention=canonical">
        <AppSessionsSurface
          agents={FIXTURE_AGENTS}
          filteredSessions={sessions}
          sessions={sessions}
          serverScope="test-app"
          totalSessionCount={sessions.length}
          staleAgents={[]}
          selectedId={FIXTURE_SELECTED_ID}
          clientSessionId={FIXTURE_CLIENT_SESSION_ID}
          loadingSessions={false}
          searchQuery=""
          setSearchQuery={vi.fn()}
          statusFilter="all"
          setStatusFilter={vi.fn()}
          sortField="activity"
          sortDirection="desc"
          toggleSort={vi.fn()}
          isSearchActive={false}
          connectionStatus="connected"
          domain={null}
          onCreate={vi.fn()}
          onRefresh={vi.fn()}
          onSelect={onSelect}
          onSelectAttention={onSelectAttention}
          onConfigure={vi.fn()}
          onKill={vi.fn()}
          projectShell={{ ...emptyProjectShell(), projects: TEST_PROJECTS }}
        />
      </FixtureSessionAttentionProvider>,
    );

    const badge = screen.getByTestId('needs-attention-count');
    expect(badge).toHaveAttribute('data-session-count', '3');
    expect(badge).toHaveAttribute('data-request-count');

    await user.click(screen.getAllByTestId('attention-session-row')[0]);
    expect(onSelectAttention).toHaveBeenCalledWith(
      expect.objectContaining({
        session: expect.objectContaining({ session_id: 'devbox-01:fix-terminal-reconnect' }),
      }),
    );
    expect(onSelect).not.toHaveBeenCalled();
  });

  it('routes Review button to exact approval request while Acknowledge preserves pending state (#5755)', async () => {
    const user = userEvent.setup();
    const sessions = canonicalSessions();
    const targetSession = sessions.find((s) => s.session_id === 'devbox-01:fix-terminal-reconnect')!;
    const onOpenPermission = vi.fn();

    render(
      <FixtureSessionAttentionProvider search="?sessionAttention=canonical">
        <SessionAttentionBanner
          session={targetSession}
          agent={FIXTURE_AGENTS[0]}
          experience="app"
          onOpenPermission={onOpenPermission}
        />
      </FixtureSessionAttentionProvider>,
    );

    const reviewBtn = screen.getByTestId('attention-review-perm-1');
    await user.click(reviewBtn);
    expect(onOpenPermission).toHaveBeenCalledWith(
      expect.objectContaining({ attention_ref: 'perm-1', reason: 'approval' }),
    );

    const ackBtn = screen.getByTestId('attention-ack-perm-1');
    await user.click(ackBtn);
    expect(screen.getByTestId('attention-ack-perm-1')).toBeDisabled();
    expect(screen.getByTestId('session-attention-context')).toBeInTheDocument();

    // Clicking Dismiss removes the request cleanly without affecting sibling requests (#5830 SC-05).
    await user.click(screen.getByTestId('attention-dismiss-perm-1'));
    await waitFor(() => {
      expect(screen.queryByTestId('attention-dismiss-perm-1')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('attention-dismiss-input-2')).toBeInTheDocument();
  });

  it('invokes server.session.attention.act with dismiss (no authority), removes only on ok, and refreshes on failure (#5830 SC-05)', async () => {
    const user = userEvent.setup();
    const sessions = canonicalSessions();
    const targetSession = sessions.find((s) => s.session_id === 'devbox-01:fix-terminal-reconnect')!;
    const req = {
      attention_ref: 'agy:osc7501:permission',
      agent_id: targetSession.agent_id,
      session_id: targetSession.session_id,
      instance_id: targetSession.instance_id!,
      project_id: targetSession.project_id ?? null,
      execution_ref: null,
      source: { kind: 'provider' as const, provider_id: 'agy', provenance: 'native' as const },
      reason: 'approval' as const,
      severity: 'urgent' as const,
      title: 'Stuck prompt',
      summary: 'Already handled in terminal',
      reference: null,
      revision: 3,
      created_at_ms: 1_000,
      updated_at_ms: 1_000,
      status: 'pending' as const,
      resolution_reason: null,
    };

    const listSpy = vi
      .spyOn(sessionsApi, 'listSessionEvents')
      .mockResolvedValue({
        ok: true,
        store_epoch: 'ep-1',
        retention_floor_offset: '0',
        high_watermark_offset: '1',
        scanned_through_offset: '1',
        events: [],
        open_attention: [req],
        execution_states: [],
        project_attention_counts: [],
      });
    const actSpy = vi
      .spyOn(sessionsApi, 'actOnSessionAttention')
      .mockResolvedValueOnce({
        ok: false,
        error_code: 'stale_revision',
        error: 'revision mismatch',
      })
      .mockResolvedValueOnce({
        ok: true,
        current_revision: 4,
        request: {
          ...req,
          status: 'resolved',
          resolution_reason: 'user_dismissed',
          revision: 4,
        },
      });

    try {
      render(
        <LiveSessionAttentionProvider
          serverScope="test-live"
          connectionStatus="connected"
          enableSse={false}
        >
          <SessionAttentionBanner
            session={targetSession}
            agent={FIXTURE_AGENTS[0]}
            experience="web"
          />
        </LiveSessionAttentionProvider>,
      );

      const dismissBtn = await screen.findByTestId('attention-dismiss-agy:osc7501:permission');
      await user.click(dismissBtn);

      await waitFor(() => {
        expect(actSpy).toHaveBeenCalledTimes(1);
        expect(listSpy).toHaveBeenCalledTimes(2);
      });
      expect(actSpy).toHaveBeenNthCalledWith(
        1,
        expect.objectContaining({
          session_id: targetSession.session_id,
          expected_instance_id: targetSession.instance_id,
          attention_ref: 'agy:osc7501:permission',
          expected_revision: 3,
          action: { kind: 'dismiss' },
        }),
      );
      expect(actSpy.mock.calls[0]?.[0]).not.toHaveProperty('authority');
      // Failure leaves request visible until Server confirms.
      expect(screen.getByTestId('attention-dismiss-agy:osc7501:permission')).toBeInTheDocument();

      await user.click(screen.getByTestId('attention-dismiss-agy:osc7501:permission'));
      await waitFor(() => {
        expect(screen.queryByTestId('session-attention-context')).not.toBeInTheDocument();
      });
    } finally {
      listSpy.mockRestore();
      actSpy.mockRestore();
    }
  });
});
