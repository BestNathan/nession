import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { ChromeCreateDialog } from '../../components/ChromeCreateDialog';
import { ChromeInstanceBar } from '../../components/ChromeInstanceBar';
import { ChromeSemanticInspector } from '../../components/ChromeSemanticInspector';
import { ChromeTabStrip } from '../../components/ChromeTabStrip';
import { ChromeToolbar } from '../../components/ChromeToolbar';
import type { ChromeInstanceView, ChromeRuntimeAvailability, ChromeSnapshotView, ChromeTabView } from '../../contracts';

function makeAvailability(overrides: Partial<ChromeRuntimeAvailability> = {}): ChromeRuntimeAvailability {
  return {
    executable_found: true,
    executable_version: '136.0',
    headless_supported: true,
    headful_supported: false,
    sandbox_supported: true,
    issues: [],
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
    diagnostics: { pid: 42, started_at_ms: 1000, executable_version: '136.0', sandbox_enabled: true, last_error: null },
    ...overrides,
  };
}

function makeTab(overrides: Partial<ChromeTabView> = {}): ChromeTabView {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    url: 'https://example.test/page',
    origin: 'https://example.test',
    title: 'Example Page',
    active: true,
    access: 'interactive',
    tab_ownership: 'manual',
    document_epoch: 2,
    lease: null,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    ...overrides,
  };
}

function makeSnapshot(overrides: Partial<ChromeSnapshotView> = {}): ChromeSnapshotView {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    snapshot_id: 'snap-1',
    document_epoch: 2,
    url: 'https://example.test/page',
    origin: 'https://example.test',
    title: 'Example Page',
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    elements: [
      { ref_id: 'e1', role: 'button', name: 'Submit', tag: 'button', interactive: true, disabled: false, redacted: false, frame_id: 'f1', bounds: null },
      { ref_id: 'e2', role: 'textbox', name: 'Password', tag: 'input', interactive: true, disabled: true, redacted: true, frame_id: null, bounds: null },
      { ref_id: 'e3', role: 'heading', name: '', tag: null, interactive: false, disabled: false, redacted: false, frame_id: null, bounds: null },
    ],
    readable_text: 'Sample readable page text',
    truncated: true,
    effective_max_elements: 100,
    effective_max_text_bytes: 4096,
    truncation_reason: 'limit',
    ...overrides,
  };
}

