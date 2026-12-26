import { render, screen, fireEvent, waitFor } from '@testing-library/react';
import { createStore, Provider as JotaiProvider } from 'jotai';
import { describe, expect, it, vi } from 'vitest';
import { RefreshProvider } from '@/platform/refresh';
import { WorkspaceShell } from '@/app/workspace/WorkspaceShell';
import { WorkspacePanel } from '@/app/WorkspacePanel';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import type { Agent } from '@/types';
import type { ChromeClient } from '../../ChromePlugin';
import type { ChromeInstanceView, ChromeLeaseView, ChromeTabView, ChromeViewFrame } from '../../contracts';
import { ChromeWebWorkspace } from '../../components/ChromeWebWorkspace';
import { ChromeAppWorkspace } from '../../components/ChromeAppWorkspace';

const TINY_PNG_B64 = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=';

function chromeAgent(id = 'agent-1', supported = true): Agent {
  return {
    agent_id: id,
    hostname: id,
    display_name: id === 'agent-1' ? 'Mac Studio' : id,
    ip_address: '127.0.0.1',
    port: 9000,
    status: 'online',
    session_count: 1,
    last_heartbeat: new Date().toISOString(),
    protocols: supported
      ? {
          provider: id,
          protocols: {
            'chrome.list': { versions: [1] },
            'chrome.tabs': { versions: [1] },
            'chrome.view-subscribe': { versions: [1] },
          },
        }
      : { provider: id, protocols: { 'git.status': { versions: [1] } } },
  };
}

function makeInstance(overrides: Partial<ChromeInstanceView> = {}): ChromeInstanceView {
  return {
    agent_id: 'agent-1',
    chrome_id: 'chr-managed-1',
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
    handle: { chrome_id: 'chr-managed-1', instance_id: 'inst-1', tab_id: 'tab-1' },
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
    handle: { chrome_id: 'chr-managed-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    subscription_id: 'sub-1',
    mode: 'screencast',
    document_epoch: 5,
    frame_seq: 1,
    timestamp_ms: Date.now(),
    mime_type: 'image/png',
    width_px: 1280,
    height_px: 720,
    byte_length: 68,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    image_b64: TINY_PNG_B64,
    ...overrides,
  };
}

function createMockClient(overrides: Partial<ChromeClient> = {}): ChromeClient {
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
    navigate: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: { handle: tab.handle, document_epoch: 6, url: 'https://fixture.local/next', origin: 'https://fixture.local', deduplicated: false } }),
    reload: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    back: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    forward: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    snapshot: vi.fn().mockResolvedValue({
      outcome: 'ok',
      agent_id: 'agent-1',
      snapshot: {
        handle: tab.handle,
        snapshot_id: 'snap-1',
        document_epoch: 5,
        url: tab.url,
        origin: tab.origin,
        title: tab.title,
        elements: [{ ref_id: 'e1', role: 'button', name: 'Submit', tag: 'button', interactive: true, disabled: false, redacted: false }],
        readable_text: 'Fixture Dashboard content',
        truncated: false,
      },
    }),
    screenshot: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', screenshot: { ...frame } }),
    click: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    typeText: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    press: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    scroll: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', receipt: null }),
    leaseAcquire: vi.fn().mockResolvedValue({
      outcome: 'ok',
      agent_id: 'agent-1',
      lease: { lease_id: 'lease-human', lease_generation: 2, holder_id: 'human-test', holder_kind: 'human', acquired_at_ms: Date.now(), expires_at_ms: Date.now() + 120_000 },
    }),
    leaseRelease: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', released: true }),
    viewSubscribe: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', subscription_id: 'sub-1', mode: 'screencast', document_epoch: 5, initial_frame: frame }),
    viewUnsubscribe: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', unsubscribed: true }),
    viewFrame: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', active: false, dropped_frames: 0, frame: null }),
    events: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', latest_seq: 0, events: [] }),
    authStatus: vi.fn().mockResolvedValue({
      outcome: 'ok',
      agent_id: 'agent-1',
      chrome_id: inst.chrome_id,
      instance_id: inst.instance_id,
      remote_control: {
        supported: true,
        opt_in_enabled: true,
        chrome_permissions_ready: true,
        default_profile: true,
        readiness: 'ready',
        policy_revision: 1,
        active_policy_count: 0,
        pending_request_count: 0,
        owned_tab_count: 0,
      },
      policies: [],
      requests: [],
      audit: [],
    }),
    authRequest: vi.fn().mockResolvedValue({
      outcome: 'ok',
      agent_id: 'agent-1',
      chrome_id: inst.chrome_id,
      readiness: 'ready',
      authorized: false,
      denied_previously: false,
      request: null,
    }),
    authDecide: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', chrome_id: inst.chrome_id, request: null }),
    authRevoke: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', chrome_id: inst.chrome_id, policy_revision: 2, detached_tab_count: 0 }),
    ...overrides,
  };
}

