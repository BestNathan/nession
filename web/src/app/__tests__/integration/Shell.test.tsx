import { describe, it, expect, vi, beforeEach } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router-dom';
import { Provider, createStore } from 'jotai';
import { Shell } from '@/app/Shell';
import { sessionIdAtom } from '@/product/session/state';
import { toast } from 'sonner';
import type { Agent, Session } from '@/types';

async function openSessionAction(
  id: string,
  action: 'settings' | 'kill' | 'details' | 'edit',
): Promise<void> {
  await userEvent.click(screen.getByTestId(`session-actions-${id}`));
  const item = await screen.findByTestId(`session-actions-${action}-${id}`);
  await waitFor(() => expect(item).not.toHaveStyle({ pointerEvents: 'none' }));
  await userEvent.click(item);
}


const agent: Agent = {
  agent_id: 'a1', hostname: 'devbox-01', display_name: 'devbox-01',
  ip_address: '10.0.0.1', port: 1, status: 'offline', session_count: 1,
  last_heartbeat: '2026-01-01T00:00:00Z',
};
const sess: Session = {
  session_id: 'a1:fix', agent_id: 'a1', session_name: 'Fix terminal reconnect',
  status: 'active', window_count: 1, attached_clients: 0,
  last_activity: new Date().toISOString(),
};

const dashboard = vi.hoisted(() => ({
  current: {
    agents: [] as Agent[],
    sessions: [] as Session[],
    staleAgents: [] as string[],
    filteredSessions: [] as Session[],
    loadingSessions: false,
    sessionsLoaded: true,
    error: null as string | null,
    fetchSessions: vi.fn(),
    refreshSessions: vi.fn(),
    refreshAgents: vi.fn(),
    clearError: vi.fn(),
    searchQuery: '',
    setSearchQuery: vi.fn(),
    statusFilter: 'all' as const,
    setStatusFilter: vi.fn(),
    sortField: 'activity' as const,
    sortDirection: 'desc' as const,
    toggleSort: vi.fn(),
    isSearchActive: false,
    showCreateModal: false,
    setShowCreateModal: vi.fn(),
    sessionToKill: null as Session | null,
    setSessionToKill: vi.fn(),
    handleSessionCreated: vi.fn(),
    insertSession: vi.fn(),
    handleSessionKilled: vi.fn(),
  },
}));

const attachChoice = vi.hoisted(() => ({
  mode: 'auto' as const,
  attachInfo: { mode: 'relay' as const, session_id: 'a1:fix' },
  orderedUrls: [] as string[],
  latencies: [] as never[],
  selectedUrl: null,
  relayUrl: null,
  renderer: 'canvas' as const,
}));

