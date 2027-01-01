import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { createStore, Provider as JotaiProvider } from 'jotai';
import { describe, expect, it, vi } from 'vitest';
import { RefreshProvider } from '@/platform/refresh';
import type { WorkspaceAppViewProps, WorkspaceContext } from '@/app/workspace/workspaceContext';
import type { Agent } from '@/types';
import type { ChromeClient } from '../../ChromePlugin';
import type { ChromeInstanceView, ChromeSnapshotView, ChromeTabView, ChromeViewFrame } from '../../contracts';
import { ChromeAppWorkspace } from '../../components/ChromeAppWorkspace';
import { ChromeWebWorkspace } from '../../components/ChromeWebWorkspace';

const TINY_PNG_B64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';

function makeAgent(id = 'agent-1', overrides: Partial<Agent> = {}): Agent {
  return {
    agent_id: id,
    hostname: id,
    display_name: id === 'agent-1' ? 'Mac Studio' : 'Linux Box',
    ip_address: '127.0.0.1',
    port: 9000,
    status: 'online',
    session_count: 1,
    last_heartbeat: new Date().toISOString(),
    protocols: {
      provider: id,
      protocols: {
        'chrome.list': { versions: [1] },
        'chrome.tabs': { versions: [1] },
        'chrome.view-subscribe': { versions: [1] },
        'chrome.auth-status': { versions: [1] },
      },
    },
    ...overrides,
  };
}

function makeInstance(overrides: Partial<ChromeInstanceView> = {}): ChromeInstanceView {
  return {
    agent_id: 'agent-1',
    chrome_id: 'chr-1',
    instance_id: 'inst-1',
    display_name: 'Managed QA',
    ownership: 'managed',
    mode: 'headless',
    transport: 'cdp',
    persistence: 'ephemeral',
    lifecycle: 'running',
    connection: 'connected',
    supported_operations: ['stop', 'delete'],
    shared_tabs: [],
    diagnostics: { pid: 100, started_at_ms: 1000, executable_version: '136.0', sandbox_enabled: true, last_error: null },
    ...overrides,
  };
}

function makeTab(overrides: Partial<ChromeTabView> = {}): ChromeTabView {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    url: 'https://fixture.local/dashboard',
    origin: 'https://fixture.local',
    title: 'Fixture Dashboard',
    active: true,
    access: 'interactive',
    tab_ownership: 'manual',
    document_epoch: 5,
    lease: null,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    ...overrides,
  };
}

function makeFrame(overrides: Partial<ChromeViewFrame> = {}): ChromeViewFrame {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    subscription_id: 'sub-1',
    mode: 'screencast',
    document_epoch: 5,
    frame_seq: 1,
    timestamp_ms: 1000,
    mime_type: 'image/png',
    width_px: 1280,
    height_px: 720,
    byte_length: 68,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    image_b64: TINY_PNG_B64,
    ...overrides,
  };
}

function makeSnapshot(): ChromeSnapshotView {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    snapshot_id: 'snap-1',
    document_epoch: 5,
    url: 'https://fixture.local/dashboard',
    origin: 'https://fixture.local',
    title: 'Fixture Dashboard',
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    elements: [
      { ref_id: 'e1', role: 'button', name: 'Continue', tag: 'button', interactive: true, disabled: false, redacted: false, frame_id: null, bounds: null },
    ],
    readable_text: 'Dashboard content',
    truncated: false,
    effective_max_elements: 100,
    effective_max_text_bytes: 8192,
    truncation_reason: null,
  };
}

