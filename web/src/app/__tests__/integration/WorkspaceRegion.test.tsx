import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {
  WorkspaceRegion,
  type WorkspaceRegionProps,
} from '@/app/WorkspaceRegion';
import type { DomainState } from '@/product/session/model/domainState';
import { emptyProjectShell } from '@/product/project/types';
import { emptyAgentShell } from '@/product/agent/types';
import { sessionsApi } from '@/product/session';
import type { Agent, Session } from '@/types';

const agent: Agent = {
  agent_id: 'a1',
  hostname: 'devbox-01',
  display_name: 'devbox-01',
  ip_address: '10.0.0.1',
  port: 1,
  status: 'online',
  session_count: 1,
  last_heartbeat: '2026-01-01T00:00:00Z',
};

const sess: Session = {
  session_id: 'a1:fix',
  agent_id: 'a1',
  session_name: 'Fix terminal reconnect',
  status: 'active',
  window_count: 1,
  attached_clients: 0,
  last_activity: new Date().toISOString(),
};

const domain: DomainState = {
  agent: { channel: 'online', copy: null },
  session: { channel: 'active', copy: null },
  attachment: { channel: 'attached', copy: null },
};

vi.mock('@/app/TerminalRegion', () => ({
  TerminalRegion: () => <div data-testid="terminal" />,
}));

vi.mock('@/app/experiences/web/FilesWebLayout', () => ({
  FilesWebLayout: () => <div data-testid="file-workspace" />,
}));

vi.mock('@/app/experiences/app/FilesAppLayout', () => ({
  FilesAppLayout: () => <div data-testid="file-workspace" />,
}));

function baseProps(
  overrides: Partial<WorkspaceRegionProps> = {},
): WorkspaceRegionProps {
  return {
    connectionStatus: 'connected',
    agents: [agent],
    filteredSessions: [sess],
    totalSessionCount: 1,
    staleAgents: [],
    selectedId: null,
    clientSessionId: '',
    loadingSessions: false,
    searchQuery: '',
    setSearchQuery: vi.fn(),
    statusFilter: 'all',
    setStatusFilter: vi.fn(),
    sortField: 'activity',
    sortDirection: 'desc',
    toggleSort: vi.fn(),
    isSearchActive: false,
    selectedSession: null,
    selectedAgent: undefined,
    domain: null,
    surface: 'terminal',
    tool: 'files',
    fileOps: null,
    onCreate: vi.fn(),
    onRefresh: vi.fn(),
    onSelect: vi.fn(),
    onConfigure: vi.fn(),
    onKill: vi.fn(),
    onSurfaceChange: vi.fn(),
    onToolChange: vi.fn(),
    isWide: true,
    showList: true,
    showDetail: true,
    onCloseDrawer: vi.fn(),
    onBackToSessions: vi.fn(),

    ...overrides,
  };
}

// Capsule V2 (#1347): AppNavigationHarness and expectActiveAppLayer removed —
// the test that used them (navigating via disclosure menu) is no longer valid.