vi.mock('@/app/useDashboard', () => ({
  useDashboard: () => dashboard.current,
}));
vi.mock('@/app/TerminalRegion', () => ({
  // The mock draws the slot the real region is handed, so the surface
  // navigation the shell composes stays reachable in these tests (#1204).
  TerminalRegion: ({ surfaceAction }: { surfaceAction?: React.ReactNode }) => (
    <div data-testid="terminal">{surfaceAction}</div>
  ),
}));
vi.mock('@/app/experiences/web/FilesWebLayout', () => ({
  FilesWebLayout: () => <div data-testid="file-workspace" />,
}));
vi.mock('@/app/experiences/web/EnvWebLayout', () => ({
  EnvWebLayout: () => <div data-testid="env-workspace" />,
}));
vi.mock('@/product/session/components/CreateSessionDialog', () => ({
  // The stub exposes what the real dialog hands over on success — the created
  // Session's id (#1082) — so the composition that consumes it can be tested
  // here rather than only in the dialog's own suite, where the consumer does
  // not exist.
  CreateSessionDialog: ({
    isOpen,
    onCreated,
  }: {
    isOpen: boolean;
    onCreated: (sessionId?: string) => void;
  }) =>
    isOpen ? (
      <div data-testid="create-session-dialog">
        <button
          type="button"
          data-testid="create-session-submit"
          onClick={() => onCreated('a1:created')}
        />
      </div>
    ) : null,
}));
vi.mock('@/app/experiences/app/AppCreateSessionSurface', () => ({
  // The App composition replaces the Web dialog under `experience=app`
  // (#3089); the stub still exposes the ACK's created id, which is what these
  // composition tests consume.
  AppCreateSessionSurface: ({
    isOpen,
    onCreated,
  }: {
    isOpen: boolean;
    onCreated: (sessionId?: string) => void;
  }) =>
    isOpen ? (
      <div data-testid="create-session-dialog">
        <button
          type="button"
          data-testid="create-session-submit"
          onClick={() => onCreated('a1:created')}
        />
      </div>
    ) : null,
}));
vi.mock('@/product/session/components/KillConfirmDialog', () => ({
  KillConfirmDialog: ({ isOpen }: { isOpen: boolean }) =>
    isOpen ? <div data-testid="kill-session-dialog" /> : null,
}));
vi.mock('@/platform/server/components/ServerInfoMenu', () => ({
  ServerInfoMenu: () => <div data-testid="server-info-menu" />,
}));
vi.mock('@/product/session/components/AttachDialog', () => ({
  AttachDialog: ({
    isOpen,
    onConfirm,
    session,
    intent = 'attach',
  }: {
    isOpen: boolean;
    onConfirm: (s: Session, c: typeof attachChoice) => void;
    session: Session | null;
    intent?: string;
  }) =>
    isOpen && session ? (
      <div data-testid="attach-dialog">
        <span data-testid="attach-dialog-intent">{intent}</span>
        {/* The session the flow selected, so a case can assert *which* row
            became current rather than only that something did. */}
        <span data-testid="attach-dialog-session">{session.session_id}</span>
        <button
          type="button"
          data-testid="attach-confirm"
          onClick={() => onConfirm(session, attachChoice)}
        />
      </div>
    ) : null,
}));
vi.mock('@/app/experiences/app/AppAttachSurface', () => ({
  AppAttachSurface: ({
    isOpen,
    onConfirm,
    session,
    intent = 'attach',
  }: {
    isOpen: boolean;
    onConfirm: (s: Session, c: typeof attachChoice) => void;
    session: Session | null;
    intent?: string;
  }) =>
    isOpen && session ? (
      <div data-testid="attach-dialog">
        <span data-testid="attach-dialog-intent">{intent}</span>
        <span data-testid="attach-dialog-session">{session.session_id}</span>
        <button
          type="button"
          data-testid="attach-confirm"
          onClick={() => onConfirm(session, attachChoice)}
        />
      </div>
    ) : null,
}));
vi.mock('sonner', () => ({
  toast: { success: vi.fn() },
}));
// New-model core surface: the shell builds its relay handle via
// relayServerHandle(wsService), whose transport members delegate to
// onConnectionStateChange + connectionState (platform/attach/relayServerConnection.ts).
// 'connected' mirrors the shell's post-handshake render state.
vi.mock('@/shared/hooks/useWebSocket', () => ({
  useWebSocket: () => ({
    connectionState: 'connected',
    onConnectionStateChange: vi.fn(() => () => {}),
    // Legacy facade members some in-flight consumers still consult; inert
    // shims that disappear once those land on the new core.
    requestAttach: vi.fn(),
    beginRelay: vi.fn(),
    onConnectionChange: vi.fn(() => () => {}),
  }),
}));

const deepLink = vi.hoisted(() => ({
  isRestoringDeepLink: false,
  sessionIdFromUrl: null as string | null,
  restored: new Set<string>(),
  /** The shell's selection-sync callback, as the real hook receives it. */
  sync: null as ((session: Session) => void) | null,
}));