function makeClient(overrides: Partial<ChromeClient> = {}): ChromeClient {
  const inst = makeInstance();
  const tab = makeTab();
  const frame = makeFrame();
  return {
    supportsUnit: vi.fn(() => true),
    list: vi.fn().mockResolvedValue({
      outcome: 'ok',
      agent_id: 'agent-1',
      availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
      instances: [inst],
    }),
    status: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', instance: inst }),
    create: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', instance: inst }),
    start: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', instance: inst }),
    stop: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', instance: inst }),
    delete: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', chrome_id: inst.chrome_id, purged_profile: false }),
    disconnect: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', instance: inst }),
    tabs: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', chrome_id: inst.chrome_id, instance_id: inst.instance_id, tabs: [tab] }),
    tabOpen: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', tab }),
    tabClose: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', chrome_id: inst.chrome_id, tab_id: tab.handle.tab_id, closed: true }),
    tabActivate: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', tab }),
    navigate: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    reload: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    back: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    forward: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    snapshot: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', snapshot: makeSnapshot() }),
    screenshot: vi.fn().mockResolvedValue({
      outcome: 'ok',
      agent_id: 'agent-1',
      screenshot: {
        handle: tab.handle,
        document_epoch: 5,
        mime_type: 'image/png',
        width_px: 1280,
        height_px: 720,
        byte_length: 68,
        viewport: tab.viewport,
        image_b64: TINY_PNG_B64,
      },
    }),
    click: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1' }),
    typeText: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1' }),
    press: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1' }),
    scroll: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1' }),
    selectOption: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1' }),
    leaseAcquire: vi.fn().mockResolvedValue({
      outcome: 'ok',
      agent_id: 'agent-1',
      lease: { lease_id: 'lease-h', lease_generation: 1, holder_id: 'human-test', holder_kind: 'human', acquired_at_ms: Date.now(), expires_at_ms: Date.now() + 120_000 },
    }),
    leaseRelease: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', released: true }),
    viewSubscribe: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', subscription_id: 'sub-1', mode: 'screencast', document_epoch: 5, initial_frame: frame }),
    viewUnsubscribe: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', unsubscribed: true }),
    viewFrame: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', active: false, dropped_frames: 0, frame: null }),
    events: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', latest_seq: 0, events: [] }),
    authStatus: vi.fn().mockResolvedValue({
      outcome: 'ok',
      agent_id: 'agent-1',
      chrome_id: 'chr-1',
      instance_id: 'inst-1',
      remote_control: {
        supported: true,
        opt_in_enabled: true,
        chrome_permissions_ready: true,
        default_profile: true,
        readiness: 'ready',
        domain_allowlist_enabled: false,
        allowed_domains: [],
        owned_tab_count: 1,
      },
    }),
    ...overrides,
  };
}

function makeCtx(agent: Agent, agents: Agent[] = [agent], experience: 'web' | 'app' = 'web'): WorkspaceContext {
  return {
    session: { session_id: `${agent.agent_id}:dev`, agent_id: agent.agent_id, session_name: 'dev' } as never,
    agent,
    agents,
    domain: null,
    fileOps: {} as never,
    experience,
    onToolChange: vi.fn(),
  };
}

function makeDepth(): WorkspaceAppViewProps['depth'] & {
  lastPush: Parameters<WorkspaceAppViewProps['depth']['setPush']>[0];
  lastActions: Parameters<NonNullable<WorkspaceAppViewProps['depth']['setActions']>>[0];
} {
  const depth = {
    lastPush: null as Parameters<WorkspaceAppViewProps['depth']['setPush']>[0],
    lastActions: [] as Parameters<NonNullable<WorkspaceAppViewProps['depth']['setActions']>>[0],
    setPush: vi.fn((p) => { depth.lastPush = p; }),
    setActions: vi.fn((a) => { depth.lastActions = a; }),
  };
  return depth;
}

