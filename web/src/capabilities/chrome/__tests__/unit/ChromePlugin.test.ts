import { describe, expect, it, vi } from 'vitest';
import { ProtocolDirectory } from '@/platform/protocol';
import type { PluginSurface } from '@/platform/socket/types';
import { ChromePlugin } from '../../ChromePlugin';
import { CHROME_AUTOMATION_UNITS } from '../../contracts';

function makePlugin(advertisedUnits: string[]) {
  const protocols = new ProtocolDirectory();
  const unitMap: Record<string, { versions: number[] }> = {};
  for (const unit of advertisedUnits) {
    unitMap[unit] = { versions: [1] };
  }
  protocols.publish(new Map([['agent-1', { provider: 'agent-1', protocols: unitMap }]]));

  const request = vi.fn().mockResolvedValue({ outcome: 'ok', agent_id: 'agent-1' });
  const surface = {
    request,
    protocols,
    send: vi.fn(),
    subscribe: vi.fn(() => () => {}),
  } as unknown as PluginSurface;

  const plugin = new ChromePlugin();
  plugin.install(surface);
  return { plugin, request };
}

describe('ChromePlugin', () => {
  it('addresses lifecycle and automation v1 units with exact wire names and contract_version', async () => {
    const allUnits = [
      'chrome.list', 'chrome.status', 'chrome.create', 'chrome.start', 'chrome.stop', 'chrome.delete', 'chrome.disconnect',
      ...Object.values(CHROME_AUTOMATION_UNITS),
    ];
    const { plugin, request } = makePlugin(allUnits);

    expect(plugin.supportsUnit('agent-1', 'chrome.tabs')).toBe(true);
    expect(plugin.supportsUnit('agent-2', 'chrome.tabs')).toBe(false);

    await plugin.list({ agent_id: 'agent-1' });
    await plugin.tabs({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1' });
    await plugin.leaseAcquire({
      agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1',
      holder_id: 'human-1', holder_kind: 'human', takeover: false,
    });
    await plugin.viewSubscribe({
      agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1',
    });
    await plugin.viewUnsubscribe({
      agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', subscription_id: 'sub-1',
    });

    expect(request).toHaveBeenNthCalledWith(1, 'chrome.list', expect.objectContaining({ agent_id: 'agent-1', contract_version: 1 }));
    expect(request).toHaveBeenNthCalledWith(2, 'chrome.tabs', expect.objectContaining({ chrome_id: 'c1', expected_instance_id: 'i1', contract_version: 1 }));
    expect(request).toHaveBeenNthCalledWith(3, 'chrome.lease-acquire', expect.objectContaining({ holder_kind: 'human', takeover: false, contract_version: 1 }));
    expect(request).toHaveBeenNthCalledWith(4, 'chrome.view-subscribe', expect.objectContaining({ tab_id: 't1', contract_version: 1 }));
    expect(request).toHaveBeenNthCalledWith(5, 'chrome.view-unsubscribe', expect.objectContaining({ subscription_id: 'sub-1', contract_version: 1 }));
  });

  it('addresses read-only remote access status v1 unit with exact wire name and contract_version', async () => {
    const allUnits = [
      'chrome.list', 'chrome.status', 'chrome.create', 'chrome.start', 'chrome.stop', 'chrome.delete', 'chrome.disconnect',
      ...Object.values(CHROME_AUTOMATION_UNITS),
    ];
    const { plugin, request } = makePlugin(allUnits);

    await plugin.authStatus({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1' });

    expect(request).toHaveBeenCalledTimes(1);
    expect(request).toHaveBeenNthCalledWith(1, 'chrome.auth-status', expect.objectContaining({ agent_id: 'agent-1', chrome_id: 'c1', contract_version: 1 }));
  });

  it('dispatches all remaining lifecycle, tab, navigation, input, lease, stream, and event units', async () => {
    const allUnits = [
      'chrome.list', 'chrome.status', 'chrome.create', 'chrome.start', 'chrome.stop', 'chrome.delete', 'chrome.disconnect',
      ...Object.values(CHROME_AUTOMATION_UNITS),
    ];
    const { plugin, request } = makePlugin(allUnits);

    await plugin.status({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1' });
    await plugin.create({ agent_id: 'agent-1', display_name: 'QA', mode: 'headless', persistence: 'ephemeral', auto_start: true });
    await plugin.start({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1' });
    await plugin.stop({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1' });
    await plugin.delete({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', confirm_purge: true });
    await plugin.disconnect({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1' });
    await plugin.tabOpen({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', url: 'https://example.test', activate: true });
    await plugin.tabClose({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', lease_id: 'l1', lease_generation: 1 });
    await plugin.tabActivate({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1' });
    await plugin.navigate({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', expected_document_epoch: 1, url: 'https://example.test', lease_id: 'l1', lease_generation: 1 });
    await plugin.reload({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', expected_document_epoch: 1, lease_id: 'l1', lease_generation: 1, ignore_cache: false });
    await plugin.back({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', expected_document_epoch: 1, lease_id: 'l1', lease_generation: 1 });
    await plugin.forward({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', expected_document_epoch: 1, lease_id: 'l1', lease_generation: 1 });
    await plugin.snapshot({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1' });
    await plugin.screenshot({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', full_page: false });
    await plugin.click({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', expected_document_epoch: 1, lease_id: 'l1', lease_generation: 1, target: { coordinate: { x: 1, y: 2, frame_seq: 1, viewport_width: 800, viewport_height: 600, device_scale_factor: 1 } } });
    await plugin.typeText({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', expected_document_epoch: 1, lease_id: 'l1', lease_generation: 1, text: 'hi', clear: false, submit: false });
    await plugin.press({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', expected_document_epoch: 1, lease_id: 'l1', lease_generation: 1, key: 'Enter', modifiers: [] });
    await plugin.scroll({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', expected_document_epoch: 1, lease_id: 'l1', lease_generation: 1, delta_x: 0, delta_y: 120 });
    await plugin.leaseRelease({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', lease_id: 'l1', lease_generation: 1 });
    await plugin.viewFrame({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', tab_id: 't1', subscription_id: 's1' });
    await plugin.events({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1' });

    expect(request).toHaveBeenCalledTimes(22);
    expect(request).toHaveBeenCalledWith('chrome.delete', expect.objectContaining({ confirm_purge: true, contract_version: 1 }));
    expect(request).toHaveBeenCalledWith('chrome.type', expect.objectContaining({ text: 'hi', contract_version: 1 }));
    expect(request).toHaveBeenCalledWith('chrome.events', expect.objectContaining({ agent_id: 'agent-1', contract_version: 1 }));
  });

  it('guards disconnected plugin calls and ignores stale uninstall callbacks', () => {
    const plugin = new ChromePlugin();
    expect(plugin.supportsUnit('agent-1', 'chrome.list')).toBe(false);
    expect(() => plugin.list({ agent_id: 'agent-1' })).toThrow('Chrome transport is not connected');

    const surface = {
      request: vi.fn(),
      protocols: new ProtocolDirectory(),
      send: vi.fn(),
      subscribe: vi.fn(() => () => {}),
    } as unknown as PluginSurface;

    const uninstall1 = plugin.install(surface);
    const uninstall2 = plugin.install(surface);
    uninstall1();
    expect(plugin.supportsUnit('agent-1', 'chrome.list')).toBe(false);
    uninstall2();
    expect(() => plugin.list({ agent_id: 'agent-1' })).toThrow('Chrome transport is not connected');
  });
});