// Faithful to the real hook: a sessionIdFromUrl restores that session's
// selection (guarded so the render-phase restore runs once per id).
vi.mock('@/app/useDeepLink', () => ({
  useDeepLink: (opts: {
    sessions: Session[];
    onRestoreSession: (session: Session) => void;
    onSyncSessionSelection?: (session: Session) => void;
  }) => {
    // Faithful to the real hook's "already attached to the URL Session"
    // branch: sync selection when the shell exposes that operation, and fall
    // back to the restore callback when it does not (the pre-#2514 wiring).
    // The fallback is what lets the regression test fail if the separation is
    // ever undone.
    deepLink.sync = opts.onSyncSessionSelection ?? opts.onRestoreSession;
    if (
      deepLink.sessionIdFromUrl &&
      !deepLink.restored.has(deepLink.sessionIdFromUrl)
    ) {
      deepLink.restored.add(deepLink.sessionIdFromUrl);
      const session = opts.sessions.find(
        (s) => s.session_id === deepLink.sessionIdFromUrl,
      );
      if (session) {
        opts.onRestoreSession(session);
      }
    }
    return {
      isRestoringDeepLink: deepLink.isRestoringDeepLink,
      sessionIdFromUrl: deepLink.sessionIdFromUrl,
    };
  },
}));

const mobileNav = vi.hoisted(() => ({
  showList: true,
  showDetail: true,
  openDetail: vi.fn(),
  openList: vi.fn(),
  isWide: true,
}));

vi.mock('@/app/useMobileNav', () => ({
  useMobileNav: () => mobileNav,
}));

function renderShell(initialEntry = '/') {
  const store = createStore();
  const view = render(
    <Provider store={store}>
      <MemoryRouter initialEntries={[initialEntry]}>
        <Shell connectionStatus="connected" />
      </MemoryRouter>
    </Provider>,
  );
  return { store, ...view };
}

// Capsule V2 (#1347): clickDisclosedCapability helper removed — the disclosure
// menu no longer exists in Workspace.

