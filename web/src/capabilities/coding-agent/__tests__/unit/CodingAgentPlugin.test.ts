import { describe, expect, it, vi } from 'vitest';
import { CodingAgentPlugin, CodingAgentRefusal } from '@/capabilities/coding-agent/CodingAgentPlugin';
import { PROTOCOL, VERSION, WIRE } from '@/generated/protocol/coding-agent/agent-coding-agent-status/v1';
import * as registry from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v2';
import * as history from '@/generated/protocol/coding-agent/agent-coding-agent-conversations/v2';
import * as providersV3 from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v3';
import * as statusV2 from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import * as conversationsV3 from '@/generated/protocol/coding-agent/agent-coding-agent-conversations/v3';
import * as messagesV3 from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';
import * as changesV1 from '@/generated/protocol/coding-agent/agent-coding-agent-changes/v1';
import * as permissionsV1 from '@/generated/protocol/coding-agent/agent-coding-agent-permissions/v1';
import * as receiptV1 from '@/generated/protocol/coding-agent/agent-coding-agent-receipt/v1';
import * as enterV2 from '@/generated/protocol/coding-agent/agent-coding-agent-enter/v2';
import * as submitV2 from '@/generated/protocol/coding-agent/agent-coding-agent-submit/v2';
import * as cancelV2 from '@/generated/protocol/coding-agent/agent-coding-agent-cancel/v2';
import * as exitV2 from '@/generated/protocol/coding-agent/agent-coding-agent-exit/v2';
import * as permissionRespondV1 from '@/generated/protocol/coding-agent/agent-coding-agent-permission-respond/v1';
import * as eventsSubscribeV1 from '@/generated/protocol/coding-agent/agent-coding-agent-events-subscribe/v1';
import { ProtocolDirectory } from '@/platform/protocol';
import type { ConnectionState, PluginSurface } from '@/platform/socket/types';

