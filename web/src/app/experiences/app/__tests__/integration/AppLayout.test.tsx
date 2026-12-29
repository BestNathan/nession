import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { AppLayout } from '@/app/experiences/app/AppLayout';
import { EDGE_PLATFORM_GUARD_PX } from '@/app/experiences/app/gesture';
import type { DomainState } from '@/product/session/model/domainState';
import type { CapabilityFocus, WorkspaceDepthControl } from '@/app/workspace/workspaceContext';
import type { NeedsAttentionQueueItem } from '@/product/session/model/sessionAttention';
import type { Agent, Session } from '@/types';

/**
 * The depth control the Workspace layer hands its capability. Captured through a
 * stubbed shell so a test can declare a push the way `FilesAppLayout` does.
 */
const captured = vi.hoisted(() => ({
  depth: null as WorkspaceDepthControl | null,
  focus: undefined as CapabilityFocus | undefined,
  onFocusConsumed: undefined as (() => void) | undefined,
  onSelectAttention: undefined as ((item: NeedsAttentionQueueItem) => void) | undefined,
}));

vi.mock('@/app/workspace/WorkspaceShell', () => ({
  WorkspaceShell: ({
    depth,
    ctx,
  }: {
    depth?: WorkspaceDepthControl;
    ctx?: { focus?: CapabilityFocus; onFocusConsumed?: () => void };
  }) => {
    captured.depth = depth ?? null;
    captured.focus = ctx?.focus;
    captured.onFocusConsumed = ctx?.onFocusConsumed;
    // Shell chrome, deliberately: the suppression is not about work surfaces —
    // it holds for chrome too, which is where the pre-#1081 route lived.
    return <div data-testid="stub-page-header" />;
  },
}));

vi.mock('@/app/experiences/app/AppSessionsSurface', () => ({
  AppSessionsSurface: ({
    onSelectAttention,
  }: {
    onSelectAttention?: (item: NeedsAttentionQueueItem) => void;
  }) => {
    captured.onSelectAttention = onSelectAttention;
    return <div data-testid="stub-sessions" />;
  },
}));

vi.mock('@/app/TerminalRegion', () => ({
  TerminalRegion: () => <div data-testid="terminal" />,
}));

const agent: Agent = {
  agent_id: 'a1',
  hostname: 'devbox-01',
  display_name: 'devbox-01',
  ip_address: '10.0.0.1',
  port: 19091,
  status: 'online',
  session_count: 1,
  last_heartbeat: '2026-09-01T08:00:00Z',
};

const sess: Session = {
  session_id: 'a1:fix',
  agent_id: 'a1',
  session_name: 'Fix terminal reconnect',
  status: 'active',
  window_count: 1,
  attached_clients: 0,
  last_activity: '2026-09-01T08:00:00Z',
};

const domain: DomainState = {
  agent: { channel: 'online', copy: null },
  session: { channel: 'active', copy: null },
  attachment: { channel: 'attached', copy: null },
};

function renderLayout(onLayerChange = vi.fn()) {
  render(
    <AppLayout
      layer="workspace"
      onLayerChange={onLayerChange}
      sidebarProps={{
        agents: [agent],
        filteredSessions: [sess],
        totalSessionCount: 1,
        staleAgents: [],
        selectedId: sess.session_id,
        clientSessionId: 'client-1',
        connectionStatus: 'connected',
        domain,
        loadingSessions: false,
        searchQuery: '',
        setSearchQuery: vi.fn(),
        statusFilter: 'all',
        setStatusFilter: vi.fn(),
        sortField: 'name',
        sortDirection: 'desc',
        toggleSort: vi.fn(),
        isSearchActive: false,
        onCreate: vi.fn(),
        onRefresh: vi.fn(),
        onConfigure: vi.fn(),
        onKill: vi.fn(),
      }}
      onLayerSelect={vi.fn()}
      mainShared={{
        selectedSession: sess,
        selectedAgent: agent,
        agents: [agent],
        domain,
        tool: 'files',
        fileOps: null,
        onSurfaceChange: vi.fn(),
        onToolChange: vi.fn(),
      }}
      workspaceAvailable
    />,
  );
  return onLayerChange;
}

/** A rightward drag on the Workspace layer's chrome — the page back to Terminal. */
function swipeRight(target: HTMLElement) {
  const from = EDGE_PLATFORM_GUARD_PX + 20;
  fireEvent.touchStart(target, { touches: [{ clientX: from, clientY: 300 }] });
  fireEvent.touchMove(target, { touches: [{ clientX: from + 80, clientY: 300 }] });
  fireEvent.touchMove(target, { touches: [{ clientX: from + 160, clientY: 300 }] });
  fireEvent.touchEnd(target);
}

function declarePush() {
  act(() => {
    captured.depth?.setPush({ title: 'App.tsx', onLeave: vi.fn() });
  });
}

