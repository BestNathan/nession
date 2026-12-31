import {
  PROTOCOL as ACCOUNTS_PROTOCOL,
  VERSION as ACCOUNTS_VERSION,
  WIRE as ACCOUNTS_WIRE,
  type AgyAccountsRequest,
  type AgyAccountsResponse,
} from '@/generated/protocol/agy/accounts/v1';
import {
  PROTOCOL as ARTIFACT_READ_PROTOCOL,
  VERSION as ARTIFACT_READ_VERSION,
  WIRE as ARTIFACT_READ_WIRE,
  type AgyArtifactReadRequest,
  type AgyArtifactReadResponse,
} from '@/generated/protocol/agy/artifact-read/v1';
import {
  PROTOCOL as ARTIFACTS_PROTOCOL,
  VERSION as ARTIFACTS_VERSION,
  WIRE as ARTIFACTS_WIRE,
  type AgyArtifactsRequest,
  type AgyArtifactsResponse,
} from '@/generated/protocol/agy/artifacts/v1';
import {
  PROTOCOL as CONVERSATIONS_PROTOCOL,
  VERSION as CONVERSATIONS_VERSION,
  WIRE as CONVERSATIONS_WIRE,
  type AgyConversationsRequest,
  type AgyConversationsResponse,
} from '@/generated/protocol/agy/conversations/v1';
import {
  PROTOCOL as MESSAGES_PROTOCOL,
  VERSION as MESSAGES_VERSION,
  WIRE as MESSAGES_WIRE,
  type AgyMessagesRequest,
  type AgyMessagesResponse,
} from '@/generated/protocol/agy/messages/v1';
import {
  PROTOCOL as STATUS_PROTOCOL,
  VERSION as STATUS_VERSION,
  WIRE as STATUS_WIRE,
  type AgyStatusRequest,
  type AgyStatusResponse,
} from '@/generated/protocol/agy/status/v1';
import {
  PROTOCOL as TRANSCRIPT_RECORD_PROTOCOL,
  VERSION as TRANSCRIPT_RECORD_VERSION,
  WIRE as TRANSCRIPT_RECORD_WIRE,
  type AgyTranscriptRecordRequest,
  type AgyTranscriptRecordResponse,
} from '@/generated/protocol/agy/transcript-record/v1';
import {
  PROTOCOL as TRANSCRIPT_RECORDS_PROTOCOL,
  VERSION as TRANSCRIPT_RECORDS_VERSION,
  WIRE as TRANSCRIPT_RECORDS_WIRE,
  type AgyTranscriptRecordsRequest,
  type AgyTranscriptRecordsResponse,
} from '@/generated/protocol/agy/transcript-records/v1';
import {
  PROTOCOL as TRANSCRIPTS_PROTOCOL,
  VERSION as TRANSCRIPTS_VERSION,
  WIRE as TRANSCRIPTS_WIRE,
  type AgyTranscriptsRequest,
  type AgyTranscriptsResponse,
} from '@/generated/protocol/agy/transcripts/v1';
import {
  PROTOCOL as SRV_ACTIVATE_PROTOCOL,
  VERSION as SRV_ACTIVATE_VERSION,
  WIRE as SRV_ACTIVATE_WIRE,
  type AgyAccountHostConflict,
  type HostAgyAccountObservationStatus,
  type HostAgyAccountStatus,
  type ServerAgyAccountActivatePayload,
  type ServerAgyAccountActivateResponsePayload,
  type ServerAgyAccountErrorKind,
  type ServerAgyAccountStatus,
  type ServerAgyAccountSummary,
} from '@/generated/protocol/core/server-agy-account-activate/v1';
import {
  WIRE as SRV_DELETE_WIRE,
  type ServerAgyAccountDeletePayload,
  type ServerAgyAccountDeleteResponsePayload,
} from '@/generated/protocol/core/server-agy-account-delete/v1';
import {
  PROTOCOL as SRV_LIST_PROTOCOL,
  VERSION as SRV_LIST_VERSION,
  WIRE as SRV_LIST_WIRE,
  type ServerAgyAccountListPayload,
  type ServerAgyAccountListResponsePayload,
} from '@/generated/protocol/core/server-agy-account-list/v1';
import {
  WIRE as SRV_LOGIN_CANCEL_WIRE,
  type ServerAgyAccountLoginCancelPayload,
  type ServerAgyAccountLoginCancelResponsePayload,
} from '@/generated/protocol/core/server-agy-account-login-cancel/v1';
import {
  WIRE as SRV_LOGIN_COMPLETE_WIRE,
  type ServerAgyAccountLoginCompletePayload,
  type ServerAgyAccountLoginCompleteResponsePayload,
} from '@/generated/protocol/core/server-agy-account-login-complete/v1';
import {
  WIRE as SRV_LOGIN_START_WIRE,
  type ServerAgyAccountLoginStartPayload,
  type ServerAgyAccountLoginStartResponsePayload,
} from '@/generated/protocol/core/server-agy-account-login-start/v1';
import {
  WIRE as SRV_SYNC_WIRE,
  type ServerAgyAccountSyncFromAgentPayload,
  type ServerAgyAccountSyncFromAgentResponsePayload,
} from '@/generated/protocol/core/server-agy-account-sync-from-agent/v1';
import {
  WIRE as SRV_UPDATE_ALIAS_WIRE,
  type ServerAgyAccountUpdateAliasPayload,
  type ServerAgyAccountUpdateAliasResponsePayload,
} from '@/generated/protocol/core/server-agy-account-update-alias/v1';
import { addressedPayload, resolveContract, type Resolution } from '@/platform/protocol';
import type { ConnectionState, PluginSurface, TransportPlugin } from '@/platform/socket/types';

