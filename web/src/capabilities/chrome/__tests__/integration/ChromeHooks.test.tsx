import { act, renderHook, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { ChromeClient } from '../../ChromePlugin';
import type { ChromeInstanceView, ChromeLeaseView, ChromeRuntimeAvailability, ChromeTabView } from '../../contracts';
import { useChromeActions } from '../../hooks/useChromeActions';
import { useChromeStream } from '../../hooks/useChromeStream';
import type { ChromeInputGuardResult } from '../../model';

function makeAvailability(): ChromeRuntimeAvailability {
  return {
    executable_found: true,
    executable_version: '136.0',
    headless_supported: true,
    headful_supported: false,
    sandbox_supported: true,
    issues: [],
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
    diagnostics: { pid: 1, started_at_ms: 1000, executable_version: '136.0', sandbox_enabled: true, last_error: null },
    ...overrides,
  };
}

function makeTab(overrides: Partial<ChromeTabView> = {}): ChromeTabView {
  return {
    handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
    url: 'https://example.test',
    origin: 'https://example.test',
    title: 'Example',
    active: true,
    access: 'interactive',
    tab_ownership: 'manual',
    document_epoch: 1,
    lease: null,
    viewport: { width: 1280, height: 720, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
    ...overrides,
  };
}

function makeLease(): ChromeLeaseView {
  return {
    lease_id: 'lease-1',
    lease_generation: 2,
    holder_id: 'human-1',
    holder_kind: 'human',
    acquired_at_ms: 1000,
    expires_at_ms: 99_999,
  };
}

function makeClient(overrides: Partial<ChromeClient> = {}): ChromeClient {
  return {
    supportsUnit: vi.fn().mockReturnValue(true),
    list: vi.fn(),
    status: vi.fn(),
    create: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', instance: makeInstance() }),
    start: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1' }),
    stop: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1' }),
    delete: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', purged: true }),
    disconnect: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1' }),
    tabs: vi.fn(),
    tabOpen: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', tab: makeTab() }),
    tabClose: vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1', closed: true }),
    tabActivate: vi.fn(),
    navigate: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    reload: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    back: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    forward: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    snapshot: vi.fn(),
    screenshot: vi.fn().mockResolvedValue({
      outcome: 'ok',
      screenshot: {
        handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
        document_epoch: 1,
        mime_type: 'image/png',
        width_px: 800,
        height_px: 600,
        byte_length: 12,
        viewport: { width: 800, height: 600, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
        image_b64: 'AAAA',
      },
    }),
    click: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    typeText: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    press: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    scroll: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    selectOption: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    leaseAcquire: vi.fn(),
    leaseRelease: vi.fn(),
    viewSubscribe: vi.fn().mockResolvedValue({ outcome: 'unsupported', subscription_id: null }),
    viewUnsubscribe: vi.fn().mockResolvedValue({ outcome: 'ok' }),
    viewFrame: vi.fn().mockResolvedValue({ outcome: 'ok', active: false, dropped_frames: 0 }),
    events: vi.fn().mockResolvedValue({ outcome: 'ok', latest_seq: 0, events: [] }),
    authStatus: vi.fn(),
    ...overrides,
  };
}

describe('useChromeActions and useChromeStream hooks', () => {
  it('executes page mutations when inputGuard allows and blocks when denied', async () => {
    const client = makeClient();
    const onOutcome = vi.fn().mockReturnValue(true);
    const onFailure = vi.fn();
    const allowed: ChromeInputGuardResult = { allowed: true };

    const { result } = renderHook(() =>
      useChromeActions({
        client,
        activeAgentId: 'agent-1',
        availability: makeAvailability(),
        selectedInstance: makeInstance(),
        selectedTab: makeTab(),
        effectiveLease: makeLease(),
        inputGuard: allowed,
        onOutcome,
        onFailure,
        onRefreshInstances: vi.fn().mockResolvedValue(undefined),
        onRefreshTabs: vi.fn(),
        onSelectInstance: vi.fn(),
        onTabOpened: vi.fn(),
        onTabClosed: vi.fn(),
        onInstanceStopped: vi.fn(),
        onInstanceDeleted: vi.fn(),
        onInstanceDisconnected: vi.fn(),
      }),
    );

    await act(async () => {
      expect(await result.current.navigate('example.test')).toBe(true);
      expect(await result.current.goBack()).toBe(true);
      expect(await result.current.goForward()).toBe(true);
      expect(await result.current.reloadPage(true)).toBe(true);
      expect(await result.current.clickCoordinate({ x: 10, y: 20, frame_seq: 1, viewport_width: 800, viewport_height: 600, device_scale_factor: 1 })).toBe(true);
      expect(await result.current.typeText('hello', true)).toBe(true);
      expect(await result.current.pressKey('Enter', ['Control'])).toBe(true);
      expect(await result.current.scrollViewport(0, 100, 10, 20)).toBe(true);
      expect(await result.current.openNewTab('https://example.test')).toBe(true);
      expect(await result.current.closeTab(makeTab())).toBe(true);
    });
    expect(client.navigate).toHaveBeenCalledTimes(1);
    expect(client.back).toHaveBeenCalledTimes(1);
    expect(client.forward).toHaveBeenCalledTimes(1);
    expect(client.reload).toHaveBeenCalledTimes(1);
    expect(client.click).toHaveBeenCalledTimes(1);
    expect(client.typeText).toHaveBeenCalledTimes(1);
    expect(client.press).toHaveBeenCalledTimes(1);
    expect(client.scroll).toHaveBeenCalledTimes(1);
    expect(client.tabOpen).toHaveBeenCalledTimes(1);
    expect(client.tabClose).toHaveBeenCalledTimes(1);

    const denied = renderHook(() =>
      useChromeActions({
        client: makeClient(),
        activeAgentId: 'agent-1',
        availability: makeAvailability(),
        selectedInstance: makeInstance(),
        selectedTab: makeTab(),
        effectiveLease: null,
        inputGuard: { allowed: false, reason: 'observing', message: 'Observe only' },
        onOutcome,
        onFailure,
        onRefreshInstances: vi.fn().mockResolvedValue(undefined),
        onRefreshTabs: vi.fn(),
        onSelectInstance: vi.fn(),
        onTabOpened: vi.fn(),
        onTabClosed: vi.fn(),
        onInstanceStopped: vi.fn(),
        onInstanceDeleted: vi.fn(),
        onInstanceDisconnected: vi.fn(),
      }),
    );
    await act(async () => {
      expect(await denied.result.current.navigate('https://example.test')).toBe(false);
      expect(await denied.result.current.goBack()).toBe(false);
      expect(await denied.result.current.closeTab(makeTab())).toBe(false);
    });
    expect(onFailure).toHaveBeenCalled();
  });

  it('executes managed lifecycle actions, guards external instances, and surfaces failures', async () => {
    const client = makeClient();
    const onFailure = vi.fn();
    const onRefreshInstances = vi.fn().mockResolvedValue(undefined);
    const onSelectInstance = vi.fn();
    const onInstanceStopped = vi.fn();
    const onInstanceDeleted = vi.fn();
    const onInstanceDisconnected = vi.fn();
    const ext = makeInstance({ ownership: 'external', transport: 'extension' });
    const managed = makeInstance();

    const { result } = renderHook(() =>
      useChromeActions({
        client,
        activeAgentId: 'agent-1',
        availability: makeAvailability(),
        selectedInstance: managed,
        selectedTab: makeTab(),
        effectiveLease: makeLease(),
        inputGuard: { allowed: true },
        onOutcome: vi.fn().mockReturnValue(true),
        onFailure,
        onRefreshInstances,
        onRefreshTabs: vi.fn(),
        onSelectInstance,
        onTabOpened: vi.fn(),
        onTabClosed: vi.fn(),
        onInstanceStopped,
        onInstanceDeleted,
        onInstanceDisconnected,
      }),
    );

    await act(async () => {
      const created = await result.current.createManagedInstance({ displayName: 'QA', mode: 'headless', persistence: 'ephemeral', autoStart: true });
      expect(created.ok).toBe(true);
      expect(await result.current.startInstance(managed)).toBe(true);
      expect(await result.current.stopInstance(managed)).toBe(true);
      expect(await result.current.deleteInstance(managed, true)).toBe(true);
      expect(await result.current.disconnectInstance(ext)).toBe(true);

      // External instances cannot be started, stopped, or deleted.
      expect(await result.current.startInstance(ext)).toBe(false);
      expect(await result.current.stopInstance(ext)).toBe(false);
      expect(await result.current.deleteInstance(ext, true)).toBe(false);

      // Invalid create draft fails without hitting client.
      const invalid = await result.current.createManagedInstance({ displayName: '  ', mode: 'headless', persistence: 'ephemeral', autoStart: true });
      expect(invalid.ok).toBe(false);
    });
    expect(onSelectInstance).toHaveBeenCalledTimes(1);
    expect(onInstanceStopped).toHaveBeenCalledWith('chr-1');
    expect(onInstanceDeleted).toHaveBeenCalledWith('chr-1');
    expect(onInstanceDisconnected).toHaveBeenCalledWith('chr-1');

    const failClient = makeClient({
      create: vi.fn().mockResolvedValue({ outcome: 'unavailable', error: 'no chrome' }),
      start: vi.fn().mockResolvedValue({ outcome: 'offline', error: 'down' }),
      stop: vi.fn().mockResolvedValue({ outcome: 'conflict', error: 'busy' }),
      delete: vi.fn().mockResolvedValue({ outcome: 'confirmation_required', error: 'confirm' }),
      disconnect: vi.fn().mockResolvedValue({ outcome: 'not_found', error: 'gone' }),
      tabOpen: vi.fn().mockResolvedValue({ outcome: 'unsupported', error: 'chrome_extension_upgrade_required' }),
    });
    const failed = renderHook(() =>
      useChromeActions({
        client: failClient,
        activeAgentId: 'agent-1',
        availability: makeAvailability(),
        selectedInstance: managed,
        selectedTab: makeTab(),
        effectiveLease: makeLease(),
        inputGuard: { allowed: true },
        onOutcome: vi.fn().mockReturnValue(false),
        onFailure,
        onRefreshInstances,
        onRefreshTabs: vi.fn(),
        onSelectInstance,
        onTabOpened: vi.fn(),
        onTabClosed: vi.fn(),
        onInstanceStopped,
        onInstanceDeleted,
        onInstanceDisconnected,
      }),
    );
    await act(async () => {
      expect((await failed.result.current.createManagedInstance({ displayName: 'QA', mode: 'headless', persistence: 'ephemeral', autoStart: true })).ok).toBe(false);
      expect(await failed.result.current.startInstance(managed)).toBe(false);
      expect(await failed.result.current.stopInstance(managed)).toBe(false);
      expect(await failed.result.current.deleteInstance(managed, false)).toBe(false);
      expect(await failed.result.current.disconnectInstance(ext)).toBe(false);
      expect(await failed.result.current.openNewTab('https://example.test')).toBe(false);
    });
    expect(onFailure).toHaveBeenCalledWith(expect.objectContaining({ title: 'Chrome extension upgrade required' }));
  });

  it('falls back to screenshot when viewSubscribe is unsupported and clears frame on access_revoked event', async () => {
    const client = makeClient();
    const onFailure = vi.fn();
    const onRevokedOrDisconnected = vi.fn();
    const onInvalidateTabs = vi.fn();
    const selectedInstance = makeInstance();
    const selectedTab = makeTab();
    const { result, unmount } = renderHook(() =>
      useChromeStream({
        client,
        activeAgentId: 'agent-1',
        selectedInstance,
        selectedTab,
        isPageVisible: true,
        documentHidden: false,
        instanceReplaced: false,
        setFailure: onFailure,
        onRevokedOrDisconnected,
        onInvalidateTabs,
      }),
    );
    await waitFor(() => expect(result.current.streamStatus.mode).toBe('screenshot_refresh'));
    expect(result.current.frame?.frame_seq).toBe(1);
    unmount();

    const revokedCallback = vi.fn();
    let frameCalls = 0;
    const streamClient = makeClient({
      viewSubscribe: vi.fn().mockResolvedValue({
        outcome: 'ok',
        subscription_id: 'sub-1',
        mode: 'screencast',
        initial_frame: {
          handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
          subscription_id: 'sub-1',
          mode: 'screencast',
          document_epoch: 1,
          frame_seq: 1,
          timestamp_ms: 1000,
          mime_type: 'image/png',
          width_px: 800,
          height_px: 600,
          byte_length: 10,
          viewport: { width: 800, height: 600, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
          image_b64: 'AAAA',
        },
      }),
      viewFrame: vi.fn().mockImplementation(async () => {
        frameCalls += 1;
        return {
          outcome: 'ok',
          active: frameCalls === 1,
          dropped_frames: 1,
          frame: {
            handle: { chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1' },
            subscription_id: 'sub-1',
            mode: 'screencast',
            document_epoch: 1,
            frame_seq: frameCalls + 1,
            timestamp_ms: 1001,
            mime_type: 'image/png',
            width_px: 800,
            height_px: 600,
            byte_length: 10,
            viewport: { width: 800, height: 600, scroll_x: 0, scroll_y: 0, device_scale_factor: 1 },
            image_b64: 'BBBB',
          },
        };
      }),
      events: vi.fn().mockResolvedValue({
        outcome: 'ok',
        latest_seq: 1,
        events: [{ seq: 1, timestamp_ms: 1002, chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1', kind: 'access_revoked', detail: 'revoked' }],
      }),
    });
    const revFailure = vi.fn();
    const revInvalidate = vi.fn();
    const rev = renderHook(() =>
      useChromeStream({
        client: streamClient,
        activeAgentId: 'agent-1',
        selectedInstance,
        selectedTab,
        isPageVisible: true,
        documentHidden: false,
        instanceReplaced: false,
        setFailure: revFailure,
        onRevokedOrDisconnected: revokedCallback,
        onInvalidateTabs: revInvalidate,
      }),
    );
    await waitFor(() => expect(rev.result.current.streamStatus.revoked).toBe(true));
    expect(rev.result.current.frame).toBeNull();
    expect(revokedCallback).toHaveBeenCalledTimes(1);
    rev.unmount();
    expect(streamClient.viewUnsubscribe).toHaveBeenCalled();
  });

  it('handles instance_disconnected, tab_updated, non-ok viewFrame, and transport errors in useChromeStream', async () => {
    const selectedInstance = makeInstance();
    const selectedTab = makeTab();
    const onRevoked = vi.fn();
    const onInvalidate = vi.fn();
    const setFailure = vi.fn();

    let evCalls = 0;
    const discClient = makeClient({
      viewSubscribe: vi.fn().mockResolvedValue({ outcome: 'ok', subscription_id: 'sub-d', mode: 'screencast' }),
      viewFrame: vi.fn().mockResolvedValue({ outcome: 'ok', active: true, dropped_frames: 0 }),
      events: vi.fn().mockImplementation(async () => {
        evCalls += 1;
        if (evCalls === 1) {
          return { outcome: 'ok', latest_seq: 1, events: [{ seq: 1, timestamp_ms: 1, chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: 'tab-1', kind: 'tab_updated', detail: 'u' }] };
        }
        return { outcome: 'ok', latest_seq: 2, events: [{ seq: 2, timestamp_ms: 2, chrome_id: 'chr-1', instance_id: 'inst-1', tab_id: null, kind: 'instance_disconnected', detail: 'gone' }] };
      }),
    });
    const d = renderHook(() =>
      useChromeStream({
        client: discClient, activeAgentId: 'agent-1', selectedInstance, selectedTab,
        isPageVisible: true, documentHidden: false, instanceReplaced: false,
        setFailure, onRevokedOrDisconnected: onRevoked, onInvalidateTabs: onInvalidate,
      }),
    );
    await waitFor(() => expect(d.result.current.streamStatus.endedReason).toBe('instance_disconnected'));
    expect(onInvalidate).toHaveBeenCalled();
    expect(onRevoked).toHaveBeenCalled();
    d.unmount();

    const frameErrClient = makeClient({
      viewSubscribe: vi.fn().mockResolvedValue({ outcome: 'ok', subscription_id: 'sub-f', mode: 'screencast' }),
      viewFrame: vi.fn().mockResolvedValue({ outcome: 'permission_denied', error: 'revoked', ended_reason: 'denied', active: false, dropped_frames: 0 }),
    });
    const f = renderHook(() =>
      useChromeStream({
        client: frameErrClient, activeAgentId: 'agent-1', selectedInstance, selectedTab,
        isPageVisible: true, documentHidden: false, instanceReplaced: false,
        setFailure, onRevokedOrDisconnected: vi.fn(), onInvalidateTabs: vi.fn(),
      }),
    );
    await waitFor(() => expect(f.result.current.streamStatus.revoked).toBe(true));
    f.unmount();

    const throwClient = makeClient({
      viewSubscribe: vi.fn().mockRejectedValue(new Error('socket lost')),
    });
    const t = renderHook(() =>
      useChromeStream({
        client: throwClient, activeAgentId: 'agent-1', selectedInstance, selectedTab,
        isPageVisible: true, documentHidden: false, instanceReplaced: false,
        setFailure, onRevokedOrDisconnected: vi.fn(), onInvalidateTabs: vi.fn(),
      }),
    );
    await waitFor(() => expect(t.result.current.streamStatus.endedReason).toBe('transport_error'));
    expect(setFailure).toHaveBeenCalledWith(expect.objectContaining({ title: 'View stream interrupted' }));
    t.unmount();

    const deniedSubClient = makeClient({
      viewSubscribe: vi.fn().mockResolvedValue({ outcome: 'permission_denied', subscription_id: null, error: 'denied' }),
    });
    const ds = renderHook(() =>
      useChromeStream({
        client: deniedSubClient, activeAgentId: 'agent-1', selectedInstance, selectedTab,
        isPageVisible: true, documentHidden: false, instanceReplaced: false,
        setFailure, onRevokedOrDisconnected: vi.fn(), onInvalidateTabs: vi.fn(),
      }),
    );
    await waitFor(() => expect(ds.result.current.streamStatus.revoked).toBe(true));
    ds.unmount();
  });
});