describe('AppLayout — a pushed Workspace detail silences the shell pager (#1081)', () => {
  it('pages the Workspace layer back to the Terminal from its root', () => {
    const onLayerChange = renderLayout();

    swipeRight(screen.getByTestId('stub-page-header'));

    expect(onLayerChange).toHaveBeenCalledWith('terminal');
  });

  it('stops paging once a capability pushes a detail', () => {
    // The whole chain, in one test — the panel reports, AppLayout carries the
    // report to AppLayers, and the pager stands down. Breaking any single link
    // leaves every other test in the suite green, which is why this one exists
    // rather than three narrower ones.
    const onLayerChange = renderLayout();
    swipeRight(screen.getByTestId('stub-page-header'));
    expect(onLayerChange).toHaveBeenCalledTimes(1);

    declarePush();
    swipeRight(screen.getByTestId('stub-page-header'));

    // Still once: the shell's leave would have discarded whatever the
    // capability's Back is guarding.
    expect(onLayerChange).toHaveBeenCalledTimes(1);
  });

  it('pages again after the capability pops back to its root', () => {
    const onLayerChange = renderLayout();
    declarePush();

    act(() => {
      captured.depth?.setPush(null);
    });
    swipeRight(screen.getByTestId('stub-page-header'));

    expect(onLayerChange).toHaveBeenCalledWith('terminal');
  });

  it('routes approval attention items directly to coding-agent workspace focus and clears after apply (#5755)', () => {
    const onLayerChange = vi.fn();
    const onLayerSelect = vi.fn();
    const onToolChange = vi.fn();
    const unifiedAgent: Agent = {
      ...agent,
      protocols: {
        provider: 'a1',
        protocols: {
          'agent.coding-agent.status': {
            versions: [1, 2],
            wire: ['agent.coding-agent.status.v2'],
          },
        },
      },
    };
    const layoutProps = (layer: 'sessions' | 'workspace') => ({
      layer,
      onLayerChange,
      sidebarProps: {
        agents: [unifiedAgent],
        filteredSessions: [sess],
        totalSessionCount: 1,
        staleAgents: [],
        selectedId: sess.session_id,
        clientSessionId: 'client-1',
        connectionStatus: 'connected' as const,
        domain,
        loadingSessions: false,
        searchQuery: '',
        setSearchQuery: vi.fn(),
        statusFilter: 'all' as const,
        setStatusFilter: vi.fn(),
        sortField: 'name' as const,
        sortDirection: 'desc' as const,
        toggleSort: vi.fn(),
        isSearchActive: false,
        onCreate: vi.fn(),
        onRefresh: vi.fn(),
        onConfigure: vi.fn(),
        onKill: vi.fn(),
      },
      onLayerSelect,
      mainShared: {
        selectedSession: sess,
        selectedAgent: unifiedAgent,
        agents: [unifiedAgent],
        domain,
        tool: 'files' as const,
        fileOps: null,
        onSurfaceChange: vi.fn(),
        onToolChange,
      },
      workspaceAvailable: true,
    });
    const { rerender } = render(<AppLayout {...layoutProps('sessions')} />);

    const baseRequest = {
      attention_ref: 'agy:perm:perm-1',
      agent_id: 'a1',
      session_id: sess.session_id,
      instance_id: 'inst-1',
      source: { kind: 'provider' as const, provider_id: 'agy', provenance: 'native' as const },
      severity: 'urgent' as const,
      title: 'Permission required',
      summary: 'Allow write',
      reference: 'perm-1',
      revision: 1,
      created_at_ms: 1000,
      updated_at_ms: 1000,
      status: 'pending' as const,
    };
    const makeItem = (reason: 'approval' | 'input', urgent: boolean): NeedsAttentionQueueItem => ({
      session: sess,
      agentLabel: 'devbox-01',
      projectLabel: null,
      status: {
        lifecycle: 'active',
        connectivity: 'online',
        execution: 'waiting',
        provider: 'agy',
        providerLabel: 'Antigravity CLI',
        openRequests: [{ ...baseRequest, reason }],
        precedence: 'attention',
      },
      primaryRequest: { ...baseRequest, reason },
      openRequests: [{ ...baseRequest, reason }],
      requestCount: 1,
      urgent,
      oldestCreatedAtMs: 1000,
      allAcknowledged: false,
    });

    act(() => {
      captured.onSelectAttention?.(makeItem('approval', true));
    });
    expect(onLayerSelect).toHaveBeenCalledWith(sess);
    expect(onToolChange).toHaveBeenCalledWith('coding-agent');
    expect(onLayerChange).toHaveBeenCalledWith('workspace');

    rerender(<AppLayout {...layoutProps('workspace')} />);
    expect(captured.focus).toEqual({ capabilityId: 'coding-agent', resourceId: 'perm-1' });

    act(() => {
      captured.onFocusConsumed?.();
    });
    expect(captured.focus).toBeUndefined();

    onToolChange.mockClear();
    onLayerChange.mockClear();
    rerender(<AppLayout {...layoutProps('sessions')} />);
    act(() => {
      captured.onSelectAttention?.(makeItem('input', false));
    });
    expect(onToolChange).not.toHaveBeenCalled();
    expect(onLayerChange).not.toHaveBeenCalled();
  });
});
