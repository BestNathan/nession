import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {
  AppSessionsSurface,
  type AppSessionsSurfaceProps,
} from '@/app/experiences/app/AppSessionsSurface';
import { APP_START_SESSION_COPY } from '@/app/experiences/app/AppHome';
import { emptyProjectShell, type Project } from '@/product/project/types';
import type { Agent, Session } from '@/types';

const projects: Project[] = [
  {
    project_id: 'proj-nession',
    name: 'Nession',
    locations: [],
    created_at: 1,
    updated_at: 1,
  },
  {
    project_id: 'proj-ops',
    name: 'Ops notes',
    locations: [],
    created_at: 1,
    updated_at: 1,
  },
];

const agents: Agent[] = [
  {
    agent_id: 'devbox-01',
    hostname: 'devbox-01.internal',
    display_name: 'Development',
    ip_address: '10.0.0.11',
    port: 19091,
    status: 'online',
    session_count: 2,
    last_heartbeat: '2026-09-01T08:00:00Z',
    registered_at: '2026-08-01T00:00:00Z',
  },
  {
    agent_id: 'macbook',
    hostname: 'nathan-mbp.local',
    display_name: 'Development',
    ip_address: '10.0.0.12',
    port: 19091,
    status: 'online',
    session_count: 1,
    last_heartbeat: '2026-09-01T08:00:00Z',
    registered_at: '2026-08-05T00:00:00Z',
  },
  {
    agent_id: 'sg-prod',
    hostname: 'sg-prod',
    display_name: 'sg-prod',
    ip_address: '10.0.0.21',
    port: 19091,
    status: 'offline',
    session_count: 1,
    last_heartbeat: '2026-09-01T07:30:00Z',
    registered_at: '2026-08-20T00:00:00Z',
  },
];

const sessions: Session[] = [
  {
    session_id: 'devbox-01:fix-terminal-reconnect',
    instance_id: 'inst-1',
    session_name: 'fix-terminal-reconnect',
    agent_id: 'devbox-01',
    project_id: 'proj-nession',
    created_at: '2026-09-01T00:00:00Z',
    status: 'active',
    window_count: 1,
    attached_clients: 1,
    foreground_command: 'bash',
    last_activity: '2026-09-01T08:00:00Z',
  } as unknown as Session,
  {
    session_id: 'devbox-01:design-system',
    instance_id: 'inst-2',
    session_name: 'design-system',
    agent_id: 'devbox-01',
    project_id: 'proj-ops',
    created_at: '2026-09-01T00:00:00Z',
    status: 'detached',
    window_count: 1,
    attached_clients: 0,
    foreground_command: 'codex',
    last_activity: '2026-09-01T07:40:00Z',
    parent: {
      session_id: 'devbox-01:fix-terminal-reconnect',
      instance_id: 'inst-1',
    },
  } as unknown as Session,
];

const AppSessionsListFloorClass =
  'min-h-[length:var(--nession-shell-sessions-list-min-height)]';

function todayAt(minutes: number): Date {
  const d = new Date();
  d.setHours(0, 0, 0, 0);
  return new Date(d.getTime() + minutes * 60_000);
}

function props(
  overrides: Partial<AppSessionsSurfaceProps> = {},
): AppSessionsSurfaceProps {
  return {
    agents,
    filteredSessions: sessions,
    sessions,
    serverScope: 'srv-test',
    totalSessionCount: sessions.length,
    staleAgents: [],
    selectedId: 'devbox-01:fix-terminal-reconnect',
    clientSessionId: 'client-1',
    loadingSessions: false,
    searchQuery: '',
    setSearchQuery: vi.fn(),
    statusFilter: 'all',
    setStatusFilter: vi.fn(),
    sortField: 'activity',
    sortDirection: 'desc',
    toggleSort: vi.fn(),
    isSearchActive: false,
    connectionStatus: 'connected',
    domain: null,
    onCreate: vi.fn(),
    onRefresh: vi.fn(),
    onRefreshAgents: vi.fn(),
    onSelect: vi.fn(),
    onConfigure: vi.fn(),
    onKill: vi.fn(),
    projectShell: { ...emptyProjectShell(), projects },
    ...overrides,
  };
}

