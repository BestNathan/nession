import { describe, expect, it, vi } from 'vitest';
import { CodingAgentPlugin } from '@/capabilities/coding-agent/CodingAgentPlugin';
import { PROTOCOL, VERSION, WIRE } from '@/generated/protocol/coding-agent/agent-coding-agent-status/v1';
import * as registry from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v2';
import * as history from '@/generated/protocol/coding-agent/agent-coding-agent-conversations/v2';
import { ProtocolDirectory } from '@/platform/protocol';
import type { PluginSurface } from '@/platform/socket/types';

function setup() {
  const protocols = new ProtocolDirectory();
  const response = { contract_version: VERSION, result: [] };
  const recordRequest = vi.fn<(wire: string, payload: Record<string, unknown>) => void>();
  const connection: PluginSurface = {
    connectionState: 'connected',
    protocols,
    request: async <T>(wire: string, payload: Record<string, unknown>) => {
      recordRequest(wire, payload);
      return response as T;
    },
    send: vi.fn(),
    subscribe: () => () => {},
    onBinary: () => () => {},
    waitForConnection: async () => {},
    onConnectionStateChange: () => () => {},
  };
  const plugin = new CodingAgentPlugin();
  const uninstall = plugin.install(connection);
  return { protocols, recordRequest, plugin, uninstall, response };
}

describe('Coding Agent protocol client', () => {
  const target = { agent_id: 'owner', session: 'work' };

  it('addresses the negotiated version to the explicit owner', async () => {
    const { protocols, recordRequest, plugin, response } = setup();
    protocols.publish(new Map([[target.agent_id, {
      provider: target.agent_id,
      protocols: { [PROTOCOL]: { versions: [VERSION] } },
    }]]));
    await expect(plugin.status(target)).resolves.toEqual(response);
    expect(recordRequest).toHaveBeenCalledExactlyOnceWith(WIRE, { ...target, contract_version: VERSION });
  });

  it('uses v2 for registry and history reads without a Session', async () => {
    const { protocols, recordRequest, plugin, response } = setup();
    protocols.publish(new Map([[target.agent_id, {
      provider: target.agent_id,
      protocols: {
        [registry.PROTOCOL]: { versions: [1, registry.VERSION] },
        [history.PROTOCOL]: { versions: [1, history.VERSION] },
      },
    }]]));
    response.contract_version = registry.VERSION;
    const owner = { agent_id: target.agent_id };
    await expect(plugin.providers(owner)).resolves.toEqual(response);
    response.contract_version = history.VERSION;
    const selection = { ...owner, provider_id: 'fixture' };
    await expect(plugin.conversations(selection)).resolves.toEqual(response);
    expect(recordRequest).toHaveBeenNthCalledWith(1, registry.WIRE, {
      ...owner, contract_version: registry.VERSION,
    });
    expect(recordRequest).toHaveBeenNthCalledWith(2, history.WIRE, {
      ...selection, contract_version: history.VERSION,
    });
  });

  it('refuses unknown and older manifests without sending an unversioned request', async () => {
    const { protocols, recordRequest, plugin, uninstall } = setup();
    await expect(plugin.status(target)).rejects.toThrow('protocol directory');
    protocols.publish(new Map([[target.agent_id, {
      provider: target.agent_id,
      protocols: {},
    }]]));
    await expect(plugin.status(target)).rejects.toThrow('does not advertise');
    uninstall();
    await expect(plugin.status(target)).rejects.toThrow('connection');
    expect(recordRequest).not.toHaveBeenCalled();
  });
});