describe('Shell', () => {
  beforeEach(() => {
    // confirmAttach persists per-Session attach profiles on confirm; clear
    // them so a confirm in one test cannot seed the next test's dialog-vs-fast-path.
    localStorage.clear();
    deepLink.isRestoringDeepLink = false;
    deepLink.sessionIdFromUrl = null;
    deepLink.restored.clear();
    deepLink.sync = null;
    mobileNav.showList = true;
    mobileNav.showDetail = true;
    mobileNav.isWide = true;
    mobileNav.openDetail.mockClear();
    mobileNav.openList.mockClear();
    dashboard.current.setShowCreateModal.mockClear();
    dashboard.current.clearError.mockClear();
    dashboard.current.refreshSessions.mockClear();
    dashboard.current.refreshAgents.mockClear();
    dashboard.current = {
      ...dashboard.current,
      agents: [agent],
      sessions: [sess],
      filteredSessions: [sess],
      staleAgents: [],
      showCreateModal: false,
      sessionToKill: null,
    };
  });

  it('applies shell class for light chrome lock', () => {
    renderShell();
    expect(screen.getByTestId('shell').className).toMatch(
      /shell/,
    );
  });

  it('applies data-sf-design polish token overlay on shell root', () => {
    renderShell();
    expect(screen.getByTestId('shell')).toHaveAttribute(
      'data-sf-design',
      'polish',
    );
  });

  it('applies safe-area padding to sidebar footer', async () => {
    deepLink.sessionIdFromUrl = sess.session_id;
    renderShell();
    const footer = screen.getByTestId('sidebar-footer');
    // The floor is the foot's own token, so the inset still wins on a device
    // that has one and the padding stays on the design system's scale where it
    // does not.
    expect(footer.className).toMatch(
      /pb-\[max\(var\(--nession-shell-foot-pad-y\),env\(safe-area-inset-bottom\)\)\]/,
    );
    expect(footer.className).toMatch(/shell-space|var\(--nession-shell-space/);
  });

  it('lists sessions in the sidebar column, without an Agent card grid', () => {
    // Wide is two columns now, so the rows are present without opening anything.
    // The Agents section reports infrastructure; it is still not a card grid and
    // Sessions are still not filed under their Agent.
    deepLink.sessionIdFromUrl = sess.session_id;
    renderShell();
    expect(screen.getByTestId('sidebar-column')).toBeInTheDocument();
    expect(screen.getByTestId('session-item-a1:fix')).toBeInTheDocument();
    expect(screen.getByTestId('sidebar-agents-entry')).toBeInTheDocument();
    expect(screen.queryByTestId('sidebar-agents')).not.toBeInTheDocument();
    expect(screen.queryByTestId('agent-grid')).not.toBeInTheDocument();
  });

  // Capsule V2 (#1347): discoverable capabilities are no longer accessible from
  // Workspace. The test now stops after opening Workspace and verifying the
  // unavailable state. Capability switching through disclosure menu is removed.
  it('selects a session, defaults to Terminal, then opens Workspace', async () => {
    deepLink.sessionIdFromUrl = sess.session_id;
    renderShell();
    await userEvent.click(screen.getByTestId('session-item-a1:fix'));
    // No header heading any more — Session identity is the selected row.
    expect(screen.getByTestId('session-item-a1:fix')).toBeInTheDocument();
    // Terminal is the default surface, so the only destination action on it is
    // the one that leaves it (#1204). Its reciprocal exists only inside the
    // Workspace panel, which is mounted hidden — never as a second visible
    // control on the Terminal surface.
    expect(screen.getByTestId('surface-action-open-workspace')).toBeInTheDocument();
    expect(
      screen.getByTestId('surface-action-open-terminal').closest('[role="region"]'),
    ).toHaveClass('hidden');
    await userEvent.click(screen.getByRole('button', { name: 'Open Workspace' }));

    // Files is the default opened capability, but this shell has no file ops
    // (relay-only), so it holds a stable explanatory state rather than a dead
    // slot or an arbitrary switch to another registered capability.
    expect(screen.getByTestId('workspace-capability-unavailable')).toHaveTextContent(
      'Files is not available here',
    );

    // Capsule V2: no disclosure menu in Workspace — discoverable capabilities
    // are accessed through Work Overview in Terminal form.
    expect(screen.queryByTestId('workspace-capability-more')).not.toBeInTheDocument();
  });

  it('keeps the Workspace open when the Sessions projection refreshes', async () => {
    deepLink.sessionIdFromUrl = sess.session_id;
    renderShell();
    await userEvent.click(screen.getByTestId('session-item-a1:fix'));
    await userEvent.click(screen.getByRole('button', { name: 'Open Workspace' }));

    const workspaceRegion = screen
      .getByTestId('surface-action-open-terminal')
      .closest('[role="region"]');
    expect(workspaceRegion).not.toHaveClass('hidden');

    // The real hook re-syncs selection on every Sessions projection change
    // (foreground command, attached clients, another Session). Syncing the
    // already-selected Session must not move the user back to Terminal.
    act(() => {
      deepLink.sync?.(sess);
    });

    expect(workspaceRegion).not.toHaveClass('hidden');
  });

  it('shows empty copy when there are no sessions', () => {
    dashboard.current = {
      ...dashboard.current,
      agents: [],
      sessions: [],
      filteredSessions: [],
    };
    // At wide this is the Web frame: the empty line sits beside the sidebar's
    // own list copy. The narrow case is the App's home, and is its own test
    // (#1082) — it no longer renders this line at all.
    renderShell();
    expect(screen.getByText(/No sessions/i)).toBeInTheDocument();
  });

  it('gives the no-session App root a home with an action instead of a status line (#1082)', () => {
    dashboard.current = {
      ...dashboard.current,
      // The shared fixture Agent is offline; this case is the one where
      // creation can succeed.
      agents: [{ ...agent, status: 'online' }],
      sessions: [],
      filteredSessions: [],
    };
    mobileNav.isWide = false;
    renderShell();

    // The screen the issue was filed about: it used to say "Select a session to
    // start working" and offer nothing — and once the Sessions drawer was
    // dismissed there was no way back to one either.
    expect(screen.queryByTestId('session-empty-state')).not.toBeInTheDocument();
    const home = screen.getByTestId('app-home');
    expect(home).toBeInTheDocument();

    // The primary action is on the screen, named the way the control it opens
    // is named everywhere, and it is the *enabled* case here: an Agent is
    // online.
    expect(screen.getByTestId('app-home-new-session')).toBeEnabled();
    expect(screen.getByText('New Session')).toBeInTheDocument();
    expect(screen.queryByTestId('app-home-no-agent')).not.toBeInTheDocument();

    // Both routes out are visible controls, not gestures: Sessions in the
    // header, and Browse on the surface.
    expect(screen.getByTestId('app-header-sessions')).toBeInTheDocument();
    expect(screen.getByTestId('app-home-browse-sessions')).toBeInTheDocument();

    // Workspace is the depth around a piece of work; there is none yet.
    expect(screen.queryByTestId('app-header-workspace')).not.toBeInTheDocument();
  });

  it('returns to the home, with its actions, when the Sessions layer is closed (#1082)', async () => {
    // The criterion is "closing Sessions cannot leave the user trapped on a
    // non-interactive message". It used to: `useMobileNav` opens the list at
    // rest, and dismissing it left the status line with no route back.
    dashboard.current = {
      ...dashboard.current,
      agents: [{ ...agent, status: 'online' }],
      sessions: [],
      filteredSessions: [],
    };
    mobileNav.isWide = false;
    renderShell();

    await userEvent.click(screen.getByTestId('app-header-sessions'));
    expect(screen.getByTestId('app-layer-sessions')).toBeInTheDocument();

    // Closed the way the App closes it — a leftward page from Sessions — since
    // there is no Back at the top level by design.
    const root = screen.getByTestId('app-layer-root');
    fireEvent.touchStart(root, { touches: [{ clientX: 300, clientY: 300 }] });
    fireEvent.touchMove(root, { touches: [{ clientX: 180, clientY: 300 }] });
    fireEvent.touchMove(root, { touches: [{ clientX: 40, clientY: 300 }] });
    fireEvent.touchEnd(root);

    await waitFor(() => {
      expect(screen.queryByTestId('app-layer-sessions')).not.toBeInTheDocument();
    });
    // Back on the home, and still able to act.
    expect(screen.getByTestId('app-home-new-session')).toBeEnabled();
    expect(screen.getByTestId('app-home-browse-sessions')).toBeInTheDocument();
  });

  it('disables the home action and says why when no Agent is online (#1082)', () => {
    dashboard.current = {
      ...dashboard.current,
      agents: [{ ...agent, status: 'offline' }],
      sessions: [],
      filteredSessions: [],
    };
    mobileNav.isWide = false;
    renderShell();

    // A disabled control with no explanation is the dead end one click earlier:
    // the user cannot tell whether to wait, retry, or add an Agent.
    expect(screen.getByTestId('app-home-new-session')).toBeDisabled();
    expect(screen.getByTestId('app-home-no-agent')).toHaveTextContent(
      'No online Agent available',
    );
    // The route to existing work is unaffected — it is not the thing that is
    // unavailable.
    expect(screen.getByTestId('app-home-browse-sessions')).toBeEnabled();
  });

  it('opens create dialog from sidebar header', async () => {
    dashboard.current = {
      ...dashboard.current,
      showCreateModal: true,
    };
    renderShell();
    expect(screen.getByTestId('create-session-dialog')).toBeInTheDocument();
  });

  it('opens kill dialog when setSessionToKill is triggered', () => {
    dashboard.current = {
      ...dashboard.current,
      sessionToKill: sess,
    };
    renderShell();
    expect(screen.getByTestId('kill-session-dialog')).toBeInTheDocument();
  });

  /**
   * The row's Kill action — now inside the `…` menu below `lg` (#1050 stage 2)
   * — has to reach the confirmation, not the kill. `setSessionToKill` is the
   * seam: typing the Session's name is what unlocks the destructive button, and
   * a row that killed directly would bypass it.
   *
   * The dashboard is mocked here, so the mock writes the field the real
   * `useDashboardModals` state owns and the Shell is re-rendered on the result
   * — the `sessionToKill !== null` that `ShellDialogs` turns into the dialog.
   * What this adds over `opens kill dialog` above is the half that test cannot
   * see: that the row routes to that state at all.
   */
  it('routes the row overflow Kill action to the kill confirmation', async () => {
    const setSessionToKill = vi.fn((killed: Session | null) => {
      dashboard.current = { ...dashboard.current, sessionToKill: killed };
    });
    dashboard.current = {
      ...dashboard.current,
      agents: [agent],
      sessions: [sess],
      filteredSessions: [sess],
      staleAgents: [],
      sessionToKill: null,
      setSessionToKill,
    };
    const view = renderShell();
    expect(screen.queryByTestId('kill-session-dialog')).not.toBeInTheDocument();

    await userEvent.click(
      screen.getByTestId(`session-actions-${sess.session_id}`),
    );
    const kill = await screen.findByTestId(
      `session-actions-kill-${sess.session_id}`,
    );
    await waitFor(() => {
      expect(kill).not.toHaveStyle({ pointerEvents: 'none' });
    });
    await userEvent.click(kill);

    expect(setSessionToKill).toHaveBeenCalledWith(sess);
    expect(dashboard.current.sessionToKill).toEqual(sess);

    view.unmount();
    renderShell();
    expect(screen.getByTestId('kill-session-dialog')).toBeInTheDocument();
  });

  it('disables create when no online agents', async () => {
    dashboard.current = {
      ...dashboard.current,
      agents: [{ ...agent, status: 'offline' }],
    };
    deepLink.sessionIdFromUrl = sess.session_id;
    renderShell();
    expect(screen.getByTestId('create-session')).toBeDisabled();
  });

  // Capsule V2 (#1347): removed test that opened Environment from disclosure menu.
  // Discoverable capabilities are no longer accessible from Workspace.

  it('renders without the global chrome bar', () => {
    renderShell();
    expect(screen.queryByTestId('shell-chrome')).not.toBeInTheDocument();
    expect(screen.queryByText('Nession')).not.toBeInTheDocument();
  });

  it('shows inline dashboard error banner', async () => {
    dashboard.current = {
      ...dashboard.current,
      error: 'load failed',
    };
    renderShell();
    expect(screen.getByTestId('shell-error')).toHaveTextContent('load failed');
    await userEvent.click(screen.getByRole('button', { name: 'Dismiss error' }));
    expect(dashboard.current.clearError).toHaveBeenCalledTimes(1);
  });

  it('opens attach dialog when a session is selected', async () => {
    deepLink.sessionIdFromUrl = sess.session_id;
    renderShell();
    await userEvent.click(screen.getByTestId('session-item-a1:fix'));
    expect(screen.getByTestId('attach-dialog')).toBeInTheDocument();
  });

  it('writes sessionIdAtom when attach is confirmed', async () => {
    deepLink.sessionIdFromUrl = sess.session_id;
    const { store } = renderShell();
    await userEvent.click(screen.getByTestId('session-item-a1:fix'));
    await userEvent.click(screen.getByTestId('attach-confirm'));
    await waitFor(() => {
      expect(store.get(sessionIdAtom)).toBe('a1:fix');
    });
  });

  it('routes the configure action to a configure-intent dialog whose Save persists without attaching', async () => {
    deepLink.sessionIdFromUrl = sess.session_id;
    const { store } = renderShell();
    await openSessionAction(sess.session_id, 'settings');
    expect(screen.getByTestId('attach-dialog')).toBeInTheDocument();
    expect(screen.getByTestId('attach-dialog-intent')).toHaveTextContent('configure');
    // The Save-equivalent confirm must route to the configure handler (persist
    // the profile, close the dialog) — never to attach.
    await userEvent.click(screen.getByTestId('attach-confirm'));
    expect(toast.success).toHaveBeenCalledTimes(1);
    expect(toast.success).toHaveBeenCalledWith('Attach settings saved — applies to the next attach');
    expect(store.get(sessionIdAtom)).toBe('');
    expect(screen.queryByTestId('attach-dialog')).not.toBeInTheDocument();
    await waitFor(() => {
      expect(localStorage.getItem('nession_session_attach_profiles')).toContain(sess.session_id);
    });
  });

  it('shows restoring copy while deep link attach is in progress', () => {
    deepLink.isRestoringDeepLink = true;
    renderShell('/terminal/a1%3Afix');
    expect(screen.getByText(/Restoring terminal session/i)).toBeInTheDocument();
    expect(screen.queryByTestId('session-item-a1:fix')).not.toBeInTheDocument();
  });

  it('calls openDetail when a session is selected', async () => {
    deepLink.sessionIdFromUrl = sess.session_id;
    renderShell();
    await userEvent.click(screen.getByTestId('session-item-a1:fix'));
    expect(mobileNav.openDetail).toHaveBeenCalled();
  });

  // The Web back-to-list control is gone with the header (#748). Web never
  // needed one: at wide the sidebar is a column, and below `lg` a selected
  // Session hands off to the App's layer composition, which carries its own nav.

  it('mounts the App layer composition on mobile, before and after selecting (no XOR back)', async () => {
    mobileNav.isWide = false;
    mobileNav.showList = true;
    mobileNav.showDetail = false;
    renderShell();
    // Present from the start since #1082 — the composition is the experience,
    // not a reward for having selected something. Selecting then swaps what the
    // Terminal layer holds (the home for the session's terminal) without
    // remounting the composition around it.
    expect(screen.getByTestId('app-layer-root')).toBeInTheDocument();
    expect(screen.getByTestId('app-home')).toBeInTheDocument();

    // The rows live in the Sessions layer, which is closed at rest. That is the
    // journey now: the header's affordance opens it, exactly as a user without
    // a Session reaches their existing work.
    await userEvent.click(screen.getByTestId('app-header-sessions'));
    await userEvent.click(await screen.findByTestId('session-item-a1:fix'));

    expect(screen.getByTestId('app-layer-root')).toBeInTheDocument();
    // The Terminal layer now holds the Session's terminal instead of the home.
    expect(screen.queryByTestId('app-home')).not.toBeInTheDocument();
    expect(screen.queryByTestId('back-to-list')).not.toBeInTheDocument();
  });

  it('makes the created Session current from the id the dialog returned (#1082, #1430)', async () => {
    const inserted: Session[] = [];
    dashboard.current = {
      ...dashboard.current,
      agents: [{ ...agent, status: 'online' }],
      sessions: [],
      filteredSessions: [],
      showCreateModal: true,
      // Faithful to the real `useSessionData.insertSession`: the ACK's row
      // enters the projection immediately (#1430). The list refresh beside it
      // is what reconciles with the server's own.
      insertSession: vi.fn((session: Session) => {
        inserted.push(session);
        dashboard.current = {
          ...dashboard.current,
          sessions: [session],
          filteredSessions: [session],
        };
      }),
      handleSessionCreated: vi.fn(),
    };
    mobileNav.isWide = false;
    renderShell();
    expect(screen.getByTestId('app-home')).toBeInTheDocument();

    await userEvent.click(screen.getByTestId('create-session-submit'));

    // Creation is an entry into the work, not a refresh that leaves the user on
    // the same empty home: the dialog's own id becomes current in the same
    // tick and the ordinary selection path runs — attach, detail, Terminal
    // root. Since #1430 that no longer waits for the refresh beside it.
    expect(inserted.map((s) => s.session_id)).toEqual(['a1:created']);
    expect(mobileNav.openDetail).toHaveBeenCalled();
    expect(screen.queryByTestId('app-home')).not.toBeInTheDocument();
  });

  it('selects the created id before any list carries it, never a same-named row (#1082, #1430)', async () => {
    const impostor: Session = {
      session_id: 'a1:other',
      agent_id: 'a1',
      session_name: 'Fresh work',
      status: 'active',
      window_count: 1,
      attached_clients: 0,
      last_activity: new Date().toISOString(),
    };
    const inserted: Session[] = [];
    dashboard.current = {
      ...dashboard.current,
      agents: [{ ...agent, status: 'online' }],
      sessions: [impostor],
      filteredSessions: [impostor],
      showCreateModal: true,
      // Recorded, not inserted: the list still lacks the created id, which is
      // exactly the state #1430 decided must not gate selection.
      insertSession: vi.fn((session: Session) => { inserted.push(session); }),
      handleSessionCreated: vi.fn(),
    };
    mobileNav.isWide = false;
    renderShell();

    await userEvent.click(screen.getByTestId('create-session-submit'));

    // #1430: the ACK is authoritative, so selection starts immediately rather
    // than waiting for the projection to echo the id. #1082's condition still
    // holds — the row that became current is the created *id*, never the
    // same-named row the list happens to carry.
    expect(inserted.map((s) => s.session_id)).toEqual(['a1:created']);
    expect(mobileNav.openDetail).toHaveBeenCalled();
    await waitFor(() => {
      expect(screen.getByTestId('attach-dialog-session')).toHaveTextContent('a1:created');
    });
    expect(screen.getByTestId('attach-dialog-session')).not.toHaveTextContent('a1:other');
  });

  it('does not mount the App layer composition on desktop after selecting a session', async () => {
    mobileNav.isWide = true;
    mobileNav.showList = true;
    mobileNav.showDetail = true;
    deepLink.sessionIdFromUrl = sess.session_id;
    renderShell();
    await userEvent.click(screen.getByTestId('session-item-a1:fix'));
    expect(screen.queryByTestId('app-layer-root')).not.toBeInTheDocument();
  });

  it('wires create, session refresh, agent refresh, and disconnected retry callbacks', async () => {
    const user = userEvent.setup();
    const onRetry = vi.fn();
    dashboard.current = {
      ...dashboard.current,
      agents: [{ ...agent, status: 'online' }],
      sessions: [sess],
      filteredSessions: [sess],
    };
    const store = createStore();
    render(
      <Provider store={store}>
        <MemoryRouter initialEntries={['/']}>
          <Shell connectionStatus="disconnected" onRetry={onRetry} />
        </MemoryRouter>
      </Provider>,
    );

    await user.click(screen.getByTestId('create-session'));
    expect(dashboard.current.setShowCreateModal).toHaveBeenCalledWith(true);

    await user.click(screen.getByRole('button', { name: 'Filters' }));
    await user.click(await screen.findByRole('button', { name: 'Refresh sessions' }));
    expect(dashboard.current.refreshSessions).toHaveBeenCalledTimes(1);

    await user.click(screen.getByTestId('sidebar-agents-actions'));
    const refreshAgents = await screen.findByRole('menuitem', { name: 'Refresh agents' });
    await waitFor(() => expect(refreshAgents).not.toHaveStyle({ pointerEvents: 'none' }));
    await user.click(refreshAgents);
    expect(dashboard.current.refreshAgents).toHaveBeenCalledTimes(1);

    expect(screen.getByText('Connection unavailable')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(onRetry).toHaveBeenCalledTimes(1);
  });

  it('opens Session details dialog in view and edit modes from the row menu', async () => {
    deepLink.sessionIdFromUrl = sess.session_id;
    renderShell();

    await openSessionAction(sess.session_id, 'details');
    expect(await screen.findByTestId('session-details-dialog')).toBeInTheDocument();
    await userEvent.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByTestId('session-details-dialog')).not.toBeInTheDocument();
    });

    await openSessionAction(sess.session_id, 'edit');
    expect(await screen.findByTestId('session-details-dialog')).toBeInTheDocument();
  });
});