describe('App Sessions surface (#1050, #5670)', () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it('renders an icon-first header with search collapsed and no service foot while connected', () => {
    render(<AppSessionsSurface {...props()} />);

    expect(screen.getByTestId('app-sessions-surface')).toBeInTheDocument();
    expect(screen.getAllByTestId('session-item-row')).toHaveLength(2);
    expect(screen.queryByTestId('app-sessions-problem')).not.toBeInTheDocument();
    expect(screen.queryByTestId('app-sessions-chrome')).not.toBeInTheDocument();
    expect(screen.queryByTestId('session-list-view-toggle')).not.toBeInTheDocument();
    expect(screen.queryByPlaceholderText('Search sessions...')).not.toBeInTheDocument();
    expect(screen.getByTestId('app-sessions-search-toggle')).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByTestId('app-sessions-view-trigger')).toBeVisible();
    expect(screen.getByTestId('session-list-filters')).toBeVisible();
    expect(screen.getByTestId('create-session')).toBeEnabled();
  });

  it('expands on-demand 16px search, focuses it, and clears query on close while keeping filters', async () => {
    const user = userEvent.setup();
    const setSearchQuery = vi.fn();
    render(
      <AppSessionsSurface
        {...props({
          statusFilter: 'offline',
          setSearchQuery,
        })}
      />,
    );

    const toggle = screen.getByTestId('app-sessions-search-toggle');
    await user.click(toggle);

    const input = screen.getByPlaceholderText('Search sessions...');
    expect(input).toHaveFocus();
    expect(input.className).toContain('text-[length:var(--nession-typography-primary-size)]');
    expect(screen.queryByPlaceholderText('Search agents and sessions...')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('app-sessions-search-close'));
    expect(setSearchQuery).toHaveBeenCalledWith('');
    expect(screen.queryByPlaceholderText('Search sessions...')).not.toBeInTheDocument();
    // Active filter chip remains untouched when closing search.
    expect(screen.getByTestId('session-list-filter-chip')).toHaveTextContent('Offline');
  });

  it('shows the service state and retry only when the link is degraded', async () => {
    const onRefresh = vi.fn();
    render(
      <AppSessionsSurface
        {...props({ connectionStatus: 'reconnecting', onRefresh })}
      />,
    );

    const problem = screen.getByTestId('app-sessions-problem');
    expect(problem).toHaveTextContent('Reconnecting');
    await userEvent.click(within(problem).getByLabelText('Refresh sessions'));
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it('opens filters in a bottom sheet, exposes 4-way sort, relationships, and manual refresh', async () => {
    const user = userEvent.setup();
    const setStatusFilter = vi.fn();
    const onRefresh = vi.fn();
    render(<AppSessionsSurface {...props({ setStatusFilter, onRefresh })} />);

    const trigger = screen.getByTestId('session-list-filters');
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
    await user.click(trigger);

    const sheet = await screen.findByTestId('session-list-filters-panel');
    expect(sheet).toHaveAttribute('role', 'dialog');
    expect(sheet).toHaveAttribute('data-experience', 'app');

    // All four Agent statuses and Refresh are reachable inside the sheet.
    const agentStatusGroup = within(sheet).getByRole('group', { name: 'Agent status' });
    for (const label of ['Online', 'Offline', 'Unknown', 'Degraded']) {
      expect(within(agentStatusGroup).getByRole('button', { name: label })).toBeInTheDocument();
    }
    await user.click(within(agentStatusGroup).getByRole('button', { name: 'Online' }));
    expect(setStatusFilter).toHaveBeenCalledWith('online');

    await user.click(within(sheet).getByTestId('app-sessions-sheet-refresh'));
    expect(onRefresh).toHaveBeenCalledTimes(1);

    await user.click(within(sheet).getByRole('checkbox', { name: 'Show session relationships' }));
    await user.click(within(sheet).getByTestId('session-filters-done'));

    await waitFor(() => {
      expect(screen.queryByTestId('session-list-filters-panel')).not.toBeInTheDocument();
    });
    expect(
      screen.getAllByTestId('session-list-filter-chip').map((el) => el.textContent),
    ).toEqual(['Online', 'Relationships']);
  });

  it('switches between List, By Project, and By Agent views over identical Session IDs', async () => {
    const user = userEvent.setup();
    const richSessions: Session[] = [
      ...sessions,
      {
        ...sessions[0]!,
        session_id: 'macbook:review-pr',
        session_name: 'review-pr',
        agent_id: 'macbook',
        project_id: null,
      } as unknown as Session,
      {
        ...sessions[0]!,
        session_id: 'retired:ghost',
        session_name: 'ghost',
        agent_id: 'retired',
        project_id: 'proj-deleted',
      } as unknown as Session,
    ];
    render(
      <AppSessionsSurface
        {...props({ sessions: richSessions, filteredSessions: richSessions })}
      />,
    );

    const rowIds = () =>
      screen
        .getAllByTestId('session-item-row')
        .map((el) => el.getAttribute('data-session-row'))
        .sort();
    const initialIds = rowIds();
    expect(initialIds).toHaveLength(4);

    // By Project: includes named projects, No project, and Project unavailable.
    await user.click(screen.getByTestId('app-sessions-view-trigger'));
    await user.click(await screen.findByRole('menuitemradio', { name: 'By Project' }));
    const projectGroups = screen
      .getAllByTestId('sidebar-session-group')
      .map((el) => el.getAttribute('data-group-key'));
    expect(projectGroups).toEqual([
      'project:proj-nession',
      'project:proj-ops',
      'unbound',
      'unavailable',
    ]);
    expect(rowIds()).toEqual(initialIds);

    // By Agent: disambiguates duplicate display names using agent_id and shows Unknown.
    await user.click(screen.getByTestId('app-sessions-view-trigger'));
    await user.click(await screen.findByRole('menuitemradio', { name: 'By Agent' }));
    const agentGroupTexts = screen
      .getAllByTestId('sidebar-session-group')
      .map((el) => el.textContent ?? '');
    expect(agentGroupTexts.some((t) => t.includes('Development · devbox-01'))).toBe(true);
    expect(agentGroupTexts.some((t) => t.includes('Development · macbook'))).toBe(true);
    expect(agentGroupTexts.some((t) => t.includes('retired') && t.includes('Unknown'))).toBe(true);
    expect(rowIds()).toEqual(initialIds);
  });

  it('shows Current session locator when hidden in a collapsed group and restores focus without reselecting', async () => {
    const user = userEvent.setup();
    const onSelect = vi.fn();
    render(<AppSessionsSurface {...props({ onSelect })} />);

    await user.click(screen.getByTestId('app-sessions-view-trigger'));
    await user.click(await screen.findByRole('menuitemradio', { name: 'By Project' }));
    const nessionGroup = screen
      .getAllByTestId('sidebar-session-group')
      .find((el) => el.getAttribute('data-group-key') === 'project:proj-nession');
    expect(nessionGroup).toBeDefined();

    await user.click(nessionGroup!);
    expect(nessionGroup).toHaveAttribute('aria-expanded', 'false');

    const hint = screen.getByTestId('app-current-session-hint');
    expect(hint).toHaveTextContent('Current session');
    expect(hint).toHaveTextContent('fix-terminal-reconnect');

    await user.click(hint);
    expect(nessionGroup).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByTestId('session-item-devbox-01:fix-terminal-reconnect')).toHaveFocus();
    expect(onSelect).not.toHaveBeenCalled();
  });

  it('shows symmetric collapsible Projects and Agents sections in footer with independent persistence', async () => {
    const user = userEvent.setup();
    const onRefreshAgents = vi.fn();
    const { unmount } = render(<AppSessionsSurface {...props({ onRefreshAgents })} />);

    const projectsToggle = screen.getByTestId('app-projects-disclosure');
    const agentsToggle = screen.getByTestId('app-agents-disclosure');
    expect(projectsToggle).toHaveAttribute('aria-expanded', 'false');
    expect(agentsToggle).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByTestId('app-projects-count')).toHaveTextContent('2');
    expect(screen.getByTestId('app-agents-count')).toHaveTextContent('2 online');

    // Both sit inside the SessionList scroll viewport below Session rows.
    const allRows = screen.getAllByTestId('session-item-row');
    const lastRow = allRows[allRows.length - 1];
    const viewport = lastRow.closest('[data-slot="scroll-area-viewport"]');
    expect(viewport).not.toBeNull();
    expect(viewport).toBe(projectsToggle.closest('[data-slot="scroll-area-viewport"]'));
    expect(viewport).toBe(agentsToggle.closest('[data-slot="scroll-area-viewport"]'));

    // Resource menus stay reachable while sections are collapsed.
    await user.click(screen.getByTestId('app-agents-actions'));
    await user.click(await screen.findByRole('menuitem', { name: 'Refresh agents' }));
    expect(onRefreshAgents).toHaveBeenCalledTimes(1);
    expect(agentsToggle).toHaveAttribute('aria-expanded', 'false');

    await user.click(projectsToggle);
    expect(projectsToggle).toHaveAttribute('aria-expanded', 'true');
    expect(agentsToggle).toHaveAttribute('aria-expanded', 'false');
    unmount();

    // Persisted independently per serverScope.
    render(<AppSessionsSurface {...props({ serverScope: 'srv-test' })} />);
    expect(screen.getByTestId('app-projects-disclosure')).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByTestId('app-agents-disclosure')).toHaveAttribute('aria-expanded', 'false');

    render(<AppSessionsSurface {...props({ serverScope: 'srv-other' })} />);
    expect(screen.getAllByTestId('app-projects-disclosure')[1]).toHaveAttribute(
      'aria-expanded',
      'false',
    );
  });

  it('states an active filter outside the sheet, and clears it in one tap', async () => {
    const setStatusFilter = vi.fn();
    render(
      <AppSessionsSurface
        {...props({ statusFilter: 'offline', setStatusFilter })}
      />,
    );

    const chip = screen.getByTestId('session-list-filter-chip');
    expect(chip).toHaveTextContent('Offline');
    expect(screen.queryByTestId('session-list-filters-panel')).not.toBeInTheDocument();

    await userEvent.click(chip);
    expect(setStatusFilter).toHaveBeenCalledWith('all');
  });

  it('exposes all four Session actions without selecting the row', async () => {
    const onSelect = vi.fn();
    render(
      <AppSessionsSurface
        {...props({
          onSelect,
          onViewDetails: vi.fn(),
          onEditDetails: vi.fn(),
          onConfigure: vi.fn(),
          onKill: vi.fn(),
        })}
      />,
    );

    const target = sessions[1];
    await userEvent.click(screen.getByTestId(`session-actions-${target.session_id}`));
    const menu = await screen.findByRole('menu');
    expect(within(menu).getAllByRole('menuitem').map((item) => item.textContent)).toEqual([
      'Session details',
      'Edit details',
      'Attach settings',
      'Kill session',
    ]);
    expect(within(menu).getByRole('separator')).toBeInTheDocument();
    expect(onSelect).not.toHaveBeenCalled();
  });

  it('offers no way to collapse itself into a rail', () => {
    render(<AppSessionsSurface {...props()} />);
    expect(screen.queryByTestId('sidebar-collapse')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-rail')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-rail-expand')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-rail-agents')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-rail-sessions')).not.toBeInTheDocument();
  });

  it('keeps the 30% floor on the pull host and no nested top-chrome scroller', () => {
    render(<AppSessionsSurface {...props()} />);
    const host = screen.getByTestId('app-sessions-pull-host');
    const surface = screen.getByTestId('app-sessions-surface');
    const list = screen.getByTestId('app-sessions-list');
    expect(host.parentElement).toBe(surface);
    expect(host.className).toContain(AppSessionsListFloorClass);
    expect(host.className).not.toMatch(/\bmin-h-0\b/);
    expect(host).toContainElement(list);
    expect(list.className).not.toContain(AppSessionsListFloorClass);
    expect(list.className).toMatch(/\bmin-h-0\b/);
    expect(list.className).toMatch(/\bflex-1\b/);
  });

  it('leads an empty list straight to New Session and keeps footer resources reachable', () => {
    render(<AppSessionsSurface {...props({ sessions: [], filteredSessions: [] })} />);
    const empty = screen.getByTestId('app-sessions-empty');
    expect(empty).toBeInTheDocument();
    expect(empty.closest('[data-slot="scroll-area-viewport"]')).toBe(
      screen.getByTestId('app-agents-disclosure').closest('[data-slot="scroll-area-viewport"]'),
    );
    expect(screen.getByTestId('app-sessions-empty-new-session')).toBeEnabled();
    expect(screen.queryByTestId('app-sessions-empty-no-agent')).not.toBeInTheDocument();
  });

  it('keeps New Session visible but disabled when no Agent is online', () => {
    const offlineOnly = agents.filter((agent) => agent.status !== 'online');
    render(
      <AppSessionsSurface
        {...props({ sessions: [], filteredSessions: [], agents: offlineOnly })}
      />,
    );
    expect(screen.getByTestId('app-sessions-empty-new-session')).toBeDisabled();
    expect(screen.getByTestId('app-sessions-empty-no-agent')).toHaveTextContent(
      APP_START_SESSION_COPY.noAgent,
    );
  });

  it('reports a search miss and offers one-tap clearing', async () => {
    const setSearchQuery = vi.fn();
    render(
      <AppSessionsSurface
        {...props({
          filteredSessions: [],
          isSearchActive: true,
          searchQuery: 'nothing',
          setSearchQuery,
        })}
      />,
    );
    expect(screen.getByTestId('app-sessions-search-miss')).toHaveTextContent(
      'No sessions match "nothing"',
    );
    await userEvent.click(screen.getByTestId('app-sessions-clear-search'));
    expect(setSearchQuery).toHaveBeenCalledWith('');
  });

  it('sizes all 4 header icon controls with the shell icon-button token', () => {
    const iconSizeClass = 'size-[length:var(--nession-shell-icon-button-size)]';
    render(<AppSessionsSurface {...props()} />);
    for (const id of [
      'app-sessions-search-toggle',
      'app-sessions-view-trigger',
      'session-list-filters',
      'create-session',
    ]) {
      expect(screen.getByTestId(id).className).toContain(iconSizeClass);
    }
  });

  it('states the page title in the App title role', () => {
    render(<AppSessionsSurface {...props()} />);
    expect(screen.getByRole('heading', { name: 'Sessions' }).className).toContain(
      'text-[length:var(--nession-typography-title-size)]',
    );
  });

  it('groups history by time and drops per-row recency, keeping recency for a single bucket', () => {
    const spread: Session[] = [
      { ...sessions[0]!, session_id: 'a:today', last_activity: todayAt(30).toISOString() },
      { ...sessions[1]!, session_id: 'a:older', last_activity: todayAt(-10 * 1440).toISOString() },
    ];
    const { rerender } = render(
      <AppSessionsSurface {...props({ sessions: spread, filteredSessions: spread })} />,
    );
    expect(screen.getAllByTestId('session-group-label').map((el) => el.textContent)).toEqual([
      'Today',
      'Older',
    ]);
    for (const meta of screen.getAllByTestId('session-item-meta')) {
      expect(meta.textContent).not.toMatch(/ago|刚刚/);
    }

    const oneBucket: Session[] = sessions.map((s, i) => ({
      ...s,
      session_id: `a:${i}`,
      last_activity: todayAt(30 + i).toISOString(),
    }));
    rerender(
      <AppSessionsSurface {...props({ sessions: oneBucket, filteredSessions: oneBucket })} />,
    );
    expect(screen.queryAllByTestId('session-group-label')).toHaveLength(0);
    for (const meta of screen.getAllByTestId('session-item-meta')) {
      expect(meta.textContent).toMatch(/ago|刚刚/);
    }
  });
});