function setup() {
  const protocols = new ProtocolDirectory();
  let currentState: ConnectionState = 'connected';
  const listeners = new Set<(state: ConnectionState) => void>();
  const response: Record<string, unknown> = { contract_version: VERSION, result: [] };
  const recordRequest = vi.fn<(wire: string, payload: Record<string, unknown>) => void>();
  const connection: PluginSurface = {
    get connectionState() {
      return currentState;
    },
    protocols,
    request: async <T>(wire: string, payload: Record<string, unknown>) => {
      recordRequest(wire, payload);
      return response as T;
    },
    send: vi.fn(),
    subscribe: () => () => {},
    onBinary: () => () => {},
    waitForConnection: async () => {},
    onConnectionStateChange: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
  const emitState = (state: ConnectionState) => {
    currentState = state;
    for (const listener of listeners) {
      listener(state);
    }
  };
  const plugin = new CodingAgentPlugin();
  const uninstall = plugin.install(connection);
  return { protocols, recordRequest, plugin, uninstall, response, emitState };
}

describe('Coding Agent protocol client', () => {
  const target = { agent_id: 'owner', session: 'work' };
  const sessionRef = { agent_id: 'owner', session: 'work', session_instance_id: 'inst-1' };
  const convRef = {
    scope: { agent_id: 'owner', provider_id: 'claude-code', storage_scope_id: 'scope-1' },
    provider_conversation_id: 'conv-1',
  };
  const envelope = {
    request_id: 'req-1',
    operation: 'submit_text' as const,
    session_ref: sessionRef,
    expected_session_instance_id: 'inst-1',
    provider_id: 'claude-code',
  };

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

  it('dispatches all 13 unified P0 contract versions accurately', async () => {
    const { protocols, recordRequest, plugin, response } = setup();
    protocols.publish(new Map([[target.agent_id, {
      provider: target.agent_id,
      protocols: {
        [providersV3.PROTOCOL]: { versions: [1, 2, providersV3.VERSION] },
        [statusV2.PROTOCOL]: { versions: [1, statusV2.VERSION] },
        [conversationsV3.PROTOCOL]: { versions: [1, 2, conversationsV3.VERSION] },
        [messagesV3.PROTOCOL]: { versions: [1, 2, messagesV3.VERSION] },
        [changesV1.PROTOCOL]: { versions: [changesV1.VERSION] },
        [permissionsV1.PROTOCOL]: { versions: [permissionsV1.VERSION] },
        [receiptV1.PROTOCOL]: { versions: [receiptV1.VERSION] },
        [enterV2.PROTOCOL]: { versions: [1, enterV2.VERSION] },
        [submitV2.PROTOCOL]: { versions: [1, submitV2.VERSION] },
        [cancelV2.PROTOCOL]: { versions: [1, cancelV2.VERSION] },
        [exitV2.PROTOCOL]: { versions: [1, exitV2.VERSION] },
        [permissionRespondV1.PROTOCOL]: { versions: [permissionRespondV1.VERSION] },
        [eventsSubscribeV1.PROTOCOL]: { versions: [eventsSubscribeV1.VERSION] },
      },
    }]]));

    expect(plugin.supportsUnifiedProtocol(target.agent_id)).toBe(true);

    const calls: Array<{ mod: { WIRE: string; VERSION: number }; run: () => Promise<unknown> }> = [
      { mod: providersV3, run: () => plugin.providersV3({ agent_id: 'owner' }) },
      { mod: statusV2, run: () => plugin.statusV2({ agent_id: 'owner', session_ref: sessionRef }) },
      { mod: conversationsV3, run: () => plugin.conversationsV3({ agent_id: 'owner', provider_id: 'claude-code' }) },
      { mod: messagesV3, run: () => plugin.messagesV3({ agent_id: 'owner', conversation_ref: convRef }) },
      {
        mod: changesV1,
        run: () => plugin.changesV1({
          agent_id: 'owner',
          scope: { scope_kind: 'conversation', conversation_ref: convRef },
          after_epoch: 'ep-1',
          after_seq: 0,
        }),
      },
      {
        mod: permissionsV1,
        run: () => plugin.permissionsV1({ agent_id: 'owner', session_ref: sessionRef, include_resolved: true }),
      },
      {
        mod: receiptV1,
        run: () => plugin.receiptV1({ agent_id: 'owner', session_ref: sessionRef, operation_request_id: 'req-1' }),
      },
      {
        mod: enterV2,
        run: () => plugin.enterV2({ agent_id: 'owner', envelope: { ...envelope, operation: 'enter_new' }, mode: { mode: 'new' } }),
      },
      {
        mod: submitV2,
        run: () => plugin.submitV2({ agent_id: 'owner', envelope, blocks: [{ block_kind: 'text', text: 'hi' }] }),
      },
      {
        mod: cancelV2,
        run: () => plugin.cancelV2({ agent_id: 'owner', envelope: { ...envelope, operation: 'cancel' } }),
      },
      {
        mod: exitV2,
        run: () => plugin.exitV2({ agent_id: 'owner', envelope: { ...envelope, operation: 'exit' }, preserve_session: true }),
      },
      {
        mod: permissionRespondV1,
        run: () => plugin.permissionRespondV1({
          agent_id: 'owner',
          envelope: { ...envelope, operation: 'permission_respond', expected_permission_ref: 'perm-1' },
          permission_ref: 'perm-1',
          choice_id: 'allow_once',
        }),
      },
      {
        mod: eventsSubscribeV1,
        run: () => plugin.eventsSubscribeV1({
          agent_id: 'owner',
          action: 'subscribe',
          scope: { scope_kind: 'conversation', conversation_ref: convRef },
        }),
      },
    ];

    for (const [idx, item] of calls.entries()) {
      response.contract_version = item.mod.VERSION;
      await expect(item.run()).resolves.toEqual(response);
      expect(recordRequest).toHaveBeenNthCalledWith(
        idx + 1,
        item.mod.WIRE,
        expect.objectContaining({ contract_version: item.mod.VERSION, agent_id: 'owner' }),
      );
    }
  });

  it('tracks structured CodingAgentError responses without mistaking them for transport refusals', async () => {
    const { protocols, plugin, response } = setup();
    protocols.publish(new Map([[target.agent_id, {
      provider: target.agent_id,
      protocols: {
        [submitV2.PROTOCOL]: { versions: [1, submitV2.VERSION] },
      },
    }]]));
    response.contract_version = submitV2.VERSION;
    response.error = { code: 'indeterminate', message: 'lost ack', retryable: false };
    await expect(
      plugin.submitV2({ agent_id: 'owner', envelope, blocks: [{ block_kind: 'text', text: 'hi' }] }),
    ).resolves.toEqual(response);

    response.error = 'forbidden';
    await expect(
      plugin.submitV2({ agent_id: 'owner', envelope, blocks: [{ block_kind: 'text', text: 'hi' }] }),
    ).rejects.toBeInstanceOf(CodingAgentRefusal);
  });

  it('observes connection state changes and reports disconnected on uninstall', () => {
    const { plugin, emitState, uninstall } = setup();
    const states: ConnectionState[] = [];
    const unsubscribe = plugin.onConnectionStateChange((state) => states.push(state));

    expect(plugin.connectionState()).toBe('connected');
    emitState('reconnecting');
    emitState('disconnected');
    emitState('connected');
    uninstall();
    expect(plugin.connectionState()).toBe('disconnected');
    expect(plugin.supportsUnifiedProtocol('owner')).toBe(false);
    expect(states).toEqual(['reconnecting', 'disconnected', 'connected', 'disconnected']);
    unsubscribe();
  });

  it('refuses unknown and older manifests without sending an unversioned request', async () => {
    const { protocols, recordRequest, plugin, uninstall } = setup();
    await expect(plugin.status(target)).rejects.toThrow('protocol directory');
    protocols.publish(new Map([[target.agent_id, {
      provider: target.agent_id,
      protocols: {},
    }]]));
    await expect(plugin.status(target)).rejects.toThrow('does not advertise');
    expect(plugin.supportsUnifiedProtocol(target.agent_id)).toBe(false);
    uninstall();
    await expect(plugin.status(target)).rejects.toThrow('connection');
    expect(recordRequest).not.toHaveBeenCalled();
  });
});