describe('Chrome capability components', () => {
  it('ChromeSemanticInspector renders empty state, populated refs, redaction, and actions', () => {
    const onRefresh = vi.fn();
    const onClose = vi.fn();
    const onClickElement = vi.fn();

    const { rerender } = render(
      <ChromeSemanticInspector
        snapshot={null}
        canInteract={false}
        busy={false}
        onRefresh={onRefresh}
        onClose={onClose}
        onClickElement={onClickElement}
      />,
    );
    expect(screen.getByText('No snapshot loaded')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('chrome-inspector-refresh'));
    fireEvent.click(screen.getByTestId('chrome-inspector-close'));
    expect(onRefresh).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);

    rerender(
      <ChromeSemanticInspector
        snapshot={makeSnapshot()}
        canInteract={true}
        busy={false}
        onRefresh={onRefresh}
        onClose={onClose}
        onClickElement={onClickElement}
      />,
    );
    expect(screen.getByText('Truncated')).toBeInTheDocument();
    expect(screen.getByText('[redacted]')).toBeInTheDocument();
    expect(screen.getByTestId('chrome-inspector-readable-text')).toHaveTextContent('Sample readable page text');
    const clickButtons = screen.getAllByRole('button', { name: 'Click' });
    expect(clickButtons[1]).toBeDisabled();
    fireEvent.click(clickButtons[0]);
    expect(onClickElement).toHaveBeenCalledWith({
      snapshot_id: 'snap-1',
      element_ref: 'e1',
      frame_id: 'f1',
    });

    rerender(
      <ChromeSemanticInspector
        snapshot={makeSnapshot({ elements: [], readable_text: '', truncated: false })}
        canInteract={false}
        busy={false}
        onRefresh={onRefresh}
        onClose={onClose}
        onClickElement={onClickElement}
      />,
    );
    expect(screen.getByText('No elements reported in snapshot.')).toBeInTheDocument();
    expect(screen.getByTestId('chrome-inspector-readable-text')).toHaveTextContent('(empty)');
  });

  it('ChromeCreateDialog validates inputs, toggles storage, and handles submit success/failure', async () => {
    const onOpenChange = vi.fn();
    const onCreate = vi.fn().mockResolvedValueOnce({ ok: false, error: 'Create failed' }).mockResolvedValueOnce({ ok: true });

    render(
      <ChromeCreateDialog
        open={true}
        onOpenChange={onOpenChange}
        agentLabel="devbox-01"
        availability={makeAvailability()}
        busy={false}
        onCreate={onCreate}
      />,
    );

    expect(screen.getByTestId('chrome-create-mode-headful')).toBeDisabled();
    expect(screen.getByTestId('chrome-create-submit')).toBeDisabled();

    fireEvent.change(screen.getByTestId('chrome-create-name-input'), { target: { value: '   ' } });
    expect(screen.getByTestId('chrome-create-error')).toBeInTheDocument();

    fireEvent.click(screen.getByTestId('chrome-create-storage-persistent'));
    expect(screen.getByText(/requires explicit purge confirmation/i)).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('chrome-create-storage-ephemeral'));

    fireEvent.change(screen.getByTestId('chrome-create-name-input'), { target: { value: 'QA Run' } });
    fireEvent.click(screen.getByTestId('chrome-create-submit'));
    await waitFor(() => expect(screen.getByTestId('chrome-create-error')).toHaveTextContent('Create failed'));

    fireEvent.click(screen.getByTestId('chrome-create-submit'));
    await waitFor(() => expect(onOpenChange).toHaveBeenCalledWith(false));
    expect(onCreate).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByRole('checkbox', { name: /Start immediately/i }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it('ChromeCreateDialog defaults to headful when headless is unavailable', () => {
    render(
      <ChromeCreateDialog
        open={true}
        onOpenChange={vi.fn()}
        agentLabel="mac-studio"
        availability={makeAvailability({ headless_supported: false, headful_supported: true })}
        busy={false}
        onCreate={vi.fn().mockResolvedValue({ ok: true })}
      />,
    );
    expect(screen.getByTestId('chrome-create-mode-headless')).toBeDisabled();
    expect(screen.getByTestId('chrome-create-mode-headful')).not.toBeDisabled();
    fireEvent.click(screen.getByTestId('chrome-create-mode-headful'));
  });

  it('ChromeToolbar dispatches navigation and controls based on lease authority', () => {
    const handlers = {
      onBack: vi.fn(),
      onForward: vi.fn(),
      onReload: vi.fn(),
      onNavigate: vi.fn(),
      onOpenTab: vi.fn(),
      onRefreshCapture: vi.fn(),
      onToggleInspector: vi.fn(),
    };
    const { rerender } = render(
      <ChromeToolbar
        tab={makeTab()}
        canControl={false}
        canOpenTab={false}
        inspectorOpen={false}
        busy={false}
        {...handlers}
      />,
    );
    expect(screen.getByTestId('chrome-nav-back')).toBeDisabled();
    expect(screen.getByTestId('chrome-address-input')).toHaveAttribute('readonly');
    fireEvent.submit(screen.getByTestId('chrome-address-input').closest('form')!);
    expect(handlers.onNavigate).not.toHaveBeenCalled();

    rerender(
      <ChromeToolbar
        tab={makeTab()}
        canControl={true}
        canOpenTab={true}
        inspectorOpen={true}
        busy={false}
        {...handlers}
      />,
    );
    fireEvent.click(screen.getByTestId('chrome-nav-back'));
    fireEvent.click(screen.getByTestId('chrome-nav-forward'));
    fireEvent.click(screen.getByTestId('chrome-nav-reload'));
    fireEvent.click(screen.getByTestId('chrome-new-tab-btn'));
    fireEvent.click(screen.getByTestId('chrome-refresh-capture-btn'));
    fireEvent.click(screen.getByTestId('chrome-toggle-inspector-btn'));
    fireEvent.change(screen.getByTestId('chrome-address-input'), { target: { value: 'https://nession.dev' } });
    fireEvent.submit(screen.getByTestId('chrome-address-input').closest('form')!);

    expect(handlers.onBack).toHaveBeenCalledTimes(1);
    expect(handlers.onForward).toHaveBeenCalledTimes(1);
    expect(handlers.onReload).toHaveBeenCalledTimes(1);
    expect(handlers.onOpenTab).toHaveBeenCalledTimes(1);
    expect(handlers.onRefreshCapture).toHaveBeenCalledTimes(1);
    expect(handlers.onToggleInspector).toHaveBeenCalledTimes(1);
    expect(handlers.onNavigate).toHaveBeenCalledWith('https://nession.dev');
  });

  it('ChromeInstanceBar and ChromeTabStrip handle selection, lifecycle ops, and tab closing', () => {
    const managedRunning = makeInstance();
    const managedStopped = makeInstance({
      chrome_id: 'chr-2',
      display_name: 'Stopped QA',
      lifecycle: 'stopped',
      connection: 'offline',
      persistence: 'persistent',
      supported_operations: ['start', 'delete', 'purge'],
    });
    const external = makeInstance({
      chrome_id: 'chr-ext',
      display_name: 'Daily Chrome',
      ownership: 'external',
      transport: 'extension',
      supported_operations: ['stop', 'delete', 'disconnect'],
    });

    const onSelectAgent = vi.fn();
    const onSelectInstance = vi.fn();
    const onAcceptReplaced = vi.fn();
    const onOpenCreate = vi.fn();
    const onStart = vi.fn();
    const onStop = vi.fn();
    const onDelete = vi.fn();
    const onDisconnect = vi.fn();
    const onRefresh = vi.fn();
    const chromeAgents = [{
      agent_id: 'agent-1',
      display_name: 'Dev Box',
      hostname: 'devbox-01',
      ip_address: '127.0.0.1',
      port: 9000,
      status: 'online' as const,
      session_count: 1,
      last_heartbeat: new Date().toISOString(),
    }];

    const { rerender } = render(
      <ChromeInstanceBar
        activeAgentId="agent-1"
        chromeAgents={chromeAgents}
        instances={[managedRunning, managedStopped, external]}
        selectedInstance={managedRunning}
        instanceReplaced={false}
        busy={false}
        onSelectAgent={onSelectAgent}
        onSelectInstance={onSelectInstance}
        onAcceptReplaced={onAcceptReplaced}
        onRefresh={onRefresh}
        onOpenCreate={onOpenCreate}
        onStart={onStart}
        onStop={onStop}
        onDelete={onDelete}
        onDisconnect={onDisconnect}
      />,
    );

    fireEvent.click(screen.getByTestId('chrome-instance-stop-btn'));
    fireEvent.click(screen.getByTestId('chrome-instance-delete-btn'));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onDelete).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId('chrome-instance-delete-btn'));
    fireEvent.click(screen.getByRole('button', { name: /delete/i }));
    fireEvent.click(screen.getByTestId('chrome-new-instance-btn'));
    fireEvent.click(screen.getByTestId('chrome-refresh-instances-btn'));
    fireEvent.click(screen.getByTestId('chrome-instance-toggle'));
    expect(screen.getByTestId('chrome-instance-list')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('chrome-instance-item-chr-2'));
    expect(onSelectInstance).toHaveBeenCalledWith(managedStopped);
    expect(onStop).toHaveBeenCalledWith(managedRunning);
    expect(onDelete).toHaveBeenCalled();
    expect(onOpenCreate).toHaveBeenCalledTimes(1);
    expect(onRefresh).toHaveBeenCalledTimes(1);

    rerender(
      <ChromeInstanceBar
        activeAgentId="agent-1"
        chromeAgents={chromeAgents}
        instances={[managedRunning, managedStopped, external]}
        selectedInstance={managedStopped}
        instanceReplaced={true}
        busy={false}
        onSelectAgent={onSelectAgent}
        onSelectInstance={onSelectInstance}
        onAcceptReplaced={onAcceptReplaced}
        onRefresh={onRefresh}
        onOpenCreate={onOpenCreate}
        onStart={onStart}
        onStop={onStop}
        onDelete={onDelete}
        onDisconnect={onDisconnect}
      />,
    );
    fireEvent.click(screen.getByTestId('chrome-instance-start-btn'));
    expect(onStart).toHaveBeenCalledWith(managedStopped);
    fireEvent.click(screen.getByTestId('chrome-accept-replaced-btn'));
    expect(onAcceptReplaced).toHaveBeenCalledTimes(1);

    rerender(
      <ChromeInstanceBar
        activeAgentId="agent-1"
        chromeAgents={chromeAgents}
        instances={[managedRunning, managedStopped, external]}
        selectedInstance={external}
        instanceReplaced={false}
        busy={false}
        onSelectAgent={onSelectAgent}
        onSelectInstance={onSelectInstance}
        onAcceptReplaced={onAcceptReplaced}
        onRefresh={onRefresh}
        onOpenCreate={onOpenCreate}
        onStart={onStart}
        onStop={onStop}
        onDelete={onDelete}
        onDisconnect={onDisconnect}
      />,
    );
    expect(screen.queryByTestId('chrome-instance-stop-btn')).toBeNull();
    expect(screen.queryByTestId('chrome-instance-delete-btn')).toBeNull();
    fireEvent.click(screen.getByTestId('chrome-instance-disconnect-btn'));
    expect(onDisconnect).toHaveBeenCalledWith(external);

    const onSelectTab = vi.fn();
    const onCloseTab = vi.fn();
    const onOpenTab = vi.fn();
    const tab1 = makeTab({
      lease: { lease_id: 'l-ai', lease_generation: 1, holder_id: 'claude', holder_kind: 'agent', acquired_at_ms: 1, expires_at_ms: 99_999 },
    });
    const tab2 = makeTab({ handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-2' }, title: 'Docs', active: false, access: 'read_only' });
    const { rerender: rerenderStrip } = render(
      <ChromeTabStrip
        tabs={[tab1, tab2]}
        selectedTabId="tab-1"
        isExternal={false}
        canCloseTab={true}
        busy={false}
        onSelectTab={onSelectTab}
        onCloseTab={onCloseTab}
        onOpenTab={onOpenTab}
      />,
    );
    expect(screen.getByLabelText('AI active')).toBeInTheDocument();
    expect(screen.getByLabelText('Read only')).toBeInTheDocument();
    fireEvent.click(screen.getByTestId('chrome-tab-tab-2').querySelector('button')!);
    expect(onSelectTab).toHaveBeenCalledWith(tab2);
    fireEvent.click(screen.getByTestId('chrome-tab-close-tab-1'));
    expect(onCloseTab).toHaveBeenCalledWith(tab1);
    fireEvent.click(screen.getByLabelText('Open new tab'));
    expect(onOpenTab).toHaveBeenCalledTimes(1);

    rerenderStrip(
      <ChromeTabStrip
        tabs={[tab1]}
        selectedTabId="tab-1"
        isExternal={true}
        canCloseTab={true}
        busy={false}
        onSelectTab={onSelectTab}
        onCloseTab={onCloseTab}
        onOpenTab={onOpenTab}
      />,
    );
    fireEvent.click(screen.getByTestId('chrome-tab-close-tab-1'));
    expect(screen.getByTestId('chrome-external-close-confirm')).toBeInTheDocument();
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    expect(onCloseTab).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByTestId('chrome-tab-close-tab-1'));
    fireEvent.click(screen.getByTestId('chrome-external-close-confirm-btn'));
    expect(onCloseTab).toHaveBeenCalledTimes(2);
  });

  it('ChromeInstanceBar renders empty list message when no instances exist', () => {
    render(
      <ChromeInstanceBar
        activeAgentId="agent-1"
        chromeAgents={[]}
        instances={[]}
        selectedInstance={null}
        instanceReplaced={false}
        busy={false}
        onSelectAgent={vi.fn()}
        onSelectInstance={vi.fn()}
        onAcceptReplaced={vi.fn()}
        onRefresh={vi.fn()}
        onOpenCreate={vi.fn()}
        onStart={vi.fn()}
        onStop={vi.fn()}
        onDelete={vi.fn()}
        onDisconnect={vi.fn()}
      />,
    );
    fireEvent.click(screen.getByTestId('chrome-instance-toggle'));
    expect(screen.getByText(/No Chrome instances registered on this Agent/i)).toBeInTheDocument();
  });
});