describe('App host pull-to-refresh (#4602, #5670)', () => {
  function drag(host: HTMLElement, dx: number, dy: number) {
    fireEvent.pointerDown(host, { pointerId: 1, clientX: 100, clientY: 100 });
    for (let i = 1; i <= 6; i += 1) {
      fireEvent.pointerMove(host, {
        pointerId: 1,
        clientX: 100 + (dx * i) / 6,
        clientY: 100 + (dy * i) / 6,
      });
    }
    fireEvent.pointerUp(host, { pointerId: 1, clientX: 100 + dx, clientY: 100 + dy });
  }

  it('commits one refresh for a qualified pull and none for a short pull', () => {
    const onRefresh = vi.fn();
    render(<AppSessionsSurface {...props({ onRefresh })} />);
    const host = screen.getByTestId('app-sessions-pull-host');
    drag(host, 0, 30);
    expect(onRefresh).not.toHaveBeenCalled();
    drag(host, 0, 90);
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it('does not arm while the link is down and surrenders horizontal drags', () => {
    const onRefresh = vi.fn();
    const { rerender } = render(
      <AppSessionsSurface {...props({ onRefresh, connectionStatus: 'reconnecting' })} />,
    );
    drag(screen.getByTestId('app-sessions-pull-host'), 0, 90);
    expect(onRefresh).not.toHaveBeenCalled();

    rerender(<AppSessionsSurface {...props({ onRefresh, connectionStatus: 'connected' })} />);
    drag(screen.getByTestId('app-sessions-pull-host'), 90, 10);
    expect(onRefresh).not.toHaveBeenCalled();
  });

  it('reports the host indicator phase while a read is in flight', () => {
    render(<AppSessionsSurface {...props({ refreshingSessions: true })} />);
    expect(screen.getByTestId('app-pull-indicator')).toHaveAttribute('data-phase', 'busy');
  });
});
