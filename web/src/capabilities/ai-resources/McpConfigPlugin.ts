/**
 * MCP Configuration Management TransportPlugin (`#3251`).
 *
 * Strictly independent from `SkillsPlugin.ts`.
 * Calls ONLY the versioned `server.mcp-config.*` generated contracts.
 * Never probes MCP URLs, never executes commands, never lists or invokes tools.
 */

import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';
import {
  WIRE as ADAPTERS_WIRE,
  type McpConfigAdaptersCall,
  type McpConfigAdaptersReply,
} from '@/generated/protocol/core/server-mcp-config-adapters/v1';
import {
  WIRE as LIST_WIRE,
  type McpConfigListCall,
  type McpConfigListReply,
} from '@/generated/protocol/core/server-mcp-config-list/v1';
import {
  WIRE as GET_WIRE,
  type McpConfigGetCall,
  type McpConfigGetReply,
} from '@/generated/protocol/core/server-mcp-config-get/v1';
import {
  WIRE as CREATE_WIRE,
  type McpConfigCreateCall,
  type McpConfigCreateReply,
} from '@/generated/protocol/core/server-mcp-config-create/v1';
import {
  WIRE as UPDATE_WIRE,
  type McpConfigUpdateCall,
  type McpConfigUpdateReply,
} from '@/generated/protocol/core/server-mcp-config-update/v1';
import {
  WIRE as REMOVE_WIRE,
  type McpConfigRemoveCall,
  type McpConfigRemoveReply,
} from '@/generated/protocol/core/server-mcp-config-remove/v1';
import {
  WIRE as SHARE_PREVIEW_WIRE,
  type McpConfigSharePreviewCall,
  type McpConfigSharePreviewReply,
} from '@/generated/protocol/core/server-mcp-config-share-preview/v1';
import {
  WIRE as SHARE_APPLY_WIRE,
  type McpConfigShareApplyCall,
  type McpConfigShareApplyReply,
} from '@/generated/protocol/core/server-mcp-config-share-apply/v1';
import {
  WIRE as SHARE_REMOVE_WIRE,
  type McpConfigShareRemoveCall,
  type McpConfigShareRemoveReply,
} from '@/generated/protocol/core/server-mcp-config-share-remove/v1';
import {
  WIRE as SHARE_RESYNC_WIRE,
  type McpConfigShareResyncCall,
  type McpConfigShareResyncReply,
} from '@/generated/protocol/core/server-mcp-config-share-resync/v1';

export type {
  McpConfigAdaptersCall,
  McpConfigAdaptersReply,
  McpConfigListCall,
  McpConfigListReply,
  McpConfigGetCall,
  McpConfigGetReply,
  McpConfigCreateCall,
  McpConfigCreateReply,
  McpConfigUpdateCall,
  McpConfigUpdateReply,
  McpConfigRemoveCall,
  McpConfigRemoveReply,
  McpConfigSharePreviewCall,
  McpConfigSharePreviewReply,
  McpConfigShareApplyCall,
  McpConfigShareApplyReply,
  McpConfigShareRemoveCall,
  McpConfigShareRemoveReply,
  McpConfigShareResyncCall,
  McpConfigShareResyncReply,
};

export type {
  McpAdapterId,
  McpAdapterInfo,
  McpAdapterPartialError,
  McpAdapterStatus,
  McpBindingSummary,
  McpConfigDetail,
  McpConfigError,
  McpConfigErrorKind,
  McpConfigFormat,
  McpConfigOwnership,
  McpCredentialEntry,
  McpDefinitionInput,
  McpDefinitionView,
  McpExplicitCredential,
  McpGroup,
  McpInstanceSummary,
  McpSecretAction,
  McpSecretMutation,
  McpSharePreview,
  McpTransportKind,
} from '@/generated/protocol/core/server-mcp-config-list/v1';

export class McpConfigPlugin implements TransportPlugin {
  readonly name = 'mcp-config';
  private connection: PluginSurface | null = null;
  private generation = 0;

  install(connection: PluginSurface): () => void {
    const gen = ++this.generation;
    this.connection = connection;
    return () => {
      if (this.generation === gen) {
        this.connection = null;
      }
    };
  }

  private surface(): PluginSurface {
    if (!this.connection) {
      throw new Error('MCP config transport is not connected');
    }
    return this.connection;
  }

  listAdapters(req: McpConfigAdaptersCall, timeoutMs = 15_000): Promise<McpConfigAdaptersReply> {
    return this.surface().request<McpConfigAdaptersReply>(ADAPTERS_WIRE, req, { timeoutMs });
  }

  listConfigs(req: McpConfigListCall, timeoutMs = 15_000): Promise<McpConfigListReply> {
    return this.surface().request<McpConfigListReply>(LIST_WIRE, req, { timeoutMs });
  }

  getConfig(req: McpConfigGetCall, timeoutMs = 15_000): Promise<McpConfigGetReply> {
    return this.surface().request<McpConfigGetReply>(GET_WIRE, req, { timeoutMs });
  }

  createConfig(req: McpConfigCreateCall, timeoutMs = 15_000): Promise<McpConfigCreateReply> {
    return this.surface().request<McpConfigCreateReply>(CREATE_WIRE, req, { timeoutMs });
  }

  updateConfig(req: McpConfigUpdateCall, timeoutMs = 15_000): Promise<McpConfigUpdateReply> {
    return this.surface().request<McpConfigUpdateReply>(UPDATE_WIRE, req, { timeoutMs });
  }

  removeConfig(req: McpConfigRemoveCall, timeoutMs = 15_000): Promise<McpConfigRemoveReply> {
    return this.surface().request<McpConfigRemoveReply>(REMOVE_WIRE, req, { timeoutMs });
  }

  sharePreview(req: McpConfigSharePreviewCall, timeoutMs = 15_000): Promise<McpConfigSharePreviewReply> {
    return this.surface().request<McpConfigSharePreviewReply>(SHARE_PREVIEW_WIRE, req, { timeoutMs });
  }

  shareApply(req: McpConfigShareApplyCall, timeoutMs = 15_000): Promise<McpConfigShareApplyReply> {
    return this.surface().request<McpConfigShareApplyReply>(SHARE_APPLY_WIRE, req, { timeoutMs });
  }

  shareRemove(req: McpConfigShareRemoveCall, timeoutMs = 15_000): Promise<McpConfigShareRemoveReply> {
    return this.surface().request<McpConfigShareRemoveReply>(SHARE_REMOVE_WIRE, req, { timeoutMs });
  }

  shareResync(req: McpConfigShareResyncCall, timeoutMs = 15_000): Promise<McpConfigShareResyncReply> {
    return this.surface().request<McpConfigShareResyncReply>(SHARE_RESYNC_WIRE, req, { timeoutMs });
  }
}

export const mcpConfigApi = new McpConfigPlugin();
