import {
  WIRE as STATUS_WIRE,
  type TelemetryStatusResponsePayload,
  type TelemetryClassInfo,
  type TelemetryDestinationSummary,
  type TelemetryNodeSyncInfo,
  type TelemetryRetentionInfo,
} from '@/generated/protocol/core/server-telemetry-status/v1';
import {
  WIRE as CONFIG_GET_WIRE,
  type TelemetryConfigGetResponsePayload,
} from '@/generated/protocol/core/server-telemetry-config-get/v1';
import {
  WIRE as CONFIG_UPDATE_WIRE,
  type TelemetryConfigUpdatePayload,
  type TelemetryConfigUpdateResponsePayload,
  type TelemetrySecretUpdate,
} from '@/generated/protocol/core/server-telemetry-config-update/v1';
import {
  WIRE as PREVIEW_WIRE,
  type TelemetryPreviewPayload,
  type TelemetryPreviewResponsePayload,
} from '@/generated/protocol/core/server-telemetry-preview/v1';
import {
  WIRE as TEST_DEST_WIRE,
  type TelemetryTestDestinationPayload,
  type TelemetryTestDestinationResponsePayload,
} from '@/generated/protocol/core/server-telemetry-test-destination/v1';
import {
  WIRE as SNAPSHOT_WIRE,
  type TelemetrySnapshotResponsePayload,
} from '@/generated/protocol/core/server-telemetry-snapshot/v1';
import {
  WIRE as HISTORY_WIRE,
  type TelemetryHistoryResponsePayload,
} from '@/generated/protocol/core/server-telemetry-history/v1';
import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';

export type {
  TelemetryClassInfo,
  TelemetryConfigGetResponsePayload,
  TelemetryConfigUpdatePayload,
  TelemetryConfigUpdateResponsePayload,
  TelemetryDestinationSummary,
  TelemetryHistoryResponsePayload,
  TelemetryNodeSyncInfo,
  TelemetryPreviewPayload,
  TelemetryPreviewResponsePayload,
  TelemetryRetentionInfo,
  TelemetrySecretUpdate,
  TelemetrySnapshotResponsePayload,
  TelemetryStatusResponsePayload,
  TelemetryTestDestinationPayload,
  TelemetryTestDestinationResponsePayload,
};

/**
 * Transport plugin wrapping all 7 `server.telemetry.*` Protocol Units (#4851).
 * Contains zero UI or presence policy.
 */
export class TelemetryPlugin implements TransportPlugin {
  readonly name = 'telemetry';

  private connection: PluginSurface | null = null;
  private generation = 0;

  install(connection: PluginSurface): () => void {
    const generation = ++this.generation;
    this.connection = connection;
    return () => {
      if (this.generation === generation && this.connection === connection) {
        this.connection = null;
      }
    };
  }

  async status(): Promise<TelemetryStatusResponsePayload> {
    return this.requireConnection().request<TelemetryStatusResponsePayload>(STATUS_WIRE, {});
  }

  async getConfig(): Promise<TelemetryConfigGetResponsePayload> {
    return this.requireConnection().request<TelemetryConfigGetResponsePayload>(CONFIG_GET_WIRE, {});
  }

  async updateConfig(
    payload: TelemetryConfigUpdatePayload,
  ): Promise<TelemetryConfigUpdateResponsePayload> {
    return this.requireConnection().request<TelemetryConfigUpdateResponsePayload>(
      CONFIG_UPDATE_WIRE,
      payload,
    );
  }

  async preview(payload: TelemetryPreviewPayload): Promise<TelemetryPreviewResponsePayload> {
    return this.requireConnection().request<TelemetryPreviewResponsePayload>(PREVIEW_WIRE, payload);
  }

  async testDestination(
    payload: TelemetryTestDestinationPayload,
  ): Promise<TelemetryTestDestinationResponsePayload> {
    return this.requireConnection().request<TelemetryTestDestinationResponsePayload>(
      TEST_DEST_WIRE,
      payload,
    );
  }

  async snapshot(agentId?: string): Promise<TelemetrySnapshotResponsePayload> {
    return this.requireConnection().request<TelemetrySnapshotResponsePayload>(
      SNAPSHOT_WIRE,
      agentId ? { agent_id: agentId } : {},
    );
  }

  async history(limit = 50): Promise<TelemetryHistoryResponsePayload> {
    return this.requireConnection().request<TelemetryHistoryResponsePayload>(HISTORY_WIRE, {
      limit,
    });
  }

  private requireConnection(): PluginSurface {
    if (!this.connection) {
      throw new Error('Telemetry transport plugin is not connected');
    }
    return this.connection;
  }
}

export const telemetryApi = new TelemetryPlugin();