export type {
  AgyAccountHostConflict,
  HostAgyAccountObservationStatus,
  HostAgyAccountStatus,
  ServerAgyAccountActivatePayload,
  ServerAgyAccountActivateResponsePayload,
  ServerAgyAccountDeletePayload,
  ServerAgyAccountDeleteResponsePayload,
  ServerAgyAccountErrorKind,
  ServerAgyAccountListPayload,
  ServerAgyAccountListResponsePayload,
  ServerAgyAccountLoginCancelPayload,
  ServerAgyAccountLoginCancelResponsePayload,
  ServerAgyAccountLoginCompletePayload,
  ServerAgyAccountLoginCompleteResponsePayload,
  ServerAgyAccountLoginStartPayload,
  ServerAgyAccountLoginStartResponsePayload,
  ServerAgyAccountStatus,
  ServerAgyAccountSummary,
  ServerAgyAccountSyncFromAgentPayload,
  ServerAgyAccountSyncFromAgentResponsePayload,
  ServerAgyAccountUpdateAliasPayload,
  ServerAgyAccountUpdateAliasResponsePayload,
};

export { SRV_ACTIVATE_PROTOCOL, SRV_ACTIVATE_VERSION, SRV_LIST_PROTOCOL, SRV_LIST_VERSION };

export type AddressedAgyRequest<T> = T & { agent_id: string };

const CONSUMER_REQUIREMENTS = {
  [STATUS_PROTOCOL]: [STATUS_VERSION],
  [ACCOUNTS_PROTOCOL]: [ACCOUNTS_VERSION],
  [CONVERSATIONS_PROTOCOL]: [CONVERSATIONS_VERSION],
  [MESSAGES_PROTOCOL]: [MESSAGES_VERSION],
  [TRANSCRIPTS_PROTOCOL]: [TRANSCRIPTS_VERSION],
  [TRANSCRIPT_RECORDS_PROTOCOL]: [TRANSCRIPT_RECORDS_VERSION],
  [TRANSCRIPT_RECORD_PROTOCOL]: [TRANSCRIPT_RECORD_VERSION],
  [ARTIFACTS_PROTOCOL]: [ARTIFACTS_VERSION],
  [ARTIFACT_READ_PROTOCOL]: [ARTIFACT_READ_VERSION],
} as const satisfies Record<string, readonly number[]>;

type AgyUnit = keyof typeof CONSUMER_REQUIREMENTS;

