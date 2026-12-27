import {
  PROTOCOL as PROVIDERS_PROTOCOL,
  VERSION as PROVIDERS_VERSION,
  WIRE as PROVIDERS_WIRE,
  type ProvidersRequest,
  type ProvidersResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v2';
import {
  PROTOCOL as PROVIDERS_V3_PROTOCOL,
  VERSION as PROVIDERS_V3_VERSION,
  WIRE as PROVIDERS_V3_WIRE,
  type ProvidersRequestV3,
  type ProvidersResponseV3,
} from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v3';
import {
  PROTOCOL as STATUS_PROTOCOL,
  VERSION as STATUS_VERSION,
  WIRE as STATUS_WIRE,
  type StatusRequest,
  type StatusResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v1';
import {
  PROTOCOL as STATUS_V2_PROTOCOL,
  VERSION as STATUS_V2_VERSION,
  WIRE as STATUS_V2_WIRE,
  type StatusRequestV2,
  type StatusResponseV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import {
  PROTOCOL as ENTER_PROTOCOL,
  VERSION as ENTER_VERSION,
  WIRE as ENTER_WIRE,
  type EnterRequest,
  type EnterResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-enter/v1';
import {
  PROTOCOL as ENTER_V2_PROTOCOL,
  VERSION as ENTER_V2_VERSION,
  WIRE as ENTER_V2_WIRE,
  type EnterRequestV2,
  type EnterResponseV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-enter/v2';
import {
  PROTOCOL as SUBMIT_PROTOCOL,
  VERSION as SUBMIT_VERSION,
  WIRE as SUBMIT_WIRE,
  type SubmitRequest,
  type SubmitResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-submit/v1';
import {
  PROTOCOL as SUBMIT_V2_PROTOCOL,
  VERSION as SUBMIT_V2_VERSION,
  WIRE as SUBMIT_V2_WIRE,
  type SubmitRequestV2,
  type SubmitResponseV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-submit/v2';
import {
  PROTOCOL as CANCEL_PROTOCOL,
  VERSION as CANCEL_VERSION,
  WIRE as CANCEL_WIRE,
  type CancelRequest,
  type CancelResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-cancel/v1';
import {
  PROTOCOL as CANCEL_V2_PROTOCOL,
  VERSION as CANCEL_V2_VERSION,
  WIRE as CANCEL_V2_WIRE,
  type CancelRequestV2,
  type CancelResponseV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-cancel/v2';
import {
  PROTOCOL as EXIT_PROTOCOL,
  VERSION as EXIT_VERSION,
  WIRE as EXIT_WIRE,
  type ExitRequest,
  type ExitResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-exit/v1';
import {
  PROTOCOL as EXIT_V2_PROTOCOL,
  VERSION as EXIT_V2_VERSION,
  WIRE as EXIT_V2_WIRE,
  type ExitRequestV2,
  type ExitResponseV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-exit/v2';
import {
  PROTOCOL as CONVERSATIONS_PROTOCOL,
  VERSION as CONVERSATIONS_VERSION,
  WIRE as CONVERSATIONS_WIRE,
  type ConversationsRequest,
  type ConversationsResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-conversations/v2';
import {
  PROTOCOL as CONVERSATIONS_V3_PROTOCOL,
  VERSION as CONVERSATIONS_V3_VERSION,
  WIRE as CONVERSATIONS_V3_WIRE,
  type ConversationsRequestV3,
  type ConversationsResponseV3,
} from '@/generated/protocol/coding-agent/agent-coding-agent-conversations/v3';
import {
  PROTOCOL as MESSAGES_PROTOCOL,
  VERSION as MESSAGES_VERSION,
  WIRE as MESSAGES_WIRE,
  type MessagesRequest,
  type MessagesResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v2';
import {
  PROTOCOL as MESSAGES_V3_PROTOCOL,
  VERSION as MESSAGES_V3_VERSION,
  WIRE as MESSAGES_V3_WIRE,
  type MessagesRequestV3,
  type MessagesResponseV3,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';
import {
  PROTOCOL as CHANGES_V1_PROTOCOL,
  VERSION as CHANGES_V1_VERSION,
  WIRE as CHANGES_V1_WIRE,
  type ChangesRequestV1,
  type ChangesResponseV1,
} from '@/generated/protocol/coding-agent/agent-coding-agent-changes/v1';
import {
  PROTOCOL as PERMISSIONS_V1_PROTOCOL,
  VERSION as PERMISSIONS_V1_VERSION,
  WIRE as PERMISSIONS_V1_WIRE,
  type PermissionsRequestV1,
  type PermissionsResponseV1,
} from '@/generated/protocol/coding-agent/agent-coding-agent-permissions/v1';
import {
  PROTOCOL as PERMISSION_RESPOND_V1_PROTOCOL,
  VERSION as PERMISSION_RESPOND_V1_VERSION,
  WIRE as PERMISSION_RESPOND_V1_WIRE,
  type PermissionRespondRequestV1,
  type PermissionRespondResponseV1,
} from '@/generated/protocol/coding-agent/agent-coding-agent-permission-respond/v1';
import {
  PROTOCOL as RECEIPT_V1_PROTOCOL,
  VERSION as RECEIPT_V1_VERSION,
  WIRE as RECEIPT_V1_WIRE,
  type ReceiptLookupRequestV1,
  type ReceiptLookupResponseV1,
} from '@/generated/protocol/coding-agent/agent-coding-agent-receipt/v1';
import {
  PROTOCOL as EVENTS_SUBSCRIBE_V1_PROTOCOL,
  VERSION as EVENTS_SUBSCRIBE_V1_VERSION,
  WIRE as EVENTS_SUBSCRIBE_V1_WIRE,
  type EventsSubscribeRequestV1,
  type EventsSubscribeResponseV1,
} from '@/generated/protocol/coding-agent/agent-coding-agent-events-subscribe/v1';
import { addressedPayload, resolveContract } from '@/platform/protocol';
import type { ConnectionState, PluginSurface, TransportPlugin } from '@/platform/socket/types';

type Refusal = { error: string };

export class CodingAgentRefusal extends Error {
  constructor(readonly code: string) {
    super(`Coding Agent request refused (${code})`);
  }
}

export class CodingAgentPlugin implements TransportPlugin {
  readonly name = 'coding-agent';
  private binding: { connection: PluginSurface } | null = null;
  private unbindState: (() => void) | null = null;
  private readonly stateListeners = new Set<(state: ConnectionState) => void>();

  install(connection: PluginSurface): () => void {
    this.unbindState?.();
    const binding = { connection };
    this.binding = binding;
    this.unbindState = connection.onConnectionStateChange((state) => {
      if (this.binding === binding) {
        this.emitConnectionState(state);
      }
    });
    this.emitConnectionState(connection.connectionState);
    return () => {
      if (this.binding === binding) {
        this.unbindState?.();
        this.unbindState = null;
        this.binding = null;
        this.emitConnectionState('disconnected');
      }
    };
  }

  connectionState(): ConnectionState {
    return this.binding?.connection.connectionState ?? 'disconnected';
  }

  onConnectionStateChange(listener: (state: ConnectionState) => void): () => void {
    this.stateListeners.add(listener);
    return () => {
      this.stateListeners.delete(listener);
    };
  }

  supportsUnifiedProtocol(agentId: string): boolean {
    if (!this.binding) {
      return false;
    }
    const resolved = resolveContract(
      STATUS_V2_PROTOCOL,
      [STATUS_V2_VERSION],
      this.binding.connection.protocols.targetProtocols(agentId),
    );
    return resolved.kind === 'resolved' && resolved.version === STATUS_V2_VERSION;
  }

  // ── Legacy v1 / v2 contracts ──

  async providers(request: Omit<ProvidersRequest, 'contract_version'>): Promise<ProvidersResponse> {
    const connection = this.requireConnection();
    const reply = await connection.request<ProvidersResponse | Refusal>(
      PROVIDERS_WIRE,
      this.address(connection, PROVIDERS_PROTOCOL, PROVIDERS_VERSION, request),
    );
    return this.requireReply(reply, PROVIDERS_VERSION);
  }

  async status(request: Omit<StatusRequest, 'contract_version'>): Promise<StatusResponse> {
    const connection = this.requireConnection();
    const reply = await connection.request<StatusResponse | Refusal>(
      STATUS_WIRE,
      this.address(connection, STATUS_PROTOCOL, STATUS_VERSION, request),
    );
    return this.requireReply(reply, STATUS_VERSION);
  }

  async enter(request: Omit<EnterRequest, 'contract_version'>): Promise<EnterResponse> {
    const connection = this.requireConnection();
    const reply = await connection.request<EnterResponse | Refusal>(
      ENTER_WIRE,
      this.address(connection, ENTER_PROTOCOL, ENTER_VERSION, request),
    );
    return this.requireReply(reply, ENTER_VERSION);
  }

  async submit(request: Omit<SubmitRequest, 'contract_version'>): Promise<SubmitResponse> {
    const connection = this.requireConnection();
    const reply = await connection.request<SubmitResponse | Refusal>(
      SUBMIT_WIRE,
      this.address(connection, SUBMIT_PROTOCOL, SUBMIT_VERSION, request),
    );
    return this.requireReply(reply, SUBMIT_VERSION);
  }

  async cancel(request: Omit<CancelRequest, 'contract_version'>): Promise<CancelResponse> {
    const connection = this.requireConnection();
    const reply = await connection.request<CancelResponse | Refusal>(
      CANCEL_WIRE,
      this.address(connection, CANCEL_PROTOCOL, CANCEL_VERSION, request),
    );
    return this.requireReply(reply, CANCEL_VERSION);
  }

  async exit(request: Omit<ExitRequest, 'contract_version'>): Promise<ExitResponse> {
    const connection = this.requireConnection();
    const reply = await connection.request<ExitResponse | Refusal>(
      EXIT_WIRE,
      this.address(connection, EXIT_PROTOCOL, EXIT_VERSION, request),
    );
    return this.requireReply(reply, EXIT_VERSION);
  }

  async conversations(request: Omit<ConversationsRequest, 'contract_version'>): Promise<ConversationsResponse> {
    const connection = this.requireConnection();
    const reply = await connection.request<ConversationsResponse | Refusal>(
      CONVERSATIONS_WIRE,
      this.address(connection, CONVERSATIONS_PROTOCOL, CONVERSATIONS_VERSION, request),
    );
    return this.requireReply(reply, CONVERSATIONS_VERSION);
  }

  async messages(request: Omit<MessagesRequest, 'contract_version'>): Promise<MessagesResponse> {
    const connection = this.requireConnection();
    const reply = await connection.request<MessagesResponse | Refusal>(
      MESSAGES_WIRE,
      this.address(connection, MESSAGES_PROTOCOL, MESSAGES_VERSION, request),
    );
    return this.requireReply(reply, MESSAGES_VERSION);
  }

  // ── Unified P0 v1 / v2 / v3 contracts (#5710 / #5727) ──

  async providersV3(
    request: Omit<ProvidersRequestV3, 'contract_version'>,
  ): Promise<ProvidersResponseV3> {
    const connection = this.requireConnection();
    const reply = await connection.request<ProvidersResponseV3 | Refusal>(
      PROVIDERS_V3_WIRE,
      this.address(connection, PROVIDERS_V3_PROTOCOL, PROVIDERS_V3_VERSION, request),
    );
    return this.requireReply(reply, PROVIDERS_V3_VERSION);
  }

  async statusV2(
    request: Omit<StatusRequestV2, 'contract_version'>,
  ): Promise<StatusResponseV2> {
    const connection = this.requireConnection();
    const reply = await connection.request<StatusResponseV2 | Refusal>(
      STATUS_V2_WIRE,
      this.address(connection, STATUS_V2_PROTOCOL, STATUS_V2_VERSION, request),
    );
    return this.requireReply(reply, STATUS_V2_VERSION);
  }

  async conversationsV3(
    request: Omit<ConversationsRequestV3, 'contract_version'>,
  ): Promise<ConversationsResponseV3> {
    const connection = this.requireConnection();
    const reply = await connection.request<ConversationsResponseV3 | Refusal>(
      CONVERSATIONS_V3_WIRE,
      this.address(connection, CONVERSATIONS_V3_PROTOCOL, CONVERSATIONS_V3_VERSION, request),
    );
    return this.requireReply(reply, CONVERSATIONS_V3_VERSION);
  }

  async messagesV3(
    request: Omit<MessagesRequestV3, 'contract_version'>,
  ): Promise<MessagesResponseV3> {
    const connection = this.requireConnection();
    const reply = await connection.request<MessagesResponseV3 | Refusal>(
      MESSAGES_V3_WIRE,
      this.address(connection, MESSAGES_V3_PROTOCOL, MESSAGES_V3_VERSION, request),
    );
    return this.requireReply(reply, MESSAGES_V3_VERSION);
  }

  async changesV1(
    request: Omit<ChangesRequestV1, 'contract_version'>,
  ): Promise<ChangesResponseV1> {
    const connection = this.requireConnection();
    const reply = await connection.request<ChangesResponseV1 | Refusal>(
      CHANGES_V1_WIRE,
      this.address(connection, CHANGES_V1_PROTOCOL, CHANGES_V1_VERSION, request),
    );
    return this.requireReply(reply, CHANGES_V1_VERSION);
  }

  async permissionsV1(
    request: Omit<PermissionsRequestV1, 'contract_version'>,
  ): Promise<PermissionsResponseV1> {
    const connection = this.requireConnection();
    const reply = await connection.request<PermissionsResponseV1 | Refusal>(
      PERMISSIONS_V1_WIRE,
      this.address(connection, PERMISSIONS_V1_PROTOCOL, PERMISSIONS_V1_VERSION, request),
    );
    return this.requireReply(reply, PERMISSIONS_V1_VERSION);
  }

  async receiptV1(
    request: Omit<ReceiptLookupRequestV1, 'contract_version'>,
  ): Promise<ReceiptLookupResponseV1> {
    const connection = this.requireConnection();
    const reply = await connection.request<ReceiptLookupResponseV1 | Refusal>(
      RECEIPT_V1_WIRE,
      this.address(connection, RECEIPT_V1_PROTOCOL, RECEIPT_V1_VERSION, request),
    );
    return this.requireReply(reply, RECEIPT_V1_VERSION);
  }

  async enterV2(
    request: Omit<EnterRequestV2, 'contract_version'>,
  ): Promise<EnterResponseV2> {
    const connection = this.requireConnection();
    const reply = await connection.request<EnterResponseV2 | Refusal>(
      ENTER_V2_WIRE,
      this.address(connection, ENTER_V2_PROTOCOL, ENTER_V2_VERSION, request),
    );
    return this.requireReply(reply, ENTER_V2_VERSION);
  }

  async submitV2(
    request: Omit<SubmitRequestV2, 'contract_version'>,
  ): Promise<SubmitResponseV2> {
    const connection = this.requireConnection();
    const reply = await connection.request<SubmitResponseV2 | Refusal>(
      SUBMIT_V2_WIRE,
      this.address(connection, SUBMIT_V2_PROTOCOL, SUBMIT_V2_VERSION, request),
    );
    return this.requireReply(reply, SUBMIT_V2_VERSION);
  }

  async cancelV2(
    request: Omit<CancelRequestV2, 'contract_version'>,
  ): Promise<CancelResponseV2> {
    const connection = this.requireConnection();
    const reply = await connection.request<CancelResponseV2 | Refusal>(
      CANCEL_V2_WIRE,
      this.address(connection, CANCEL_V2_PROTOCOL, CANCEL_V2_VERSION, request),
    );
    return this.requireReply(reply, CANCEL_V2_VERSION);
  }

  async exitV2(
    request: Omit<ExitRequestV2, 'contract_version'>,
  ): Promise<ExitResponseV2> {
    const connection = this.requireConnection();
    const reply = await connection.request<ExitResponseV2 | Refusal>(
      EXIT_V2_WIRE,
      this.address(connection, EXIT_V2_PROTOCOL, EXIT_V2_VERSION, request),
    );
    return this.requireReply(reply, EXIT_V2_VERSION);
  }

  async permissionRespondV1(
    request: Omit<PermissionRespondRequestV1, 'contract_version'>,
  ): Promise<PermissionRespondResponseV1> {
    const connection = this.requireConnection();
    const reply = await connection.request<PermissionRespondResponseV1 | Refusal>(
      PERMISSION_RESPOND_V1_WIRE,
      this.address(connection, PERMISSION_RESPOND_V1_PROTOCOL, PERMISSION_RESPOND_V1_VERSION, request),
    );
    return this.requireReply(reply, PERMISSION_RESPOND_V1_VERSION);
  }

  async eventsSubscribeV1(
    request: Omit<EventsSubscribeRequestV1, 'contract_version'>,
  ): Promise<EventsSubscribeResponseV1> {
    const connection = this.requireConnection();
    const reply = await connection.request<EventsSubscribeResponseV1 | Refusal>(
      EVENTS_SUBSCRIBE_V1_WIRE,
      this.address(connection, EVENTS_SUBSCRIBE_V1_PROTOCOL, EVENTS_SUBSCRIBE_V1_VERSION, request),
    );
    return this.requireReply(reply, EVENTS_SUBSCRIBE_V1_VERSION);
  }

  private emitConnectionState(state: ConnectionState): void {
    for (const listener of this.stateListeners) {
      listener(state);
    }
  }

  private requireReply<T extends { contract_version: number }>(reply: T | Refusal, version: number): T {
    if ('error' in reply && typeof reply.error === 'string') {
      throw new CodingAgentRefusal(reply.error);
    }
    const typed = reply as T;
    if (typed.contract_version !== version) {
      throw new CodingAgentRefusal('unexpected_contract_version');
    }
    return typed;
  }

  private requireConnection(): PluginSurface {
    if (!this.binding) {
      throw new Error('The Coding Agent protocol has no connection');
    }
    return this.binding.connection;
  }

  private address(
    connection: PluginSurface,
    unit: string,
    version: number,
    payload: Record<string, unknown> & { agent_id: string },
  ): Record<string, unknown> {
    return addressedPayload({
      unit,
      target: payload.agent_id,
      requirements: [version],
      protocols: connection.protocols.targetProtocols(payload.agent_id),
      payload,
    });
  }
}

export const codingAgentApi = new CodingAgentPlugin();