describe('WorkspaceRegion app layer composition', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('mounts app-layer-root when mobile and a session is selected', () => {
    render(
      <WorkspaceRegion
        {...baseProps({
          isWide: false,
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
          showList: false,
          showDetail: true,
        })}
      />,
    );
    expect(screen.getByTestId('app-layer-root')).toBeInTheDocument();
    expect(screen.queryByTestId('back-to-list')).not.toBeInTheDocument();
  });

  it('mounts app-layer-root when mobile and no session is selected (#1082)', () => {
    // The rule this replaces was `!isWide && selectedId !== null`. It made the
    // App composition — and with it the Sessions layer and the top-level
    // gesture — absent until work existed, so the narrow viewport fell back to
    // the Web frame and left a status line with no action. The experience is
    // chosen by viewport; what the App *shows* is then a question about the
    // Session.
    render(
      <WorkspaceRegion
        {...baseProps({
          isWide: false,
          selectedId: null,
          showList: true,
          showDetail: false,
        })}
      />,
    );
    expect(screen.getByTestId('app-layer-root')).toBeInTheDocument();
    expect(screen.getByTestId('app-home')).toBeInTheDocument();
  });

  it('does not mount the Workspace layer when no session is selected (#1082)', () => {
    // Workspace is the depth *around* a piece of work. With no work it is not
    // merely hidden: `AppLayers` is handed no node for it, which is what also
    // makes the leftward page a no-op rather than a slide onto a blank depth.
    render(
      <WorkspaceRegion
        {...baseProps({ isWide: false, selectedId: null })}
      />,
    );
    expect(screen.getByTestId('app-layer-root')).toHaveAttribute('data-layer', 'terminal');
    expect(screen.queryByTestId('app-layer-workspace')).not.toBeInTheDocument();
  });

  it('does not mount app-layer-root on desktop even with a selection', () => {
    render(
      <WorkspaceRegion
        {...baseProps({
          isWide: true,
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
        })}
      />,
    );
    expect(screen.queryByTestId('app-layer-root')).not.toBeInTheDocument();
    // Desktop is two columns: the Session's identity is its row in the sidebar,
    // not a heading above the work area (the header is gone — #748).
    expect(screen.getByTestId('sidebar-column')).toBeInTheDocument();
    expect(screen.getByTestId(`session-item-${sess.session_id}`)).toBeInTheDocument();
  });

  it('collapse is one state: the column reserves rail width and the work surface gets the rest (#1195/#1196 §5)', async () => {
    // The #1195 defect was two independent facts: `Sidebar` privately knew it
    // was a rail while this column kept reserving the expanded width. Now the
    // composition owns the state and both views follow it.
    const user = userEvent.setup();
    render(
      <WorkspaceRegion
        {...baseProps({
          isWide: true,
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
        })}
      />,
    );

    const column = screen.getByTestId('sidebar-column');
    expect(column).not.toHaveAttribute('data-collapsed');
    expect(column.className).toContain('--nession-shell-sidebar-width');

    await user.click(screen.getByTestId('sidebar-collapse'));

    expect(column).toHaveAttribute('data-collapsed', 'true');
    expect(column.className).toContain('--nession-shell-rail-width');
    expect(column.className).not.toContain('--nession-shell-sidebar-width');
    // The work surface stays mounted — collapse is geometry, not a remount.
    expect(screen.getByTestId('terminal')).toBeInTheDocument();
    // The sidebar itself also stays mounted so its search and scroll survive.
    expect(screen.getByTestId('sidebar')).toBeInTheDocument();
    expect(screen.getByTestId('sidebar-full')).toHaveAttribute('inert');
    // The reserved rail is the only interactive navigation while collapsed.
    const rail = screen.getByTestId('sidebar-rail');
    expect(rail).toBeInTheDocument();
    expect(within(rail).getByTestId('sidebar-rail-expand')).toHaveAccessibleName('Expand sidebar');
    expect(within(rail).getByTestId('sidebar-rail-new-session')).toHaveAccessibleName('New Session');
    expect(within(rail).getByTestId('sidebar-rail-search')).toHaveAccessibleName('Search sessions');

    await user.click(screen.getByTestId('sidebar-rail-expand'));

    expect(column).not.toHaveAttribute('data-collapsed');
    expect(column.className).toContain('--nession-shell-sidebar-width');
    expect(screen.queryByTestId('sidebar-rail')).not.toBeInTheDocument();
    expect(screen.getByTestId('sidebar-full')).not.toHaveAttribute('inert');
    // Selection and navigation state survive the round trip (#1196 §6).
    expect(screen.getByTestId(`session-item-${sess.session_id}`)).toBeInTheDocument();
  });

  it('rail shortcuts reuse the existing owners and hide a dead Projects shortcut', async () => {
    const user = userEvent.setup();
    const onCreate = vi.fn();
    const onSelectProject = vi.fn();
    const project = {
      project_id: 'project-1',
      name: 'Nession',
      locations: [],
      created_at: 1,
      updated_at: 1,
    };
    const projectShell = {
      ...emptyProjectShell(),
      projects: [project],
      onSelect: onSelectProject,
    };
    render(
      <WorkspaceRegion
        {...baseProps({
          isWide: true,
          onCreate,
          projectShell,
        })}
      />,
    );

    await user.click(screen.getByTestId('sidebar-collapse'));
    const rail = screen.getByTestId('sidebar-rail');
    await user.click(within(rail).getByTestId('sidebar-rail-new-session'));
    expect(onCreate).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('sidebar-full')).toHaveAttribute('inert');

    await user.click(within(rail).getByTestId('sidebar-rail-search'));
    const search = screen.getByLabelText('Search sessions');
    await waitFor(() => expect(search).toHaveFocus());
    expect(screen.queryByTestId('sidebar-rail')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('sidebar-collapse'));
    await user.click(screen.getByTestId('sidebar-rail-projects'));
    await user.click(await screen.findByTestId('sidebar-rail-project-project-1'));
    expect(onSelectProject).toHaveBeenCalledWith(project);
  });

  it('does not render a Projects rail shortcut when Projects are not navigable', async () => {
    const user = userEvent.setup();
    render(<WorkspaceRegion {...baseProps({ isWide: true })} />);
    await user.click(screen.getByTestId('sidebar-collapse'));
    expect(screen.getByTestId('sidebar-rail')).toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-rail-projects')).not.toBeInTheDocument();
  });

  it('open-workspace header action calls onSurfaceChange(workspace)', async () => {
    const onSurfaceChange = vi.fn();
    const user = userEvent.setup();
    render(
      <WorkspaceRegion
        {...baseProps({
          isWide: false,
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
          onSurfaceChange,
          showList: false,
          showDetail: true,
        })}
      />,
    );

    await user.click(screen.getByTestId('app-header-workspace'));
    expect(onSurfaceChange).toHaveBeenCalledWith('workspace');
  });

  it('surface workspace shows file workspace content on spatial page', async () => {
    const { rerender } = render(
      <WorkspaceRegion
        {...baseProps({
          isWide: false,
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
          surface: 'terminal',
          showList: false,
          showDetail: true,
        })}
      />,
    );

    rerender(
      <WorkspaceRegion
        {...baseProps({
          isWide: false,
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
          surface: 'workspace',
          // Files is only available with file ops; the workspace surface must
          // still show its deeper view once the capability is available.
          fileOps: {} as never,
          showList: false,
          showDetail: true,
        })}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId('file-workspace')).toBeInTheDocument();
    });
  });

  it('honours an explicit Web mode at a narrow viewport (#2851 SC-04)', () => {
    render(
      <WorkspaceRegion
        {...baseProps({
          isWide: false,
          experienceOverride: 'web',
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
          showList: true,
          showDetail: true,
        })}
      />,
    );

    expect(screen.getByTestId('session-drawer')).toBeInTheDocument();
    expect(screen.getByTestId('session-drawer-panel')).toBeInTheDocument();
    expect(screen.queryByTestId('app-layer-root')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-column')).not.toBeInTheDocument();
  });

  it('honours an explicit App mode at a wide viewport', () => {
    render(
      <WorkspaceRegion
        {...baseProps({
          isWide: true,
          experienceOverride: 'app',
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
          showList: false,
          showDetail: true,
        })}
      />,
    );

    expect(screen.getByTestId('app-layer-root')).toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-column')).not.toBeInTheDocument();
  });

  it('renders sibling Agent detail in Web and App modes and invokes onCloseDetails', async () => {
    const user = userEvent.setup();
    const onCloseDetails = vi.fn();
    const agentShell = {
      ...emptyAgentShell(),
      selectedAgentId: agent.agent_id,
      onCloseDetails,
    };

    const { rerender } = render(
      <WorkspaceRegion
        {...baseProps({
          isWide: true,
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
          agentShell,
        })}
      />,
    );

    expect(screen.getByTestId('web-agent-detail')).toBeInTheDocument();
    expect(screen.getByTestId('agent-detail-title')).toHaveTextContent('devbox-01');
    await user.click(screen.getByTestId('agent-detail-back'));
    expect(onCloseDetails).toHaveBeenCalledTimes(1);

    rerender(
      <WorkspaceRegion
        {...baseProps({
          isWide: false,
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          domain,
          agentShell,
        })}
      />,
    );

    await user.click(screen.getByTestId('app-header-sessions'));
    expect(screen.getByTestId('app-agent-detail')).toBeInTheDocument();
  });

  it('opens SessionProjectDialog from row actions and saves project binding', async () => {
    const setProjectBindingSpy = vi
      .spyOn(sessionsApi, 'setProjectBinding')
      .mockResolvedValueOnce({ success: true, revision: 2 });
    const user = userEvent.setup();
    const project = {
      project_id: 'project-1',
      name: 'Nession',
      locations: [],
      created_at: 1,
      updated_at: 1,
    };
    const projectShell = {
      ...emptyProjectShell(),
      projects: [project],
    };

    render(
      <WorkspaceRegion
        {...baseProps({
          isWide: true,
          selectedId: sess.session_id,
          selectedSession: sess,
          selectedAgent: agent,
          sessions: [sess],
          domain,
          projectShell,
        })}
      />,
    );

    await user.click(screen.getByTestId(`session-actions-${sess.session_id}`));
    const projectAction = await screen.findByTestId(`session-actions-project-${sess.session_id}`);
    await waitFor(() => expect(projectAction).not.toHaveStyle({ pointerEvents: 'none' }));
    await user.click(projectAction);

    expect(await screen.findByTestId('session-project-dialog')).toBeInTheDocument();
    await user.click(screen.getByTestId('session-project-trigger'));
    await user.click(await screen.findByRole('option', { name: /Nession/i }));
    await user.click(screen.getByTestId('session-project-save'));

    await waitFor(() => {
      expect(setProjectBindingSpy).toHaveBeenCalledWith(
        sess.session_id,
        'project-1',
        { revision: undefined, instanceId: undefined },
      );
    });
    await waitFor(() => {
      expect(screen.queryByTestId('session-project-dialog')).not.toBeInTheDocument();
    });
    setProjectBindingSpy.mockRestore();
  });

  // Capsule V2 (#1347): removed test that navigated to Claude Code via disclosure menu.
  // Discoverable capabilities are no longer accessible from Workspace.
});