/**
 * Transport plugin for the native Antigravity CLI (`agy`) read-only P1 Protocol
 * Units (#4873). User-invisible transport layer; Product Capability UI is
 * contributed separately after prototype review.
 */
export class AgyPlugin implements TransportPlugin {
  readonly name = 'agy';

  private connection: PluginSurface | null = null;
  private generation = 0;
  private connectionListeners = new Set<(state: ConnectionState) => void>();

  install(connection: PluginSurface): () => void {
    const generation = ++this.generation;
    this.connection = connection;
    const unsubState = connection.onConnectionStateChange((state) => {
      if (this.generation === generation) {
        this.emitConnectionState(state);
      }
    });
    this.emitConnectionState(connection.connectionState);
    return () => {
      unsubState();
      if (this.generation === generation && this.connection === connection) {
        this.connection = null;
        this.emitConnectionState('disconnected');
      }
    };
  }

  getConnectionState(): ConnectionState {
    return this.connection?.connectionState ?? 'disconnected';
  }

  onConnectionStateChange(handler: (state: ConnectionState) => void): () => void {
    this.connectionListeners.add(handler);
    return () => {
      this.connectionListeners.delete(handler);
    };
  }

  resolveAccountsContract(agentId: string): Resolution | null {
    if (!this.connection) {
      return null;
    }
    return resolveContract(
      ACCOUNTS_PROTOCOL,
      CONSUMER_REQUIREMENTS[ACCOUNTS_PROTOCOL],
      this.connection.protocols.targetProtocols(agentId),
    );
  }

  private emitConnectionState(state: ConnectionState): void {
    for (const listener of this.connectionListeners) {
      listener(state);
    }
  }

  async status(req: AddressedAgyRequest<AgyStatusRequest>): Promise<AgyStatusResponse> {
    return this.requireConnection().request<AgyStatusResponse>(
      STATUS_WIRE,
      this.addressed(STATUS_PROTOCOL, req.agent_id, req),
    );
  }

  async accounts(req: AddressedAgyRequest<AgyAccountsRequest>): Promise<AgyAccountsResponse> {
    return this.requireConnection().request<AgyAccountsResponse>(
      ACCOUNTS_WIRE,
      this.addressed(ACCOUNTS_PROTOCOL, req.agent_id, req),
    );
  }

  async conversations(
    req: AddressedAgyRequest<AgyConversationsRequest>,
  ): Promise<AgyConversationsResponse> {
    return this.requireConnection().request<AgyConversationsResponse>(
      CONVERSATIONS_WIRE,
      this.addressed(CONVERSATIONS_PROTOCOL, req.agent_id, req),
    );
  }

  async messages(req: AddressedAgyRequest<AgyMessagesRequest>): Promise<AgyMessagesResponse> {
    return this.requireConnection().request<AgyMessagesResponse>(
      MESSAGES_WIRE,
      this.addressed(MESSAGES_PROTOCOL, req.agent_id, req),
    );
  }

  async transcripts(
    req: AddressedAgyRequest<AgyTranscriptsRequest>,
  ): Promise<AgyTranscriptsResponse> {
    return this.requireConnection().request<AgyTranscriptsResponse>(
      TRANSCRIPTS_WIRE,
      this.addressed(TRANSCRIPTS_PROTOCOL, req.agent_id, req),
    );
  }

  async transcriptRecords(
    req: AddressedAgyRequest<AgyTranscriptRecordsRequest>,
  ): Promise<AgyTranscriptRecordsResponse> {
    return this.requireConnection().request<AgyTranscriptRecordsResponse>(
      TRANSCRIPT_RECORDS_WIRE,
      this.addressed(TRANSCRIPT_RECORDS_PROTOCOL, req.agent_id, req),
    );
  }

  async transcriptRecord(
    req: AddressedAgyRequest<AgyTranscriptRecordRequest>,
  ): Promise<AgyTranscriptRecordResponse> {
    return this.requireConnection().request<AgyTranscriptRecordResponse>(
      TRANSCRIPT_RECORD_WIRE,
      this.addressed(TRANSCRIPT_RECORD_PROTOCOL, req.agent_id, req),
    );
  }

