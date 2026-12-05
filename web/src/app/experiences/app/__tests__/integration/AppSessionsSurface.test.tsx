import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {
  AppSessionsSurface,
  type AppSessionsSurfaceProps,
} from '@/app/experiences/app/AppSessionsSurface';
import { APP_START_SESSION_COPY } from '@/app/experiences/app/AppHome';
import type { Agent, Session } from '@/types';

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
    session_name: 'fix-terminal-reconnect',
    agent_id: 'devbox-01',
    created_at: '2026-09-01T00:00:00Z',
    status: 'active',
    window_count: 1,
    attached_clients: 1,
    foreground_command: 'bash',
    last_activity: '2026-09-01T08:00:00Z',
  } as unknown as Session,
  {
    session_id: 'devbox-01:design-system',
    session_name: 'design-system',
    agent_id: 'devbox-01',
    created_at: '2026-09-01T00:00:00Z',
    status: 'detached',
    window_count: 1,
    attached_clients: 0,
    foreground_command: 'codex',
    last_activity: '2026-09-01T07:40:00Z',
  } as unknown as Session,
];

/**
 * The floor class the list must carry, spelled out here rather than imported
 * from the component: an assertion that reads the component's own constant
 * would follow any edit to it, and the point is to pin the token the list
 * depends on. App-scoped in name because the token only exists under
 * `[data-experience="app"]` (`nession/no-cross-experience-token`).
 */
const AppSessionsListFloorClass =
  'min-h-[length:var(--nession-shell-sessions-list-min-height)]';

/**
 * A local time `minutes` from today's midnight — negative for earlier days.
 *
 * The bucket boundaries are local midnights, so a test that wants "today" must
 * say *when in today* rather than "an hour ago": at 00:30, an hour ago is
 * yesterday, and the assertion would fail for one hour of every day.
 */
function todayAt(minutes: number): Date {
  const d = new Date();
  d.setHours(0, 0, 0, 0);
  return new Date(d.getTime() + minutes * 60_000);
}

function props(
  overrides: Partial<AppSessionsSurfaceProps> = {},
): AppSessionsSurfaceProps {  return {
    agents,
    filteredSessions: sessions,
    totalSessionCount: sessions.length,
    staleAgents: [],
    selectedId: 'devbox-01:fix-terminal-reconnect',
    clientSessionId: 'client-1',
    loadingSessions: false,
    searchQuery: '',
    setSearchQuery: vi.fn(),
    statusFilter: 'all',
    setStatusFilter: vi.fn(),
    sortField: 'name',
    sortDirection: 'desc',
    toggleSort: vi.fn(),
    isSearchActive: false,
    connectionStatus: 'connected',
    domain: null,
    onCreate: vi.fn(),
    onRefresh: vi.fn(),
    onSelect: vi.fn(),
    onConfigure: vi.fn(),
    onKill: vi.fn(),
    ...overrides,
  };
}

