import {
  PROTOCOL as PROVIDERS_PROTOCOL,
  VERSION as PROVIDERS_VERSION,
  WIRE as PROVIDERS_WIRE,
  type ProvidersRequest,
  type ProvidersResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-providers/v1';
import {
  PROTOCOL as STATUS_PROTOCOL,
  VERSION as STATUS_VERSION,
  WIRE as STATUS_WIRE,
  type StatusRequest,
  type StatusResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v1';
import {
  PROTOCOL as ENTER_PROTOCOL,
  VERSION as ENTER_VERSION,
  WIRE as ENTER_WIRE,
  type EnterRequest,
  type EnterResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-enter/v1';
import {
  PROTOCOL as SUBMIT_PROTOCOL,
  VERSION as SUBMIT_VERSION,
  WIRE as SUBMIT_WIRE,
  type SubmitRequest,
  type SubmitResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-submit/v1';
import {
  PROTOCOL as CANCEL_PROTOCOL,
  VERSION as CANCEL_VERSION,
  WIRE as CANCEL_WIRE,
  type CancelRequest,
  type CancelResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-cancel/v1';
import {
  PROTOCOL as EXIT_PROTOCOL,
  VERSION as EXIT_VERSION,
  WIRE as EXIT_WIRE,
  type ExitRequest,
  type ExitResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-exit/v1';
import {
  PROTOCOL as CONVERSATIONS_PROTOCOL,
  VERSION as CONVERSATIONS_VERSION,
  WIRE as CONVERSATIONS_WIRE,
  type ConversationsRequest,
  type ConversationsResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-conversations/v1';
import {
  PROTOCOL as MESSAGES_PROTOCOL,
  VERSION as MESSAGES_VERSION,
  WIRE as MESSAGES_WIRE,
  type MessagesRequest,
  type MessagesResponse,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v1';
import { addressedPayload } from '@/platform/protocol';
import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

type Refusal = { error: string };

export class CodingAgentRefusal extends Error {
  constructor(readonly code: string) {
    super(`Coding Agent request refused (${code})`);
  }
}

export class CodingAgentPlugin implements TransportPlugin {
  readonly name = 'coding-agent';
  private binding: { connection: PluginSurface } | null = null;

  install(connection: PluginSurface): () => void {
    const binding = { connection };
    this.binding = binding;
    return () => {
      if (this.binding === binding) {
        this.binding = null;
      }
    };
  }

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

  private requireReply<T extends { contract_version: number }>(reply: T | Refusal, version: number): T {
    if ('error' in reply) {
      throw new CodingAgentRefusal(reply.error);
    }
    if (reply.contract_version !== version) {
      throw new CodingAgentRefusal('unexpected_contract_version');
    }
    return reply;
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
