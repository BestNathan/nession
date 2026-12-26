import { describe, expect, it } from 'vitest';

import * as cancelV2 from '@/generated/protocol/coding-agent/agent-coding-agent-cancel/v2';
import * as changesV1 from '@/generated/protocol/coding-agent/agent-coding-agent-changes/v1';
import * as conversationsV3 from '@/generated/protocol/coding-agent/agent-coding-agent-conversations/v3';
import * as enterV2 from '@/generated/protocol/coding-agent/agent-coding-agent-enter/v2';
import * as eventsSubscribeV1 from '@/generated/protocol/coding-agent/agent-coding-agent-events-subscribe/v1';
import * as exitV2 from '@/generated/protocol/coding-agent/agent-coding-agent-exit/v2';
import * as messagesV3 from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';
import * as permissionRespondV1 from '@/generated/protocol/coding-agent/agent-coding-agent-permission-respond/v1';
import * as permissionsV1 from '@/generated/protocol/coding-agent/agent-coding-agent-permissions/v1';
import * as providersV3 from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v3';
import * as receiptV1 from '@/generated/protocol/coding-agent/agent-coding-agent-receipt/v1';
import * as statusV2 from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import * as submitV2 from '@/generated/protocol/coding-agent/agent-coding-agent-submit/v2';
import { resolveContract } from '@/platform/protocol';

const BINDINGS = [
  { mod: providersV3, id: 'agent.coding-agent.providers', version: 3 },
  { mod: statusV2, id: 'agent.coding-agent.status', version: 2 },
  { mod: conversationsV3, id: 'agent.coding-agent.conversations', version: 3 },
  { mod: messagesV3, id: 'agent.coding-agent.messages', version: 3 },
  { mod: changesV1, id: 'agent.coding-agent.changes', version: 1 },
  { mod: permissionsV1, id: 'agent.coding-agent.permissions', version: 1 },
  { mod: enterV2, id: 'agent.coding-agent.enter', version: 2 },
  { mod: submitV2, id: 'agent.coding-agent.submit', version: 2 },
  { mod: cancelV2, id: 'agent.coding-agent.cancel', version: 2 },
  { mod: exitV2, id: 'agent.coding-agent.exit', version: 2 },
  { mod: permissionRespondV1, id: 'agent.coding-agent.permission.respond', version: 1 },
  { mod: receiptV1, id: 'agent.coding-agent.receipt', version: 1 },
  { mod: eventsSubscribeV1, id: 'agent.coding-agent.events.subscribe', version: 1 },
] as const;

describe('unified coding agent P0 generated bindings (#5710)', () => {
  it('exports canonical PROTOCOL, WIRE, WIRES, and VERSION for all 13 units', () => {
    for (const { mod, id, version } of BINDINGS) {
      expect(mod.PROTOCOL).toBe(id);
      expect(mod.WIRE).toBe(id);
      expect(mod.WIRES).toEqual([id]);
      expect(mod.VERSION).toBe(version);
    }
  });

  it('resolves highest common version alongside legacy v1/v2 manifests', () => {
    const target = {
      kind: 'present' as const,
      manifest: {
        provider: 'agent-a',
        protocols: {
          [providersV3.PROTOCOL]: { versions: [1, 2, 3], wire: [providersV3.WIRE] },
          [statusV2.PROTOCOL]: { versions: [1, 2], wire: [statusV2.WIRE] },
          [messagesV3.PROTOCOL]: { versions: [1, 2, 3], wire: [messagesV3.WIRE] },
          [receiptV1.PROTOCOL]: { versions: [1], wire: [receiptV1.WIRE] },
        },
      },
    };

    expect(resolveContract(statusV2.PROTOCOL, [1], target)).toEqual({
      kind: 'resolved',
      version: 1,
    });
    expect(resolveContract(statusV2.PROTOCOL, [1, 2], target)).toEqual({
      kind: 'resolved',
      version: 2,
    });
    expect(resolveContract(providersV3.PROTOCOL, [1, 2], target)).toEqual({
      kind: 'resolved',
      version: 2,
    });
    expect(resolveContract(providersV3.PROTOCOL, [1, 2, 3], target)).toEqual({
      kind: 'resolved',
      version: 3,
    });
    expect(resolveContract(receiptV1.PROTOCOL, [1], target)).toEqual({
      kind: 'resolved',
      version: 1,
    });
  });
});