  async artifacts(req: AddressedAgyRequest<AgyArtifactsRequest>): Promise<AgyArtifactsResponse> {
    return this.requireConnection().request<AgyArtifactsResponse>(
      ARTIFACTS_WIRE,
      this.addressed(ARTIFACTS_PROTOCOL, req.agent_id, req),
    );
  }

  async artifactRead(
    req: AddressedAgyRequest<AgyArtifactReadRequest>,
  ): Promise<AgyArtifactReadResponse> {
    return this.requireConnection().request<AgyArtifactReadResponse>(
      ARTIFACT_READ_WIRE,
      this.addressed(ARTIFACT_READ_PROTOCOL, req.agent_id, req),
    );
  }

  // ── Server-managed AGY multi-account library (#5835) ───────────────────────

  async serverAccountList(
    req: ServerAgyAccountListPayload = {},
  ): Promise<ServerAgyAccountListResponsePayload> {
    return this.requireConnection().request<ServerAgyAccountListResponsePayload>(
      SRV_LIST_WIRE,
      { ...req },
    );
  }

  async serverAccountLoginStart(
    req: ServerAgyAccountLoginStartPayload,
  ): Promise<ServerAgyAccountLoginStartResponsePayload> {
    return this.requireConnection().request<ServerAgyAccountLoginStartResponsePayload>(
      SRV_LOGIN_START_WIRE,
      { ...req },
    );
  }

  async serverAccountLoginComplete(
    req: ServerAgyAccountLoginCompletePayload,
  ): Promise<ServerAgyAccountLoginCompleteResponsePayload> {
    return this.requireConnection().request<ServerAgyAccountLoginCompleteResponsePayload>(
      SRV_LOGIN_COMPLETE_WIRE,
      { ...req },
    );
  }

  async serverAccountLoginCancel(
    req: ServerAgyAccountLoginCancelPayload,
  ): Promise<ServerAgyAccountLoginCancelResponsePayload> {
    return this.requireConnection().request<ServerAgyAccountLoginCancelResponsePayload>(
      SRV_LOGIN_CANCEL_WIRE,
      { ...req },
    );
  }

  async serverAccountSyncFromAgent(
    req: ServerAgyAccountSyncFromAgentPayload,
  ): Promise<ServerAgyAccountSyncFromAgentResponsePayload> {
    return this.requireConnection().request<ServerAgyAccountSyncFromAgentResponsePayload>(
      SRV_SYNC_WIRE,
      { ...req },
    );
  }

  async serverAccountActivate(
    req: ServerAgyAccountActivatePayload,
  ): Promise<ServerAgyAccountActivateResponsePayload> {
    return this.requireConnection().request<ServerAgyAccountActivateResponsePayload>(
      SRV_ACTIVATE_WIRE,
      { ...req },
    );
  }

  async serverAccountUpdateAlias(
    req: ServerAgyAccountUpdateAliasPayload,
  ): Promise<ServerAgyAccountUpdateAliasResponsePayload> {
    return this.requireConnection().request<ServerAgyAccountUpdateAliasResponsePayload>(
      SRV_UPDATE_ALIAS_WIRE,
      { ...req },
    );
  }

  async serverAccountDelete(
    req: ServerAgyAccountDeletePayload,
  ): Promise<ServerAgyAccountDeleteResponsePayload> {
    return this.requireConnection().request<ServerAgyAccountDeleteResponsePayload>(
      SRV_DELETE_WIRE,
      { ...req },
    );
  }

  private addressed(
    unit: AgyUnit,
    agentId: string,
    req: { agent_id: string },
  ): Record<string, unknown> {
    const connection = this.requireConnection();
    return addressedPayload({
      unit,
      target: agentId,
      requirements: CONSUMER_REQUIREMENTS[unit],
      protocols: connection.protocols.targetProtocols(agentId),
      payload: { ...req },
    });
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('agy transport plugin is not connected');
    }
    return this.connection;
  }
}

export const agyApi = new AgyPlugin();
