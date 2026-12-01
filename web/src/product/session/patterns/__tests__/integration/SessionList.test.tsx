import { describe, it, expect, vi } from 'vitest';
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { SessionList } from '@/product/session/patterns/SessionList';
import type { Agent, Session } from '@/types';

async function openSessionAction(
  id: string,
  action: 'settings' | 'kill',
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
  foreground_command: 'claude',
  last_activity: new Date().toISOString(),
};

describe('SessionList', () => {
  it('shows empty copy about Sessions', () => {
    render(
      <SessionList
        sessions={[]} agents={[]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" attachInFlightId={null} attachFailedId={null}
        onSelect={vi.fn()}
      />,
    );
    expect(screen.getByText(/No sessions/i)).toBeInTheDocument();
  });

  it('shows search miss copy when filtered list is empty', () => {
    render(
      <SessionList
        sessions={[]} agents={[]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" attachInFlightId={null} attachFailedId={null}
        isSearchActive onSelect={vi.fn()}
      />,
    );
    expect(screen.getByText(/No sessions match your search/i)).toBeInTheDocument();
  });

  it('lists a session while Agent is offline with Agent copy, not Session offline', async () => {
    const onSelect = vi.fn();
    render(
      <SessionList
        sessions={[sess]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" attachInFlightId={null} attachFailedId={null}
        onSelect={onSelect}
      />,
    );
    expect(screen.getByText('Fix terminal reconnect')).toBeInTheDocument();
    // The workload hint is the Session's own foreground command, not a literal
    // this row supplies (session-item.md §Workload semantics).
    expect(screen.getByTestId('session-item-meta')).toHaveTextContent(/claude/);
    expect(screen.getByTestId('session-item-meta')).not.toHaveTextContent(/shell/);
    expect(screen.getByText(/devbox-01/)).toBeInTheDocument();
    expect(screen.getByText(/Agent offline/)).toBeInTheDocument();
    expect(screen.queryByText(/Session offline/i)).not.toBeInTheDocument();
    await userEvent.click(screen.getByTestId('session-item-a1:fix'));
    expect(onSelect).toHaveBeenCalledWith(sess);
  });

  it('says unknown for a Session with no reported foreground command', () => {
    const withoutCommand: Session = { ...sess, foreground_command: undefined };
    render(
      <SessionList
        sessions={[withoutCommand]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" attachInFlightId={null} attachFailedId={null}
        onSelect={vi.fn()}
      />,
    );
    // Not `shell`: an unreported command means the row does not know, and
    // guessing the most common value is how the literal got there.
    expect(screen.getByTestId('session-item-meta')).toHaveTextContent(/^unknown/);
  });

  it('forwards onConfigure to the row', async () => {
    const onConfigure = vi.fn();
    render(
      <SessionList
        sessions={[sess]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()} onConfigure={onConfigure}
      />,
    );
    await openSessionAction(sess.session_id, 'settings');
    expect(onConfigure).toHaveBeenCalledWith(sess);
  });

  it('renders a caller-supplied header above its own rows (#1083)', () => {
    const other: Session = { ...sess, session_id: 'a1:other', session_name: 'Other' };
    render(
      <SessionList
        sessions={[sess, other]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()}
        groups={[
          {
            key: 'today',
            header: <h2 data-testid="group">Today</h2>,
            sessions: [sess],
          },
          {
            key: 'older',
            header: <h2 data-testid="group">Older</h2>,
            sessions: [other],
          },
        ]}
      />,
    );

    // Header-then-rows, in the caller's order, in one list.
    const headings = screen.getAllByTestId('group').map((el) => el.textContent);
    expect(headings).toEqual(['Today', 'Older']);
    const order = screen
      .getAllByTestId(/^session-item-row$/)
      .map((row) => row.textContent);
    expect(order[0]).toContain('Fix terminal reconnect');
    expect(order[1]).toContain('Other');
  });

  it('renders a footer after the rows, and none by default (#1083)', () => {
    // The App's Agents entry rides here — "below history" as literally DOM
    // order inside the scroll area, so an expanded disclosure is the
    // container's problem rather than a second region competing for height.
    const withFooter = render(
      <SessionList
        sessions={[sess]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()}
        footer={<div data-testid="sl-footer">Agents</div>}
      />,
    );
    const row = screen.getByTestId('session-item-row');
    const footer = screen.getByTestId('sl-footer');
    expect(row.compareDocumentPosition(footer) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    withFooter.unmount();

    // Absent is the default, and it is what keeps Web's DOM unchanged.
    render(
      <SessionList
        sessions={[sess]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()}
      />,
    );
    expect(screen.queryByTestId('sl-footer')).not.toBeInTheDocument();
  });

  it('renders a caller-supplied empty state, and its own by default (#1083)', () => {
    // The App's empty state offers the creation action, so it is passed whole
    // rather than as copy: threading `onCreate` down here would make this shared
    // pattern know about creation. Web passes nothing.
    const withEmpty = render(
      <SessionList
        sessions={[]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()}
        emptyState={<div data-testid="custom-empty">Start a session</div>}
      />,
    );
    expect(screen.getByTestId('custom-empty')).toBeInTheDocument();
    expect(screen.queryByText(/No sessions yet/i)).not.toBeInTheDocument();
    withEmpty.unmount();

    render(
      <SessionList
        sessions={[]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()}
      />,
    );
    expect(screen.getByText(/No sessions yet/i)).toBeInTheDocument();
  });

  it('renders a caller-supplied search miss, and its own by default (#1083)', () => {
    const withMiss = render(
      <SessionList
        sessions={[]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()} isSearchActive
        searchMissState={<div data-testid="custom-miss">No sessions match "x"</div>}
      />,
    );
    expect(screen.getByTestId('custom-miss')).toBeInTheDocument();
    expect(screen.queryByText(/No sessions match your search/i)).not.toBeInTheDocument();
    withMiss.unmount();

    render(
      <SessionList
        sessions={[]} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()} isSearchActive
      />,
    );
    expect(screen.getByText(/No sessions match your search/i)).toBeInTheDocument();
  });

  it('forwards showRowRecency to every row, defaulting to the three-slot line', () => {
    const two = [sess, { ...sess, session_id: 'a1:two' }];
    const without = render(
      <SessionList
        sessions={two} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()} showRowRecency={false}
      />,
    );
    for (const meta of screen.getAllByTestId('session-item-meta')) {
      expect(meta.textContent).toMatch(/^claude · /);
      expect(meta.textContent).not.toMatch(/ago|刚刚/);
    }
    without.unmount();

    render(
      <SessionList
        sessions={two} agents={[agent]} staleAgentIds={[]} selectedId={null}
        clientSessionId="" onSelect={vi.fn()}
      />,
    );
    for (const meta of screen.getAllByTestId('session-item-meta')) {
      expect(meta.textContent).toMatch(/^claude · .+ · /);
    }
  });
});

describe('SessionList relationship mode (#4729)', () => {
  const parentInstance = '11111111-1111-4111-8111-111111111111';
  const childInstance = '22222222-2222-4222-8222-222222222222';
  const parent: Session = {
    ...sess,
    session_id: 'a1:parent',
    session_name: 'parent',
    instance_id: parentInstance,
  };
  const child: Session = {
    ...sess,
    session_id: 'a1:child',
    session_name: 'child',
    instance_id: childInstance,
    parent: { session_id: 'a1:parent', instance_id: parentInstance },
  };

  function renderList(
    sessions: Session[],
    props: {
      relationshipMode?: boolean;
      expanded?: string[];
      isSearchActive?: boolean;
      onToggle?: (id: string) => void;
    } = {},
  ) {
    return render(
      <SessionList
        sessions={sessions}
        agents={[agent]}
        staleAgentIds={[]}
        selectedId={null}
        clientSessionId=""
        onSelect={vi.fn()}
        relationshipMode={props.relationshipMode}
        expandedSessionIds={props.expanded}
        onToggleSessionExpanded={props.onToggle}
        isSearchActive={props.isSearchActive}
      />,
    );
  }

  it('shows one quiet association line only in the flat view', () => {
    renderList([parent, child]);
    const hint = screen.getByTestId('session-item-parent');
    expect(hint).toHaveTextContent('Started from parent');
    expect(hint).not.toHaveAttribute('data-unavailable');
    expect(screen.getByTestId('session-item-a1:child')).toBeInTheDocument();
    expect(screen.queryByTestId('session-item-expander-a1:parent')).toBeNull();
  });

  it('groups by the exact parent and collapses its descendants', async () => {
    const onToggle = vi.fn();
    const { rerender } = renderList([parent, child], {
      relationshipMode: true,
      expanded: [],
      onToggle,
    });
    expect(screen.queryByTestId('session-item-a1:child')).toBeNull();
    expect(
      screen.getByTestId('session-item-expander-a1:parent'),
    ).toHaveAttribute('aria-expanded', 'false');
    await userEvent.click(screen.getByTestId('session-item-expander-a1:parent'));
    expect(onToggle).toHaveBeenCalledWith('a1:parent');

    rerender(
      <SessionList
        sessions={[parent, child]}
        agents={[agent]}
        staleAgentIds={[]}
        selectedId={null}
        clientSessionId=""
        onSelect={vi.fn()}
        relationshipMode
        expandedSessionIds={['a1:parent']}
      />,
    );
    const childRow = screen
      .getByTestId('session-item-a1:child')
      .closest('[data-session-row]');
    expect(childRow).not.toBeNull();
    expect(
      within(childRow as HTMLElement).getByTestId('session-item-indent'),
    ).toHaveStyle({ width: '14px' });
    // The structure states the link; the tree row does not repeat it as copy.
    expect(screen.queryByTestId('session-item-parent')).toBeNull();
  });

  it('exposes a matching descendant during search even when collapsed', () => {
    renderList([parent, child], {
      relationshipMode: true,
      expanded: [],
      isSearchActive: true,
    });
    expect(screen.getByTestId('session-item-a1:child')).toBeInTheDocument();
  });

  it('keeps a child visible when its parent instance was replaced', () => {
    const replacement = { ...parent, instance_id: '33333333-3333-4333-8333-333333333333' };
    renderList([replacement, child]);
    const hint = screen.getByTestId('session-item-parent');
    expect(hint).toHaveTextContent('Parent instance replaced');
    expect(hint).toHaveAttribute('data-unavailable', 'true');
  });

  it('renders a cyclic pair as roots without looping', () => {
    const alpha: Session = {
      ...sess,
      session_id: 'a1:alpha',
      session_name: 'alpha',
      instance_id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa',
      parent: { session_id: 'a1:beta', instance_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb' },
    };
    const beta: Session = {
      ...sess,
      session_id: 'a1:beta',
      session_name: 'beta',
      instance_id: 'bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb',
      parent: { session_id: 'a1:alpha', instance_id: 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa' },
    };
    renderList([alpha, beta], {
      relationshipMode: true,
      expanded: ['a1:alpha', 'a1:beta'],
    });
    expect(screen.getByTestId('session-item-a1:alpha')).toBeInTheDocument();
    expect(screen.getByTestId('session-item-a1:beta')).toBeInTheDocument();
    for (const indent of screen.getAllByTestId('session-item-indent')) {
      expect(indent).toHaveStyle({ width: '0px' });
    }
  });
});