describe('ChromeWebWorkspace empty, offline, and active flows', () => {
  it('renders offline, unsupported, empty, and stopped states', async () => {
    const offlineAgent = makeAgent('agent-off', { status: 'offline' });
    const store1 = createStore();
    const client = makeClient();
    const { unmount } = render(
      <JotaiProvider store={store1}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeCtx(offlineAgent)} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );
    expect(screen.getByTestId('chrome-agent-offline-state')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    unmount();

    const unsupportedAgent = makeAgent('agent-unsup', { protocols: { provider: 'agent-unsup', protocols: {} } });
    const { unmount: unmount2 } = render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeCtx(unsupportedAgent)} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );
    expect(screen.getByTestId('chrome-unsupported-state')).toBeInTheDocument();
    unmount2();

    const emptyClient = makeClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [],
      }),
    });
    const { unmount: unmount3 } = render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeCtx(makeAgent())} client={emptyClient} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );
    await waitFor(() => expect(screen.getByTestId('chrome-empty-instances-state')).toBeInTheDocument());
    fireEvent.click(screen.getByTestId('chrome-empty-create-btn'));
    expect(screen.getByTestId('chrome-create-dialog')).toBeInTheDocument();
    unmount3();

    const stopped = makeInstance({ lifecycle: 'stopped', connection: 'offline', supported_operations: ['start', 'delete'] });
    const stoppedClient = makeClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [stopped],
      }),
    });
    render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeCtx(makeAgent())} client={stoppedClient} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );
    await waitFor(() => expect(screen.getByTestId('chrome-instance-offline-state')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: 'Start Chrome' }));
    await waitFor(() => expect(stoppedClient.start).toHaveBeenCalledTimes(1));
  });

  it('exercises external active browser, inspector, lease control, refresh capture, and instance stop/delete', async () => {
    const ext = makeInstance({ ownership: 'external', transport: 'extension', supported_operations: ['disconnect'] });
    const agent1 = makeAgent('agent-1');
    const agent2 = makeAgent('agent-2');
    const client = makeClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [ext],
      }),
    });

    const { unmount } = render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeCtx(agent1, [agent1, agent2])} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );

    await waitFor(() => expect(screen.getByTestId('chrome-remote-frame-img')).toBeInTheDocument());
    await waitFor(() => expect(screen.getByTestId('chrome-auth-panel')).toBeInTheDocument());

    fireEvent.click(screen.getByTestId('chrome-take-control-btn'));
    await waitFor(() => expect(screen.getByTestId('chrome-release-control-btn')).toBeInTheDocument());

    fireEvent.click(screen.getByTestId('chrome-toggle-inspector-btn'));
    await waitFor(() => expect(screen.getByTestId('chrome-inspector-readable-text')).toHaveTextContent('Dashboard content'));
    fireEvent.click(screen.getByRole('button', { name: 'Click' }));
    await waitFor(() => expect(client.click).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByTestId('chrome-inspector-close'));

    fireEvent.click(screen.getByTestId('chrome-refresh-capture-btn'));
    await waitFor(() => expect(client.screenshot).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByTestId('chrome-release-control-btn'));
    await waitFor(() => expect(client.leaseRelease).toHaveBeenCalled());

    fireEvent.click(screen.getByTestId('chrome-instance-disconnect-btn'));
    await waitFor(() => expect(client.disconnect).toHaveBeenCalledTimes(1));
    unmount();
  });

  it('exercises managed web browser navigation, tab ops, instance switching, stop, delete, and failure paths', async () => {
    const m1 = makeInstance({ chrome_id: 'chr-1', instance_id: 'inst-1', display_name: 'Managed A', supported_operations: ['stop', 'delete'] });
    const m2 = makeInstance({ chrome_id: 'chr-2', instance_id: 'inst-2', display_name: 'Managed B', supported_operations: ['stop', 'delete'] });
    const t1 = makeTab({ handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' }, title: 'One' });
    const t2 = makeTab({ handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-2' }, title: 'Two', active: false });
    const agent1 = makeAgent('agent-1');
    const client = makeClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [m1, m2],
      }),
      tabs: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        chrome_id: 'chr-1',
        instance_id: 'inst-1',
        tabs: [t1, t2],
      }),
      screenshot: vi.fn().mockResolvedValue({ outcome: 'stale', agent_id: 'agent-1', error: 'stale_doc' }),
      snapshot: vi.fn().mockResolvedValue({ outcome: 'permission_denied', agent_id: 'agent-1', error: 'denied' }),
    });

    const { unmount } = render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeCtx(agent1, [agent1])} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );

    await waitFor(() => expect(screen.getByTestId('chrome-tab-tab-2')).toBeInTheDocument());
    fireEvent.click(screen.getByTestId('chrome-take-control-btn'));
    await waitFor(() => expect(screen.getByTestId('chrome-release-control-btn')).toBeInTheDocument());

    // Toolbar navigation & tab actions.
    fireEvent.click(screen.getByTestId('chrome-nav-back'));
    fireEvent.click(screen.getByTestId('chrome-nav-forward'));
    fireEvent.click(screen.getByTestId('chrome-nav-reload'));
    fireEvent.click(screen.getByTestId('chrome-new-tab-btn'));
    fireEvent.change(screen.getByTestId('chrome-address-input'), { target: { value: 'https://nession.dev' } });
    fireEvent.submit(screen.getByTestId('chrome-address-input').closest('form')!);
    await waitFor(() => expect(client.navigate).toHaveBeenCalledTimes(1));

    // Tab close while holding control, then open and switch.
    fireEvent.click(screen.getByTestId('chrome-tab-close-tab-2'));
    await waitFor(() => expect(client.tabClose).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByLabelText('Open new tab'));
    await waitFor(() => expect(client.tabOpen).toHaveBeenCalled());

    // Non-ok screenshot and snapshot paths (permission_denied clears lease).
    fireEvent.click(screen.getByTestId('chrome-refresh-capture-btn'));
    await waitFor(() => expect(client.screenshot).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByTestId('chrome-toggle-inspector-btn'));
    await waitFor(() => expect(client.snapshot).toHaveBeenCalledTimes(1));

    // Switch tab after snapshot.
    fireEvent.click(screen.getByTestId('chrome-tab-tab-2').querySelector('button')!);
    expect(client.tabActivate).toHaveBeenCalled();

    // Stop, switch instance, and delete.
    fireEvent.click(screen.getByTestId('chrome-instance-stop-btn'));
    await waitFor(() => expect(client.stop).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByTestId('chrome-instance-toggle'));
    fireEvent.click(screen.getByTestId('chrome-instance-item-chr-2'));
    fireEvent.click(screen.getByTestId('chrome-instance-delete-btn'));
    fireEvent.click(screen.getByTestId('chrome-delete-confirm-btn'));
    await waitFor(() => expect(client.delete).toHaveBeenCalledTimes(1));
    unmount();
  });
});

