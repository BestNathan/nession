import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { SessionItem } from '@/product/session/patterns/SessionItem';
import type { DomainState } from '@/product/session/model/domainState';
import type { Session } from '@/types';

// Recency is rendered from `Date.now()` during render, so the fixture must not
// be "now": tests that compare two renders of the same Session would otherwise
// land on opposite sides of the one-second `刚刚` boundary under CI scheduling
// (#4837). These are fixed product strings — `formatRelativeTime` has no
// Intl/locale branch — so the assertions below are locale- and
// timezone-independent rather than depending on the host locale.
const RECENCY_INSTANT = new Date('2026-09-01T09:00:00.000Z');

const session: Session = {
  session_id: 'a1:fix',
  agent_id: 'a1',
  session_name: 'Fix terminal reconnect',
  status: 'active',
  window_count: 1,
  attached_clients: 0,
  last_activity: RECENCY_INSTANT.toISOString(),
};

const domain: DomainState = {
  agent: { channel: 'online', copy: null },
  session: { channel: 'active', copy: null },
  attachment: { channel: 'detached', copy: null },
};

describe('SessionItem', () => {
  it('selects the session when the row is clicked', async () => {
    const onSelect = vi.fn();
    render(
      <SessionItem
        session={session}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={onSelect}
      />,
    );
    await userEvent.click(screen.getByTestId('session-item-a1:fix'));
    expect(onSelect).toHaveBeenCalledWith(session);
  });

  /**
   * #1050 stage 4 — one line, three slots, two families.
   *
   * jsdom applies no stylesheet, so what is assertable here is the class
   * composition that decides the family. What it resolves to in a browser is
   * measured on the fixture (`just design-check browser` renders the App row at
   * 390×844), because a computed font is not something this environment has.
   */
  describe('typography roles', () => {
    function renderWith(
      overrides: Partial<Session> = {},
      overridesDomain?: DomainState,
      props: { showRecency?: boolean } = {},
    ) {
      return render(
        <SessionItem
          session={{ ...session, ...overrides }}
          domain={overridesDomain ?? domain}
          agentLabel="devbox-01"
          selected={false}
          onSelect={vi.fn()}
          {...props}
        />,
      );
    }

    it('sets only the workload hint in mono', () => {
      renderWith({ foreground_command: 'claude' });
      const meta = screen.getByTestId('session-item-meta');
      const workload = screen.getByTestId('session-item-workload');

      // The foreground command is the line's one technical string.
      expect(workload).toHaveTextContent('claude');
      expect(workload.className).toMatch(/font-mono/);

      // The line that carries it does not, and neither do the two slots beside
      // it: the node's name and the recency are the Metadata role's own members
      // ("Agent/location, recency"), so the split is a family change and not a
      // re-styling of the line. `textContent` is unchanged by it — the row is
      // still one line reading `{workload} · {agent} · {recency}`.
      expect(meta.className).not.toMatch(/font-mono/);
      expect(meta).toHaveTextContent(/^claude · devbox-01 · /);
    });

    it('keeps the hint slot mono when the command is unreported', () => {
      // `unknown` is the workload slot's documented value
      // (`session-item.md`), not a word about the row — so the family must not
      // flip with the data, or the least informative row would be the one that
      // stops looking like a workload.
      renderWith();
      const workload = screen.getByTestId('session-item-workload');
      expect(workload).toHaveTextContent('unknown');
      expect(workload.className).toMatch(/font-mono/);
      expect(screen.getByTestId('session-item-meta')).toHaveTextContent(
        /^unknown · devbox-01 · /,
      );
    });

    it('drops the recency slot whole when asked, separator included', () => {
      // #1083: a time-grouped list states time once, in the group label. The
      // separator has to go with the slot — leaving it would read
      // `claude · devbox-01 · ` and still look like the three-slot line the
      // Web canary above pins.
      renderWith({ foreground_command: 'claude' }, domain, { showRecency: false });

      const meta = screen.getByTestId('session-item-meta');
      expect(meta).toHaveTextContent(/^claude · devbox-01$/);
      expect(meta.textContent).not.toMatch(/ago|刚刚/);
      // Still one line, still the same testid: the row's identity is unchanged.
      expect(screen.getByTestId('session-item-workload')).toHaveTextContent('claude');
    });

    it('keeps the recency slot by default, so Web cannot move silently', () => {
      // The default is the shipped three-slot line. Asserted here rather than
      // assumed, because `showRecency` is what the App's grouping flips and a
      // default that drifted would change Web's rows with it.
      renderWith({ foreground_command: 'claude' });

      expect(screen.getByTestId('session-item-meta')).toHaveTextContent(
        /^claude · devbox-01 · /,
      );
    });

    it('sets the degraded agent copy in the product face', () => {
      renderWith({}, {
        ...domain,
        agent: { channel: 'offline', copy: 'Agent offline' },
      });
      const copy = screen.getByText('Agent offline');
      // Continuity state about infrastructure — not a command, an ID or a path.
      expect(copy.className).not.toMatch(/font-mono/);
      // Typography is not what changes when the state does; colour is.
      expect(copy.className).toMatch(/text-agent-offline/);
    });
  });

  it('uses design tokens for row spacing', () => {
    render(
      <SessionItem
        session={session}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
      />,
    );
    const row = screen.getByTestId('session-item-row');
    expect(row.className).toMatch(/shell-space|var\(--nession-shell-space/);
  });
});

/**
 * The sub-`lg` presentation (#1050 stage 2).
 *
 * jsdom applies neither media query nor group-hover, so "which presentation is
 * on screen" is asserted the way the rest of this file asserts reveal: by the
 * class composition that decides it. Whether the two sets are in fact disjoint
 * — exactly one reachable at any width — is a browser property; the class
 * assertions below pin the breakpoint prefix that makes it so, and
 * `ui-contract-matrix.spec.ts` measures the App row.
 */
describe('SessionItem row actions overflow', () => {
  function renderRow({
    selected = false,
    onConfigure,
    onKill,
    onViewDetails,
    onEditDetails,
  }: {
    selected?: boolean;
    onConfigure?: (session: Session) => void;
    onKill?: (session: Session) => void;
    onViewDetails?: (session: Session) => void;
    onEditDetails?: (session: Session) => void;
  } = {}) {
    return render(
      <SessionItem
        session={session}
        domain={domain}
        agentLabel="devbox-01"
        selected={selected}
        onSelect={vi.fn()}
        onConfigure={onConfigure}
        onKill={onKill}
        onViewDetails={onViewDetails}
        onEditDetails={onEditDetails}
      />,
    );
  }

  /**
   * Open the trigger and return once the popup is interactive — not merely
   * mounted. Base UI keeps one popup node across open/close and holds it inert
   * (`pointer-events: none`) until the open transition settles, so a click
   * issued the moment an item appears can land on a menu still animating in.
   * Same wait as `Shell.test.tsx`'s disclosure helper.
   */
  async function openActions() {
    await userEvent.click(
      screen.getByTestId(`session-actions-${session.session_id}`),
    );
    const menu = await screen.findByRole('menu');
    await waitFor(() => {
      expect(menu).not.toHaveStyle({ pointerEvents: 'none' });
    });
  }

  it('renders no trigger when neither action is available', () => {
    renderRow();
    expect(
      screen.queryByTestId(`session-actions-${session.session_id}`),
    ).toBeNull();
  });

  it('describes the trigger with the session it acts on', () => {
    renderRow({ onKill: vi.fn() });
    expect(
      screen.getByTestId(`session-actions-${session.session_id}`),
    ).toHaveAccessibleName(`Session actions for ${session.session_name}`);
  });

  it('sizes the trigger from the experience control band, not a literal', () => {
    renderRow({ onKill: vi.fn() });
    const trigger = screen.getByTestId(`session-actions-${session.session_id}`);
    // `--nession-control-md` is the row's own band: 32px under the Web shell, 44px
    // inside the App, whose value is `experience.app.touchTarget.min`. A
    // literal here would be right in one experience and a sub-floor tap target
    // in the other.
    expect(trigger.className).toMatch(/var\(--nession-control-md\)/);
    expect(trigger.className).not.toMatch(/(^|\s)size-\d/);
  });

  it('reveals the one trigger on hover/focus at lg and holds it while selected', () => {
    const { rerender } = renderRow({ onConfigure: vi.fn(), onKill: vi.fn() });
    const trigger = screen.getByTestId(`session-actions-${session.session_id}`);
    expect(trigger.className).toMatch(/lg:opacity-0/);
    expect(trigger.className).toMatch(/lg:pointer-events-none/);
    expect(trigger.className).toMatch(/lg:group-hover:opacity-100/);
    expect(trigger.className).toMatch(/lg:group-hover:pointer-events-auto/);
    expect(trigger.className).toMatch(/lg:group-focus-within:opacity-100/);

    rerender(
      <SessionItem
        session={session}
        domain={domain}
        agentLabel="devbox-01"
        selected
        onSelect={vi.fn()}
        onConfigure={vi.fn()}
        onKill={vi.fn()}
      />,
    );
    const selectedTrigger = screen.getByTestId(`session-actions-${session.session_id}`);
    expect(selectedTrigger.className).toMatch(/lg:opacity-100/);
    expect(selectedTrigger.className).not.toMatch(/lg:opacity-0/);
  });

  it('exposes details, edit, attach settings and a separated destructive kill', async () => {
    const onSelect = vi.fn();
    const onViewDetails = vi.fn();
    const onEditDetails = vi.fn();
    render(
      <SessionItem
        session={session}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={onSelect}
        onViewDetails={onViewDetails}
        onEditDetails={onEditDetails}
        onConfigure={vi.fn()}
        onKill={vi.fn()}
      />,
    );
    await openActions();

    const menu = screen.getByRole('menu');
    expect(within(menu).getAllByRole('menuitem').map((item) => item.textContent)).toEqual([
      'Session details',
      'Edit details',
      'Attach settings',
      'Kill session',
    ]);
    expect(within(menu).getByRole('separator')).toBeInTheDocument();
    expect(within(menu).getByTestId(`session-actions-kill-${session.session_id}`)).toHaveAttribute(
      'data-variant',
      'destructive',
    );

    await userEvent.click(screen.getByTestId(`session-actions-details-${session.session_id}`));
    expect(onViewDetails).toHaveBeenCalledWith(session);
    expect(onSelect).not.toHaveBeenCalled();

    await openActions();
    await userEvent.click(screen.getByTestId(`session-actions-edit-${session.session_id}`));
    expect(onEditDetails).toHaveBeenCalledWith(session);
    expect(onSelect).not.toHaveBeenCalled();
  });

  it('keeps a 44px overflow target below lg for narrow Web', () => {
    renderRow({ onViewDetails: vi.fn(), onEditDetails: vi.fn(), onConfigure: vi.fn(), onKill: vi.fn() });
    const trigger = screen.getByTestId(`session-actions-${session.session_id}`);
    // Below lg the target is the canonical 44px touch target in both
    // experiences. The design vocabulary forbids the old raw `size-11`.
    expect(trigger.className).toContain(
      'max-lg:size-[length:var(--nession-projects-actions-touch-size)]',
    );
  });

  it('opens attach settings without selecting the row', async () => {
    const onSelect = vi.fn();
    const onConfigure = vi.fn();
    render(
      <SessionItem
        session={session}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={onSelect}
        onConfigure={onConfigure}
      />,
    );
    await openActions();
    await userEvent.click(
      await screen.findByTestId(`session-actions-settings-${session.session_id}`),
    );
    expect(onConfigure).toHaveBeenCalledWith(session);
    expect(onSelect).not.toHaveBeenCalled();
  });

  it('routes Kill to onKill without selecting the row', async () => {
    const onSelect = vi.fn();
    const onKill = vi.fn();
    render(
      <SessionItem
        session={session}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={onSelect}
        onKill={onKill}
      />,
    );
    await openActions();
    await userEvent.click(
      await screen.findByTestId(`session-actions-kill-${session.session_id}`),
    );
    expect(onKill).toHaveBeenCalledWith(session);
    expect(onSelect).not.toHaveBeenCalled();
  });

  it('dismisses on scroll of the list that owns the row, not a foreign list', async () => {
    render(
      <div>
        {/* A different experience's scroll owner: it must not dismiss this row. */}
        <div data-testid="foreign-viewport" data-slot="scroll-area-viewport" />
        <div data-testid="app-sessions-list">
          <div data-testid="app-viewport" data-slot="scroll-area-viewport">
            <SessionItem
              session={session}
              domain={domain}
              agentLabel="devbox-01"
              selected={false}
              onSelect={vi.fn()}
              onKill={vi.fn()}
            />
          </div>
        </div>
      </div>,
    );
    await openActions();
    expect(await screen.findByRole('menu')).toBeInTheDocument();

    fireEvent.scroll(screen.getByTestId('foreign-viewport'));
    expect(screen.getByRole('menu')).toBeInTheDocument();

    fireEvent.scroll(screen.getByTestId('app-viewport'));
    await waitFor(() => {
      expect(screen.queryByRole('menu')).not.toBeInTheDocument();
    });
  });

  it('opens from the keyboard and activates an item with it', async () => {
    const onKill = vi.fn();
    renderRow({ onKill });
    const trigger = screen.getByTestId(`session-actions-${session.session_id}`);
    trigger.focus();
    expect(document.activeElement).toBe(trigger);

    await userEvent.keyboard('{Enter}');
    const kill = await screen.findByRole('menuitem', { name: 'Kill session' });
    await waitFor(() => {
      expect(kill).not.toHaveStyle({ pointerEvents: 'none' });
    });
    // Opening moves focus into the popup; Enter on the focused item activates
    // it. Keyboard reachability is the reason `…` was preferred over the swipe
    // and long-press disclosures `session-item.md` also allows.
    //
    // Awaited, not asserted once: Base UI moves focus on the open transition
    // rather than in the key handler, so a bare `toHaveFocus()` here reads the
    // state a frame too early and fails about a third of the time. The item
    // still has to end up focused — this is the claim, not a retry of a
    // different one.
    await waitFor(() => {
      expect(kill).toHaveFocus();
    });
    await userEvent.keyboard('{Enter}');
    expect(onKill).toHaveBeenCalledWith(session);
  });
});

describe('Session Activity (#3804)', () => {
  function renderActivity(
    activity: Session['activity'],
    agent: DomainState['agent'] = domain.agent,
  ) {
    return render(
      <SessionItem
        session={{ ...session, activity }}
        domain={{ ...domain, agent }}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
      />,
    );
  }

  const level = (
    state: 'working' | 'idle' | 'unknown',
    attention: 'input_required' | null = null,
  ) => ({ state, attention, capability_id: 'shell', observed_at_ms: 1_700_000_000_000 });

  // `formatRelativeTime` reads `Date.now()` while rendering. Pin it to the
  // fixture instant so every render in this block sees the same just-now value,
  // then restore real timers so no clock state leaks into sibling suites.
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['Date'] });
    vi.setSystemTime(RECENCY_INSTANT);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('renders working, idle and unknown through one fixed-size slot', () => {
    const { rerender } = renderActivity(level('working'));
    expect(screen.getByTestId('session-item-row')).toHaveAttribute(
      'data-activity',
      'working',
    );
    expect(screen.getByTestId('session-item-activity')).toHaveAttribute(
      'data-activity',
      'working',
    );
    expect(screen.getByTestId('session-item-a1:fix')).toHaveAccessibleName(
      /Activity: Working/,
    );

    rerender(
      <SessionItem
        session={{ ...session, activity: level('idle') }}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
      />,
    );
    expect(screen.getByTestId('session-item-row')).toHaveAttribute('data-activity', 'idle');
    expect(screen.getByTestId('session-item-a1:fix')).toHaveAccessibleName(
      /Activity: Idle/,
    );

    rerender(
      <SessionItem
        session={{ ...session, activity: undefined }}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
      />,
    );
    expect(screen.getByTestId('session-item-row')).toHaveAttribute(
      'data-activity',
      'unknown',
    );
    expect(screen.getByTestId('session-item-a1:fix')).toHaveAccessibleName(
      /Activity: Unknown/,
    );
  });

  it('adds needs-input beside a working level rather than replacing it', () => {
    renderActivity(level('working', 'input_required'));

    const row = screen.getByTestId('session-item-row');
    expect(row).toHaveAttribute('data-activity', 'working');
    expect(row).toHaveAttribute('data-attention', 'input_required');
    expect(screen.getByTestId('session-item-attention')).toHaveTextContent('Needs input');
    expect(screen.getByTestId('session-item-a1:fix')).toHaveAccessibleName(
      /Activity: Working — needs user input/,
    );
  });

  it('states unknown for an offline or stale Agent instead of the last level', () => {
    const { rerender } = renderActivity(level('working'), {
      channel: 'offline',
      copy: 'Agent offline',
    });
    expect(screen.getByTestId('session-item-row')).toHaveAttribute(
      'data-activity',
      'unknown',
    );
    expect(screen.getByTestId('session-item-a1:fix')).toHaveAccessibleName(
      /Activity: Unknown — Agent unreachable/,
    );
    expect(screen.getByText('Agent offline')).toBeInTheDocument();

    rerender(
      <SessionItem
        session={{ ...session, activity: level('working') }}
        domain={{ ...domain, agent: { channel: 'error', copy: 'Agent did not respond' } }}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
      />,
    );
    expect(screen.getByTestId('session-item-row')).toHaveAttribute(
      'data-activity',
      'unknown',
    );
    expect(screen.getByText('Agent did not respond')).toBeInTheDocument();
  });

  it('does not use Activity as recency and does not surface attention when stale', () => {
    const { rerender } = renderActivity(level('idle'));
    const meta = screen.getByTestId('session-item-meta').textContent;
    // Assert the intended just-now value itself, not merely "unchanged": the
    // recency comes from the Session, and the controlled clock makes the
    // expected string exact.
    expect(meta).toBe('unknown · devbox-01 · 刚刚');

    rerender(
      <SessionItem
        session={{ ...session, activity: level('working', 'input_required') }}
        domain={{ ...domain, agent: { channel: 'offline', copy: 'Agent offline' } }}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
      />,
    );

    expect(screen.getByTestId('session-item-meta').textContent).toBe(meta);
    expect(screen.queryByTestId('session-item-attention')).not.toBeInTheDocument();
  });

  it('renders unified canonical projection for fenced AGY, idle, completed, failed, and waiting (#5807)', () => {
    const fencedAgy: Session = {
      ...session,
      instance_id: 'inst-1',
      foreground_command: 'agy',
      activity: {
        state: 'working',
        attention: null,
        capability_id: 'shell',
        observed_at_ms: 1000,
      },
      coding_agent_binding: {
        provider_id: 'agy',
        binding_state: 'unbound',
        activity: 'unknown',
        waiting_reason: null,
        binding_reason: 'shared_server_hook_crosstalk_fenced',
        control_mode: 'observation_only',
        freshness: 'current',
        updated_at_ms: 1000,
      },
    };

    const { rerender } = render(
      <SessionItem
        session={fencedAgy}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
        executionProjection={{
          agent_id: fencedAgy.agent_id,
          session_id: fencedAgy.session_id,
          instance_id: 'inst-1',
          execution: 'running',
          provider_id: 'shell',
          provenance: 'observed',
          updated_at_ms: 1000,
          last_meaningful_at_ms: 1000,
        }}
      />,
    );
    expect(screen.getByTestId('session-item-row')).toHaveAttribute('data-activity', 'unknown');
    expect(screen.getByTestId('session-item-activity').innerHTML).not.toMatch(/animate-spin/);

    rerender(
      <SessionItem
        session={fencedAgy}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
        executionProjection={{
          agent_id: fencedAgy.agent_id,
          session_id: fencedAgy.session_id,
          instance_id: 'inst-1',
          execution: 'running',
          provider_id: 'agy',
          provenance: 'native',
          updated_at_ms: 2000,
          last_meaningful_at_ms: 2000,
        }}
      />,
    );
    expect(screen.getByTestId('session-item-row')).toHaveAttribute('data-activity', 'working');
    expect(screen.getByTestId('session-item-activity').innerHTML).toMatch(/animate-spin/);

    rerender(
      <SessionItem
        session={fencedAgy}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
        executionProjection={{
          agent_id: fencedAgy.agent_id,
          session_id: fencedAgy.session_id,
          instance_id: 'inst-1',
          execution: 'failed',
          provider_id: 'agy',
          provenance: 'native',
          updated_at_ms: 3000,
          last_meaningful_at_ms: 3000,
        }}
      />,
    );
    expect(screen.getByTestId('session-item-row')).toHaveAttribute('data-activity', 'failed');
    expect(screen.getByTestId('session-item-activity').innerHTML).not.toMatch(/animate-spin/);

    rerender(
      <SessionItem
        session={fencedAgy}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
        executionProjection={{
          agent_id: fencedAgy.agent_id,
          session_id: fencedAgy.session_id,
          instance_id: 'inst-1',
          execution: 'completed',
          provider_id: 'agy',
          provenance: 'native',
          updated_at_ms: 4000,
          last_meaningful_at_ms: 4000,
        }}
      />,
    );
    expect(screen.getByTestId('session-item-row')).toHaveAttribute('data-activity', 'idle');
    expect(screen.getByTestId('session-item-activity').innerHTML).not.toMatch(/animate-spin/);

    rerender(
      <SessionItem
        session={fencedAgy}
        domain={domain}
        agentLabel="devbox-01"
        selected={false}
        onSelect={vi.fn()}
        hasOpenAttention
      />,
    );
    expect(screen.getByTestId('session-item-row')).toHaveAttribute(
      'data-attention',
      'input_required',
    );
    expect(screen.getByTestId('session-item-activity').innerHTML).not.toMatch(/animate-spin/);
  });
});