describe('App Sessions surface (#1050 stage 1)', () => {
  it('renders the Session list, and no service foot while connected', () => {
    // #1083 §8 / criterion 10. The foot is not hidden — it is not rendered, so
    // there is no empty strip where it was (which is what the last attempt at
    // this left behind). Criterion 15's counterpart is the degraded case below.
    render(<AppSessionsSurface {...props()} />);

    expect(screen.getByTestId('app-sessions-surface')).toBeInTheDocument();
    expect(screen.getAllByTestId('session-item-row')).toHaveLength(2);
    expect(screen.queryByTestId('app-sessions-problem')).not.toBeInTheDocument();
    expect(screen.getByTestId('create-session')).toBeEnabled();
  });

  it('shows the service state and a retry only when the link is degraded', async () => {
    // Criterion 11: degraded state stays visible where it affects action. The
    // retry is the action, and it is here rather than in the resting chrome
    // because a live connection makes a permanent one noise (#1083 §6).
    const onRefresh = vi.fn();
    render(
      <AppSessionsSurface
        {...props({ connectionStatus: 'reconnecting', onRefresh })}
      />,
    );

    const problem = screen.getByTestId('app-sessions-problem');
    expect(problem).toHaveTextContent('Reconnecting');
    // The healthy case renders nothing in this strip at all — asserted above.
    // #4602 adds a header action in every state; the degraded strip keeps its
    // own contextual retry, and both drive the same current-scope refresh.
    await userEvent.click(within(problem).getByLabelText('Refresh sessions'));
    expect(onRefresh).toHaveBeenCalled();
  });

  it('keeps the filter entry in the field, and the panel closed until asked', async () => {
    // Criterion 4: search is the only persistent control row above history. The
    // trigger rides in the field's own box; the chips and sort are behind it,
    // and the testid is the one the standing row had — ids name controls.
    render(<AppSessionsSurface {...props()} />);

    const trigger = screen.getByTestId('session-list-filters');
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByTestId('session-list-filters-panel')).not.toBeInTheDocument();

    await userEvent.click(trigger);
    expect(screen.getByTestId('session-list-filters-panel')).toBeInTheDocument();
  });

  it('states an active filter outside the panel, and clears it in one tap', async () => {
    // The panel holds the choice; the chip holds the fact. A filter that has
    // been applied must not be something the user has to open a panel to
    // rediscover (`session-list.md`: "search result/state chip only while a
    // filter is active").
    const setStatusFilter = vi.fn();
    render(
      <AppSessionsSurface
        {...props({ statusFilter: 'offline', setStatusFilter })}
      />,
    );

    const chip = screen.getByTestId('session-list-filter-chip');
    expect(chip).toHaveTextContent('Offline');
    // The panel is closed, so the chip is not a restatement of something else
    // already on screen.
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

  /**
   * One fresh surface per action. Reopening one popup four times races Base
   * UI's open/close inert window under the coverage run; each action is an
   * independent claim anyway.
   */
  describe('App action forwarding', () => {
    function renderActions() {
      const onSelect = vi.fn();
      const onViewDetails = vi.fn();
      const onEditDetails = vi.fn();
      const onConfigure = vi.fn();
      const onKill = vi.fn();
      render(
        <AppSessionsSurface
          {...props({
            onSelect,
            onViewDetails,
            onEditDetails,
            onConfigure,
            onKill,
          })}
        />,
      );
      return { onSelect, onViewDetails, onEditDetails, onConfigure, onKill };
    }

    async function choose(action: 'details' | 'edit' | 'settings' | 'kill') {
      const target = sessions[1];
      await userEvent.click(screen.getByTestId(`session-actions-${target.session_id}`));
      const item = await screen.findByTestId(`session-actions-${action}-${target.session_id}`);
      await waitFor(
        () => expect(item).not.toHaveStyle({ pointerEvents: 'none' }),
        { timeout: 3_000 },
      );
      await userEvent.click(item);
      return target;
    }

    it('routes Session details to the App details owner', async () => {
      const handlers = renderActions();
      const target = await choose('details');
      expect(handlers.onViewDetails).toHaveBeenCalledWith(target);
      expect(handlers.onSelect).not.toHaveBeenCalled();
    });

    it('routes Edit details to the App metadata editor owner', async () => {
      const handlers = renderActions();
      const target = await choose('edit');
      expect(handlers.onEditDetails).toHaveBeenCalledWith(target);
      expect(handlers.onSelect).not.toHaveBeenCalled();
    });

    it('routes Attach settings to the configure owner without attaching', async () => {
      const handlers = renderActions();
      const target = await choose('settings');
      expect(handlers.onConfigure).toHaveBeenCalledWith(target);
      expect(handlers.onSelect).not.toHaveBeenCalled();
    });

    it('routes Kill to the existing destructive owner', async () => {
      const handlers = renderActions();
      const target = await choose('kill');
      expect(handlers.onKill).toHaveBeenCalledWith(target);
      expect(handlers.onSelect).not.toHaveBeenCalled();
    });
  });

  it('offers no way to collapse itself into a rail', () => {
    // #1050 Finding 1: the App inherited `SidebarProps.collapsible`'s `true`
    // default, so its full-width overlay could collapse into a 50px rail with
    // no re-expand affordance anywhere in the App frame. The prop is not in
    // this component's props at all; this pins that it stays that way.
    // #1196 §8 keeps the boundary on the controlled side too: no rail, no
    // rail controls, no collapse state leaking into the App composition.
    render(<AppSessionsSurface {...props()} />);

    expect(screen.queryByTestId('sidebar-collapse')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-rail')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-rail-expand')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-rail-agents')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-rail-sessions')).not.toBeInTheDocument();
  });

  it('demotes Agents to a disclosure that starts closed', () => {
    render(<AppSessionsSurface {...props()} />);

    // Closed by default: session navigation is what this surface is for.
    expect(screen.queryByTestId('sidebar-agents')).not.toBeInTheDocument();
    expect(screen.getByTestId('app-agents-disclosure')).toHaveAttribute(
      'aria-expanded',
      'false',
    );
    // #1083: the count is what the entry *names* — `1 online`, not the 2 Agents
    // that exist. The fixture carries one online and one offline, so the two
    // readings differ and `toHaveTextContent('2')` could not tell them apart.
    expect(screen.getByTestId('app-agents-count')).toHaveTextContent('1 online');
  });

  it('puts the Agents entry below the Session rows, not above them', () => {
    // The whole point of #1083's criterion 9: infrastructure that leads the
    // page is the management console the issue is about. Position is asserted
    // as DOM order rather than as a style, because the move is the requirement.
    render(<AppSessionsSurface {...props()} />);

    const rows = screen.getAllByTestId('session-item-row');
    const entry = screen.getByTestId('app-agents-disclosure');
    const lastRow = rows[rows.length - 1];
    expect(lastRow).toBeDefined();
    expect(
      lastRow.compareDocumentPosition(entry) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    // #4938: secondary navigation shares the list's scroll viewport rather
    // than competing with the list for the surface's short-screen height.
    const viewport = lastRow.closest('[data-slot="scroll-area-viewport"]');
    expect(viewport).not.toBeNull();
    expect(viewport).toBe(entry.closest('[data-slot="scroll-area-viewport"]'));
  });

  it('keeps the Agents rows reachable behind the disclosure', async () => {
    render(<AppSessionsSurface {...props()} />);

    await userEvent.click(screen.getByTestId('app-agents-disclosure'));

    // The same SidebarAgents rows the Web column renders — not a reimplementation.
    expect(screen.getByTestId('sidebar-agents')).toBeInTheDocument();
    expect(screen.getByTestId('sidebar-agent-devbox-01')).toBeInTheDocument();
    expect(screen.getByTestId('sidebar-agent-sg-prod')).toBeInTheDocument();
    expect(screen.getByTestId('app-agents-disclosure')).toHaveAttribute(
      'aria-expanded',
      'true',
    );

    // One "Agents" label, not two: the caller owns the head here, so the
    // closed→open transition must not stack a second one above the rows.
    expect(screen.getAllByText('Agents')).toHaveLength(1);

    await userEvent.click(screen.getByTestId('app-agents-disclosure'));
    expect(screen.queryByTestId('sidebar-agents')).not.toBeInTheDocument();
  });

  it('lets the chrome yield and keeps a floor under the list', () => {
    // Geometry, not styling. jsdom has no layout, so this pins the composition
    // contract that produces the geometry — the browser measurement behind this
    // change is recorded in the PR: at 844×390 the list wrapper used to be
    // exactly 0px and every row was unreachable (#1057).
    render(<AppSessionsSurface {...props()} />);

    const chrome = screen.getByTestId('app-sessions-chrome');
    // Shrinkable and scrollable: the deficit lands here.
    expect(chrome.className).toMatch(/\bmin-h-0\b/);
    expect(chrome.className).toMatch(/\boverflow-y-auto\b/);
    expect(chrome.className).not.toMatch(/\bshrink-0\b/);

    // ...and the list cannot follow it down, because `flex-1` alone has a zero
    // basis and takes no share of the deficit.
    const list = screen.getByTestId('app-sessions-list');
    // #4938: the pull host is the direct flex child of the surface. The
    // 30% token must be measured against that surface, not the nested list.
    const host = screen.getByTestId('app-sessions-pull-host');
    const surface = screen.getByTestId('app-sessions-surface');
    expect(host.parentElement).toBe(surface);
    expect(host.className).toContain(AppSessionsListFloorClass);
    expect(host.className).not.toMatch(/\bmin-h-0\b/);
    expect(host).toContainElement(list);
    expect(list.className).not.toContain(AppSessionsListFloorClass);
    expect(list.className).toMatch(/\bmin-h-0\b/);
    expect(list.className).toMatch(/\bflex-1\b/);
  });

  it('keeps Session selection as the row action', async () => {
    const onSelect = vi.fn();
    render(<AppSessionsSurface {...props({ onSelect })} />);

    await userEvent.click(screen.getByTestId('session-item-devbox-01:design-system'));

    // Selection is what the row is for; the row's secondary actions live behind
    // their own controls and must not swallow it.
    expect(onSelect).toHaveBeenCalledTimes(1);
    expect(onSelect.mock.calls[0][0]).toMatchObject({
      session_id: 'devbox-01:design-system',
    });
  });

  it("says what it searches instead of inheriting Web's copy", () => {
    // The App filters Sessions only — `filterSessions` matches a Session's name
    // and its Agent id, and Agents are a collapsed disclosure here, never a
    // filtered set. `SearchBar`'s default promises both sets, so this surface
    // passes its own copy (#1050 stage 3). Web is untouched: `SessionListHeader`
    // passes no `placeholder` and `SearchBar.test.tsx` pins the default.
    render(<AppSessionsSurface {...props()} />);

    expect(screen.getByPlaceholderText('Search sessions...')).toBeInTheDocument();
    expect(
      screen.queryByPlaceholderText('Search agents and sessions...'),
    ).not.toBeInTheDocument();
  });

  it('annotates its filter chips with no count', async () => {
    render(<AppSessionsSurface {...props()} />);
    await userEvent.click(screen.getByTestId('session-list-filters'));

    // An accessible name is exact here, badge text included — so these resolve
    // only while the chips are their bare labels. They used to read "Online 1"
    // / "Offline 1" from Agent counts while filtering Sessions; a count is part
    // of the name, which is why this is the assertion that fails if it returns
    // (see `SessionsFilters` for why it is gone rather than corrected).
    expect(screen.getByRole('button', { name: 'All' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Online' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Offline' })).toBeInTheDocument();
  });

  it('moves filters and sort behind a single trigger', async () => {
    const setStatusFilter = vi.fn();
    const toggleSort = vi.fn();
    const onCreate = vi.fn();
    render(
      <AppSessionsSurface
        {...props({ setStatusFilter, toggleSort, onCreate })}
      />,
    );

    expect(
      screen.queryByTestId('session-list-filters-panel'),
    ).not.toBeInTheDocument();

    await userEvent.click(screen.getByTestId('session-list-filters'));

    // The chips filter Sessions and now say only that — no Agent counts.
    expect(screen.getByTestId('session-list-filters-panel')).toBeInTheDocument();
    await userEvent.click(screen.getByRole('button', { name: /Online/ }));
    expect(setStatusFilter).toHaveBeenCalledWith('online');

    await userEvent.click(screen.getByRole('button', { name: 'Name' }));
    expect(toggleSort).toHaveBeenCalledWith('name');
    await userEvent.click(screen.getByRole('button', { name: 'Activity' }));
    expect(toggleSort).toHaveBeenCalledWith('activity');

    // #4602 supersedes #1083 §6 for this action: the manual refresh lives in
    // the header in every state, including healthy. The filters panel adds no
    // second refresh of its own.
    expect(screen.getByLabelText('Refresh sessions')).toBeInTheDocument();
    expect(
      within(screen.getByTestId('session-list-filters-panel'))
        .queryByLabelText('Refresh sessions'),
    ).not.toBeInTheDocument();

    await userEvent.click(screen.getByTestId('create-session'));
    expect(onCreate).toHaveBeenCalledTimes(1);
  });

  it('leads an empty list straight to New Session (#1083 §9)', () => {
    // Criterion 12. The empty state is an invitation, not a report — and the
    // words are `AppHome`'s, imported rather than repeated, because #1083
    // requires creation to mean one thing on both screens.
    render(<AppSessionsSurface {...props({ filteredSessions: [] })} />);

    const empty = screen.getByTestId('app-sessions-empty');
    expect(empty).toBeInTheDocument();
    expect(empty.closest('[data-slot="scroll-area-viewport"]')).toBe(screen.getByTestId('app-agents-disclosure').closest('[data-slot="scroll-area-viewport"]'));
    expect(screen.getByText(APP_START_SESSION_COPY.heading)).toBeInTheDocument();
    expect(screen.getByText(APP_START_SESSION_COPY.supporting)).toBeInTheDocument();

    const create = screen.getByTestId('app-sessions-empty-new-session');
    expect(create).toBeEnabled();
    expect(create).toHaveTextContent(APP_START_SESSION_COPY.create);

    // Online Agents exist, so creation is possible and there is nothing to
    // explain.
    expect(screen.queryByTestId('app-sessions-empty-no-agent')).not.toBeInTheDocument();
  });

  it('keeps New Session visible but disabled when no Agent is online', () => {
    // The issue is explicit that the affordance must not be hidden: a user who
    // cannot see the control cannot tell whether it is missing or unavailable.
    // The explanation travels with the button, not with the heading.
    const offlineOnly = agents.filter((agent) => agent.status !== 'online');
    render(
      <AppSessionsSurface
        {...props({ filteredSessions: [], agents: offlineOnly })}
      />,
    );

    const create = screen.getByTestId('app-sessions-empty-new-session');
    expect(create).toBeVisible();
    expect(create).toBeDisabled();
    expect(screen.getByTestId('app-sessions-empty-no-agent')).toHaveTextContent(
      APP_START_SESSION_COPY.noAgent,
    );
  });

  it('reports a search miss and offers to clear it (#1083 §9)', async () => {
    // The query is quoted: "no sessions match" without saying what was searched
    // is a status report the reader cannot act on.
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

  it('sizes its text controls by role, and its icon control by the icon token', () => {
    // #1073: the surface's own controls answer "what is this text's job", not
    // "which primitive rendered it". Every one of them was `text-xs` (12px)
    // from `Button size="sm"` — smaller than the search placeholder above them
    // and smaller than the metadata under the rows they act on.
    //
    // The header's `+` is not an exception to that rule but outside it: it has
    // no text, so there is no type role for it to take. #1083 moved creation
    // into the header as an icon (it was a labelled `+ New Session` row), and
    // it is sized by the icon-button token, which is where the 44px floor the
    // App contract measures actually comes from.
    const AppBodyRoleClass = 'text-[length:var(--nession-typography-body-size)]';
    const AppIconButtonSizeClass = 'size-[length:var(--nession-shell-icon-button-size)]';
    render(<AppSessionsSurface {...props()} />);

    // Both resting controls are icons now — creation in the header, the filter
    // entry in the field (#1083 §3, §5). Neither has text, so neither takes a
    // type role; both take the icon token, which is where the 44px floor the
    // App contract measures actually comes from. The text-bearing controls
    // (the chips and the sort row) are asserted in the test below.
    for (const id of ['create-session', 'session-list-filters']) {
      const control = screen.getByTestId(id);
      expect(control.className).not.toContain(AppBodyRoleClass);
      expect(control.className).toContain(AppIconButtonSizeClass);
    }
  });

  it('states the page title in the App title role (#1073)', () => {
    // Criterion 2: `Sessions` is a page title, not the muted section label this
    // screen used to open with. The role class is asserted rather than the size
    // because a literal px would be the local type decision #1073 forbids.
    //
    // `AppTitleRoleClass` is named, and named for the experience, because
    // `--nession-typography-title-size` is emitted only under `[data-experience="app"]`
    // — an unnamed literal here is what `nession/no-cross-experience-token`
    // reports, and it is right to: the same string outside the App resolves to
    // nothing and the declaration is dropped silently.
    const AppTitleRoleClass = 'text-[length:var(--nession-typography-title-size)]';
    render(<AppSessionsSurface {...props()} />);

    expect(screen.getByRole('heading', { name: 'Sessions' }).className).toContain(
      AppTitleRoleClass,
    );
  });

  it('groups history by time, and then drops the per-row recency (#1083)', () => {
    // The "never both" rule, and the only place it can be checked cheaply: with
    // two buckets the labels appear *and* the rows lose their third slot. Built
    // against the real clock rather than a faked one, so the buckets are the
    // ones a user would see — an hour ago is today, ten days ago is not.
    // Anchored to local midnight, not to `now - 1h`: an hour before 00:30 is
    // *yesterday*, so a relative offset puts this session in the wrong bucket
    // for the first hour of every day. 00:30 today is always today.
    const spread: Session[] = [
      { ...sessions[0]!, session_id: 'a:today', last_activity: todayAt(30).toISOString() },
      { ...sessions[1]!, session_id: 'a:older', last_activity: todayAt(-10 * 1440).toISOString() },
    ];
    render(<AppSessionsSurface {...props({ filteredSessions: spread })} />);

    // Today and Older, and no `Previous 7 days` between them: the empty bucket
    // is dropped rather than labelled.
    expect(
      screen.getAllByTestId('session-group-label').map((el) => el.textContent),
    ).toEqual(['Today', 'Older']);

    for (const meta of screen.getAllByTestId('session-item-meta')) {
      expect(meta.textContent).not.toMatch(/ago|刚刚/);
    }
  });

  it('leaves the list flat, and the recency in place, when one bucket holds it', () => {
    // The other half of "never both": grouping that has nothing to say must not
    // put a label over the whole list. Both fixtures here are an hour old.
    const oneBucket: Session[] = sessions.map((s, i) => ({
      ...s,
      session_id: `a:${i}`,
      last_activity: todayAt(30 + i).toISOString(),
    }));
    render(<AppSessionsSurface {...props({ filteredSessions: oneBucket })} />);

    expect(screen.queryAllByTestId('session-group-label')).toHaveLength(0);
    for (const meta of screen.getAllByTestId('session-item-meta')) {
      expect(meta.textContent).toMatch(/ago|刚刚/);
    }
  });

  it('sizes the chips and the sort row by the same control role', async () => {
    const AppBodyRoleClass = 'text-[length:var(--nession-typography-body-size)]';
    render(<AppSessionsSurface {...props()} />);

    await userEvent.click(screen.getByTestId('session-list-filters'));

    // The chips are `Button size="sm"` and the sort row is a plain div; both are
    // controls on this surface, so both take the one role.
    expect(screen.getByRole('button', { name: 'Online' }).className).toContain(AppBodyRoleClass);
    expect(screen.getByRole('button', { name: 'Name' }).closest('div')?.className).toContain(
      AppBodyRoleClass,
    );
  });
});

describe('App host pull-to-refresh (#4602 SC-05)', () => {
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

  it('does not arm while the link is down', () => {
    const onRefresh = vi.fn();
    render(<AppSessionsSurface {...props({ onRefresh, connectionStatus: 'reconnecting' })} />);
    drag(screen.getByTestId('app-sessions-pull-host'), 0, 90);
    expect(onRefresh).not.toHaveBeenCalled();
  });

  it('surrenders a horizontal contact to the pager', () => {
    const onRefresh = vi.fn();
    render(<AppSessionsSurface {...props({ onRefresh })} />);
    drag(screen.getByTestId('app-sessions-pull-host'), 90, 10);
    expect(onRefresh).not.toHaveBeenCalled();
  });

  it('exposes the header action in the healthy state and drives the same refresh', async () => {
    const onRefresh = vi.fn();
    render(<AppSessionsSurface {...props({ onRefresh })} />);
    const header = screen.getByTestId('app-sessions-header');
    await userEvent.click(within(header).getByLabelText('Refresh sessions'));
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it('reports the host indicator phase while a read is in flight', () => {
    render(<AppSessionsSurface {...props({ refreshingSessions: true })} />);
    expect(screen.getByTestId('app-pull-indicator')).toHaveAttribute('data-phase', 'busy');
  });
});
