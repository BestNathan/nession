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

  it('addresses remote authorization v1 units with exact wire names and contract_version', async () => {
    const allUnits = [
      'chrome.list', 'chrome.status', 'chrome.create', 'chrome.start', 'chrome.stop', 'chrome.delete', 'chrome.disconnect',
      ...Object.values(CHROME_AUTOMATION_UNITS),
    ];
    const { plugin, request } = makePlugin(allUnits);

    await plugin.authStatus({ agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1' });
    await plugin.authRequest({
      agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1',
      origin: 'https://fixture.example', purpose: 'Read checks', scope: 'read_and_navigate', task_id: 'task-1',
    });
    await plugin.authDecide({
      agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1',
      auth_request_id: 'req-1', nonce: 'n-1', origin: 'https://fixture.example', scope: 'read_and_navigate', decision: 'allow_once',
    });
    await plugin.authRevoke({
      agent_id: 'agent-1', chrome_id: 'c1', expected_instance_id: 'i1', origin: 'https://fixture.example', reason: 'done',
    });

    expect(request).toHaveBeenNthCalledWith(1, 'chrome.auth-status', expect.objectContaining({ agent_id: 'agent-1', chrome_id: 'c1', contract_version: 1 }));
    expect(request).toHaveBeenNthCalledWith(2, 'chrome.auth-request', expect.objectContaining({ origin: 'https://fixture.example', scope: 'read_and_navigate', contract_version: 1 }));
    expect(request).toHaveBeenNthCalledWith(3, 'chrome.auth-decide', expect.objectContaining({ auth_request_id: 'req-1', decision: 'allow_once', contract_version: 1 }));
    expect(request).toHaveBeenNthCalledWith(4, 'chrome.auth-revoke', expect.objectContaining({ origin: 'https://fixture.example', contract_version: 1 }));
  });
});