describe('ChromeAppWorkspace push-stack navigation and depth sync', () => {
  it('navigates instances -> tabs -> page, syncs depth actions/ancestors, and handles back navigation', async () => {
    const agent1 = makeAgent('agent-1');
    const agent2 = makeAgent('agent-2');
    const managed = makeInstance({ supported_operations: ['stop', 'delete'] });
    const tab = makeTab();
    const client = makeClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [managed],
      }),
      tabs: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        chrome_id: managed.chrome_id,
        instance_id: managed.instance_id,
        tabs: [tab],
      }),
    });
    const depth = makeDepth();

    render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeAppWorkspace ctx={makeCtx(agent1, [agent1, agent2], 'app')} depth={depth} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );

    await waitFor(() => expect(screen.getByTestId('chrome-app-instance-chr-1')).toBeInTheDocument());
    expect(depth.lastActions?.some((a) => a.id === 'chrome-new-instance')).toBe(true);
    act(() => {
      depth.lastActions?.find((a) => a.id === 'chrome-new-instance')?.onActivate();
      depth.lastActions?.find((a) => a.id === 'chrome-refresh-instances')?.onActivate();
    });
    expect(screen.getByTestId('chrome-create-dialog')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    fireEvent.click(screen.getByRole('button', { name: 'Linux Box' }));
    await waitFor(() => expect(client.list).toHaveBeenCalledWith({ agent_id: 'agent-2' }));
    fireEvent.click(screen.getByRole('button', { name: 'Mac Studio' }));
    await waitFor(() => expect(screen.getByTestId('chrome-app-instance-chr-1')).toBeInTheDocument());

    fireEvent.click(screen.getByTestId('chrome-app-instance-chr-1'));
    await waitFor(() => expect(screen.getByTestId('chrome-app-tab-tab-1')).toBeInTheDocument());
    expect(depth.lastPush?.title).toBe('Managed QA');
    act(() => {
      depth.lastActions?.find((a) => a.id === 'chrome-new-tab')?.onActivate();
      depth.lastActions?.find((a) => a.id === 'chrome-refresh-tabs')?.onActivate();
    });
    await waitFor(() => expect(client.tabOpen).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByRole('button', { name: 'Stop' }));
    await waitFor(() => expect(client.stop).toHaveBeenCalledTimes(1));

    fireEvent.click(screen.getByTestId('chrome-app-tab-tab-1'));
    await waitFor(() => expect(screen.getByTestId('chrome-app-page')).toBeInTheDocument());
    expect(depth.lastPush?.title).toBe('Fixture Dashboard');

    fireEvent.click(screen.getByTestId('chrome-toggle-inspector-btn'));
    await waitFor(() => expect(screen.getByTestId('chrome-inspector-readable-text')).toBeInTheDocument());

    act(() => {
      depth.lastActions?.find((a) => a.id === 'chrome-refresh-capture')?.onActivate();
    });
    await waitFor(() => expect(client.screenshot).toHaveBeenCalled());

    act(() => {
      depth.lastPush?.onJumpToAncestor?.('tabs');
    });
    await waitFor(() => expect(screen.getByTestId('chrome-app-tabs')).toBeInTheDocument());

    act(() => {
      depth.lastPush?.onLeave?.();
    });
    await waitFor(() => expect(screen.getByTestId('chrome-app-instances')).toBeInTheDocument());
  });

  it('renders offline and empty states on ChromeAppWorkspace and supports external tabs view', async () => {
    const offline = makeAgent('agent-off', { status: 'offline' });
    const depth = makeDepth();
    const { unmount } = render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeAppWorkspace ctx={makeCtx(offline, [offline], 'app')} depth={depth} client={makeClient()} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );
    expect(screen.getByText('Agent unreachable')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    unmount();

    const agent = makeAgent('agent-1');
    const emptyClient = makeClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [],
      }),
    });
    const { unmount: unmount2 } = render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeAppWorkspace ctx={makeCtx(agent, [agent], 'app')} depth={makeDepth()} client={emptyClient} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );
    await waitFor(() => expect(screen.getByTestId('chrome-app-create-btn')).toBeInTheDocument());
    fireEvent.click(screen.getByTestId('chrome-app-create-btn'));
    expect(screen.getByTestId('chrome-create-dialog')).toBeInTheDocument();
    unmount2();

    const ext = makeInstance({ ownership: 'external', transport: 'extension', supported_operations: ['disconnect'] });
    const extClient = makeClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [ext],
      }),
      tabs: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        chrome_id: ext.chrome_id,
        instance_id: ext.instance_id,
        tabs: [],
      }),
    });
    render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeAppWorkspace ctx={makeCtx(agent, [agent], 'app')} depth={makeDepth()} client={extClient} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );
    await waitFor(() => expect(screen.getByTestId('chrome-app-instance-chr-1')).toBeInTheDocument());
    fireEvent.click(screen.getByTestId('chrome-app-instance-chr-1'));
    await waitFor(() => expect(screen.getByText('No authorized tabs')).toBeInTheDocument());
    await waitFor(() => expect(screen.getByTestId('chrome-auth-panel')).toBeInTheDocument());
    fireEvent.click(screen.getByRole('button', { name: 'Disconnect' }));
    await waitFor(() => expect(extClient.disconnect).toHaveBeenCalledTimes(1));
  });
});