function makeWorkspaceCtx(agent: Agent, experience: 'web' | 'app' = 'web'): WorkspaceContext {
  return {
    session: { session_id: `${agent.agent_id}:dev`, agent_id: agent.agent_id, session_name: 'dev' } as never,
    agent,
    agents: [agent],
    domain: null,
    fileOps: {} as never,
    experience,
    onToolChange: vi.fn(),
  };
}

describe('Chrome Workspace integration (#5310)', () => {
  it('SC-01: shows Chrome in WorkspaceShell capsule when Agent supports chrome.list v1 and hides when unsupported', () => {
    const supportedCtx = makeWorkspaceCtx(chromeAgent('agent-1', true));
    const { rerender } = render(
      <RefreshProvider>
        <WorkspaceShell ctx={supportedCtx} activeCapabilityId="session" />
      </RefreshProvider>,
    );
    expect(screen.getByTestId('workspace-tool-chrome')).toBeInTheDocument();

    const unsupportedCtx = makeWorkspaceCtx(chromeAgent('agent-2', false));
    rerender(
      <RefreshProvider>
        <WorkspaceShell ctx={unsupportedCtx} activeCapabilityId="session" />
      </RefreshProvider>,
    );
    expect(screen.queryByTestId('workspace-tool-chrome')).not.toBeInTheDocument();
  });

  it('SC-03 & SC-04: renders remote img capture (zero iframe), observes by default, handles AI conflict takeover, and unsubscribes on unmount', async () => {
    const aiLease: ChromeLeaseView = {
      lease_id: 'lease-ai',
      lease_generation: 1,
      holder_id: 'claude-agent',
      holder_kind: 'agent',
      acquired_at_ms: Date.now(),
      expires_at_ms: Date.now() + 60_000,
    };
    const leaseAcquire = vi
      .fn()
      .mockResolvedValueOnce({ outcome: 'conflict', agent_id: 'agent-1', current_holder: aiLease, error: 'held by AI' })
      .mockResolvedValueOnce({
        outcome: 'ok',
        agent_id: 'agent-1',
        lease: { lease_id: 'lease-human', lease_generation: 2, holder_id: 'human-test', holder_kind: 'human', acquired_at_ms: Date.now(), expires_at_ms: Date.now() + 120_000 },
      });

    const client = createMockClient({ leaseAcquire });
    const store = createStore();
    const { unmount } = render(
      <JotaiProvider store={store}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeWorkspaceCtx(chromeAgent())} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );

    await waitFor(() => expect(screen.getByTestId('chrome-remote-frame-img')).toBeInTheDocument());
    expect(document.querySelectorAll('iframe')).toHaveLength(0);
    expect(screen.getByTestId('chrome-viewport-stage')).toHaveAttribute('data-input-allowed', 'false');

    // Request control -> AI conflict -> explicit Take over control
    fireEvent.click(screen.getByTestId('chrome-take-control-btn'));
    await waitFor(() => expect(screen.getByTestId('chrome-lease-conflict-banner')).toBeInTheDocument());
    fireEvent.click(screen.getByTestId('chrome-confirm-takeover-btn'));
    await waitFor(() => expect(screen.getByTestId('chrome-viewport-stage')).toHaveAttribute('data-input-allowed', 'true'));

    // Type text sends fenced request with exact document_epoch & lease
    fireEvent.change(screen.getByTestId('chrome-remote-text-input'), { target: { value: 'hello' } });
    fireEvent.click(screen.getByTestId('chrome-send-text-btn'));
    await waitFor(() =>
      expect(client.typeText).toHaveBeenCalledWith(
        expect.objectContaining({
          expected_document_epoch: 5,
          lease_id: 'lease-human',
          lease_generation: 2,
          text: 'hello',
          submit: false,
        }),
      ),
    );

    // Unmount tears down active stream and releases human lease
    unmount();
    await waitFor(() => expect(client.viewUnsubscribe).toHaveBeenCalled());
    expect(client.leaseRelease).toHaveBeenCalled();
  });

  it('SC-02: external instances expose Disconnect only (no Stop/Delete)', async () => {
    const ext = makeInstance({
      chrome_id: 'chr-ext-1',
      display_name: 'Personal Chrome',
      ownership: 'external',
      transport: 'extension',
      persistence: 'external',
      supported_operations: ['disconnect'],
    });
    const client = createMockClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: false, executable_version: null, headless_supported: false, headful_supported: false, sandbox_supported: false, issues: [] },
        instances: [ext],
      }),
    });
    const store = createStore();
    render(
      <JotaiProvider store={store}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeWorkspaceCtx(chromeAgent())} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );

    await waitFor(() => expect(screen.getByTestId('chrome-instance-disconnect-btn')).toBeInTheDocument());
    expect(screen.queryByTestId('chrome-instance-stop-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('chrome-instance-delete-btn')).not.toBeInTheDocument();
  });

  it('SC-05: App uses single AppPageHeader push stack Instances -> Tabs -> Page', async () => {
    const client = createMockClient();
    const store = createStore();
    const depth = { setPush: vi.fn(), setActions: vi.fn(), setForward: vi.fn() };
    const agent = chromeAgent();

    render(
      <JotaiProvider store={store}>
        <RefreshProvider>
          <ChromeAppWorkspace ctx={makeWorkspaceCtx(agent, 'app')} depth={depth} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );

    await waitFor(() => expect(screen.getByTestId('chrome-app-instance-chr-managed-1')).toBeInTheDocument());
    fireEvent.click(screen.getByTestId('chrome-app-instance-chr-managed-1'));
    await waitFor(() => expect(screen.getByTestId('chrome-app-tab-tab-1')).toBeInTheDocument());
    fireEvent.click(screen.getByTestId('chrome-app-tab-tab-1'));
    await waitFor(() => expect(screen.getByTestId('chrome-app-page')).toBeInTheDocument());
    expect(depth.setPush).toHaveBeenLastCalledWith(expect.objectContaining({ title: 'Fixture Dashboard', subtitle: 'Managed QA' }));

    // Verify WorkspacePanel renders one host header without duplicate Chrome header
    const offlineAgent = { ...agent, status: 'offline' as const };
    render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <WorkspacePanel
            selectedSession={{ session_id: 'agent-1:dev', agent_id: 'agent-1', session_name: 'dev' } as never}
            selectedAgent={offlineAgent}
            agents={[offlineAgent]}
            domain={null}
            surface="workspace"
            tool="chrome"
            fileOps={{} as never}
            experience="app"
            facts={undefined}
            onSurfaceChange={vi.fn()}
            onToolChange={vi.fn()}
          />
        </RefreshProvider>
      </JotaiProvider>,
    );
    expect(screen.getAllByTestId('app-workspace-page-head')).toHaveLength(1);
  });

  it('5712: External ChromeAuthPanel renders readiness, handles pending decisions and revoke, and handles unsupported', async () => {
    const ext = makeInstance({
      chrome_id: 'chr-ext-5712',
      display_name: 'Daily Chrome',
      ownership: 'external',
      transport: 'extension',
      supported_operations: ['disconnect'],
    });
    const pendingReq = {
      auth_request_id: 'req-5712',
      nonce: 'nonce-5712',
      principal_id: 'owner-1',
      agent_id: 'agent-1',
      chrome_id: 'chr-ext-5712',
      instance_id: 'inst-1',
      origin: 'https://fixture.example',
      purpose: 'Read PR checks',
      scope: 'read_and_navigate' as const,
      task_id: 'task-5712',
      status: 'pending' as const,
      policy_revision: 1,
      created_at_ms: 1000,
      expires_at_ms: Date.now() + 60_000,
      handoff_url_path: '/workspace?tool=chrome&chrome_id=chr-ext-5712&auth_request_id=req-5712',
    };
    const policy = {
      policy_id: 'pol-1',
      principal_id: 'owner-1',
      chrome_id: 'chr-ext-5712',
      origin: 'https://docs.example',
      scope: 'read_only' as const,
      decision: 'always_allow' as const,
      policy_revision: 1,
      created_at_ms: 1000,
      updated_at_ms: 1000,
    };
    const client = createMockClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [ext],
      }),
      tabs: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', chrome_id: ext.chrome_id, instance_id: ext.instance_id, tabs: [] }),
      authStatus: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        chrome_id: ext.chrome_id,
        instance_id: ext.instance_id,
        remote_control: {
          supported: true,
          opt_in_enabled: true,
          chrome_permissions_ready: true,
          default_profile: true,
          readiness: 'ready',
          policy_revision: 1,
          active_policy_count: 1,
          pending_request_count: 1,
          owned_tab_count: 0,
        },
        policies: [policy],
        requests: [pendingReq],
        audit: [],
      }),
    });

    const store = createStore();
    render(
      <JotaiProvider store={store}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeWorkspaceCtx(chromeAgent())} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );

    await waitFor(() => expect(screen.getByTestId('chrome-auth-panel')).toBeInTheDocument());
    await waitFor(() => expect(screen.getByTestId('chrome-auth-readiness')).toHaveTextContent('Remote ready'));
    fireEvent.click(screen.getByTestId('chrome-auth-always-allow-req-5712'));
    await waitFor(() => expect(client.authDecide).toHaveBeenCalledWith(expect.objectContaining({
      chrome_id: 'chr-ext-5712',
      auth_request_id: 'req-5712',
      nonce: 'nonce-5712',
      origin: 'https://fixture.example',
      decision: 'always_allow',
    })));
    fireEvent.click(screen.getByTestId('chrome-auth-revoke-https://docs.example'));
    await waitFor(() => expect(client.authRevoke).toHaveBeenCalledWith(expect.objectContaining({
      chrome_id: 'chr-ext-5712',
      origin: 'https://docs.example',
    })));

    // Unsupported legacy client shows unsupported badge and no approval buttons
    const legacyClient = createMockClient({
      supportsUnit: vi.fn((_agentId: string, unit: string) => unit !== 'chrome.auth-status'),
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [ext],
      }),
      tabs: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', chrome_id: ext.chrome_id, instance_id: ext.instance_id, tabs: [] }),
    });
    render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeAppWorkspace
            ctx={makeWorkspaceCtx(chromeAgent(), 'app')}
            depth={{ setPush: vi.fn(), setActions: vi.fn(), setForward: vi.fn() }}
            client={legacyClient}
            holderId="human-test"
          />
        </RefreshProvider>
      </JotaiProvider>,
    );
    await waitFor(() => expect(screen.getByTestId('chrome-app-instance-chr-ext-5712')).toBeInTheDocument());
    fireEvent.click(screen.getByTestId('chrome-app-instance-chr-ext-5712'));
    await waitFor(() => expect(screen.getAllByTestId('chrome-auth-panel')).toHaveLength(2));
    const readinessBadges = screen.getAllByTestId('chrome-auth-readiness');
    expect(readinessBadges[readinessBadges.length - 1]).toHaveTextContent('Unsupported');
  });

  it('5712: ChromeAuthPanel supports allow_once, deny, revoke all, audit summary, readiness variants, and error outcomes', async () => {
    const ext = makeInstance({
      chrome_id: 'chr-ext-err',
      display_name: 'Daily Chrome',
      ownership: 'external',
      transport: 'extension',
      supported_operations: ['disconnect'],
    });
    const pendingReq = {
      auth_request_id: 'req-once',
      nonce: 'nonce-once',
      principal_id: 'owner-1',
      agent_id: 'agent-1',
      chrome_id: 'chr-ext-err',
      instance_id: 'inst-1',
      origin: 'https://once.example',
      purpose: 'Check status',
      scope: 'read_only' as const,
      task_id: 'task-once',
      status: 'pending' as const,
      policy_revision: 1,
      created_at_ms: 1000,
      expires_at_ms: Date.now() + 60_000,
      handoff_url_path: '/workspace?tool=chrome&chrome_id=chr-ext-err&auth_request_id=req-once',
    };
    const policy = {
      policy_id: 'pol-all',
      principal_id: 'owner-1',
      chrome_id: 'chr-ext-err',
      origin: 'https://all.example',
      scope: 'read_only' as const,
      decision: 'always_allow' as const,
      policy_revision: 1,
      created_at_ms: 1000,
      updated_at_ms: 1000,
    };
    const authDecide = vi.fn()
      .mockResolvedValueOnce({ outcome: 'ok', agent_id: 'agent-1', chrome_id: ext.chrome_id, request: null })
      .mockResolvedValueOnce({ outcome: 'permission_denied', agent_id: 'agent-1', chrome_id: ext.chrome_id, request: null, error: 'denied' });
    const authRevoke = vi.fn()
      .mockResolvedValueOnce({ outcome: 'permission_denied', agent_id: 'agent-1', chrome_id: ext.chrome_id, policy_revision: 1, detached_tab_count: 0, error: 'denied' });
    const client = createMockClient({
      list: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        availability: { executable_found: true, executable_version: '136.0', headless_supported: true, headful_supported: false, sandbox_supported: true, issues: [] },
        instances: [ext],
      }),
      tabs: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', chrome_id: ext.chrome_id, instance_id: ext.instance_id, tabs: [] }),
      authStatus: vi.fn().mockResolvedValue({
        outcome: 'ok',
        agent_id: 'agent-1',
        chrome_id: ext.chrome_id,
        instance_id: ext.instance_id,
        remote_control: {
          supported: true,
          opt_in_enabled: true,
          chrome_permissions_ready: false,
          default_profile: false,
          readiness: 'local_setup_required',
          policy_revision: 1,
          active_policy_count: 1,
          pending_request_count: 1,
          owned_tab_count: 0,
        },
        policies: [policy],
        requests: [pendingReq],
        audit: [{ event_id: 'ev-1', action: 'requested', origin: 'https://once.example', principal_id: 'owner-1', policy_revision: 1, timestamp_ms: 1000, outcome: 'ok', detail: null }],
      }),
      authDecide,
      authRevoke,
    });

    render(
      <JotaiProvider store={createStore()}>
        <RefreshProvider>
          <ChromeWebWorkspace ctx={makeWorkspaceCtx(chromeAgent())} client={client} holderId="human-test" />
        </RefreshProvider>
      </JotaiProvider>,
    );

    await waitFor(() => expect(screen.getByTestId('chrome-auth-readiness')).toHaveTextContent('Local setup required'));
    expect(screen.getByTestId('chrome-auth-audit-summary')).toHaveTextContent('Recent authorization events: 1');

    fireEvent.click(screen.getByTestId('chrome-auth-allow-once-req-once'));
    await waitFor(() => expect(authDecide).toHaveBeenCalledWith(expect.objectContaining({ decision: 'allow_once' })));

    fireEvent.click(screen.getByTestId('chrome-auth-deny-req-once'));
    await waitFor(() => expect(authDecide).toHaveBeenCalledWith(expect.objectContaining({ decision: 'deny' })));

    fireEvent.click(screen.getByTestId('chrome-auth-revoke-all'));
    await waitFor(() => expect(authRevoke).toHaveBeenCalledWith(expect.objectContaining({ origin: null })));
  });
});
