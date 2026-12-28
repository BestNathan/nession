/**
 * Skills Management TransportPlugin (`#3251`).
 *
 * Strictly independent from `McpConfigPlugin.ts`.
 * Calls ONLY the versioned `server.skills.*` generated contracts.
 */

import type { PluginSurface, TransportPlugin } from '@/platform/socket/types';
import {
  WIRE as ADAPTERS_WIRE,
  type SkillsAdaptersCall,
  type SkillsAdaptersReply,
} from '@/generated/protocol/core/server-skills-adapters/v1';
import {
  WIRE as LIST_WIRE,
  type SkillsListCall,
  type SkillsListReply,
} from '@/generated/protocol/core/server-skills-list/v1';
import {
  WIRE as GET_WIRE,
  type SkillsGetCall,
  type SkillsGetReply,
} from '@/generated/protocol/core/server-skills-get/v1';
import {
  WIRE as INSTALL_WIRE,
  type SkillsInstallCall,
  type SkillsInstallReply,
} from '@/generated/protocol/core/server-skills-install/v1';
import {
  WIRE as UPDATE_WIRE,
  type SkillsUpdateCall,
  type SkillsUpdateReply,
} from '@/generated/protocol/core/server-skills-update/v1';
import {
  WIRE as REMOVE_WIRE,
  type SkillsRemoveCall,
  type SkillsRemoveReply,
} from '@/generated/protocol/core/server-skills-remove/v1';
import {
  WIRE as FILES_LIST_WIRE,
  type SkillsFilesListCall,
  type SkillsFilesListReply,
} from '@/generated/protocol/core/server-skills-files-list/v1';
import {
  WIRE as FILE_READ_WIRE,
  type SkillsFileReadCall,
  type SkillsFileReadReply,
} from '@/generated/protocol/core/server-skills-file-read/v1';
import {
  WIRE as SHARE_PREVIEW_WIRE,
  type SkillsSharePreviewCall,
  type SkillsSharePreviewReply,
} from '@/generated/protocol/core/server-skills-share-preview/v1';
import {
  WIRE as SHARE_APPLY_WIRE,
  type SkillsShareApplyCall,
  type SkillsShareApplyReply,
} from '@/generated/protocol/core/server-skills-share-apply/v1';
import {
  WIRE as SHARE_REMOVE_WIRE,
  type SkillsShareRemoveCall,
  type SkillsShareRemoveReply,
} from '@/generated/protocol/core/server-skills-share-remove/v1';
import {
  WIRE as SHARE_RESYNC_WIRE,
  type SkillsShareResyncCall,
  type SkillsShareResyncReply,
} from '@/generated/protocol/core/server-skills-share-resync/v1';

export type {
  SkillsAdaptersCall,
  SkillsAdaptersReply,
  SkillsListCall,
  SkillsListReply,
  SkillsGetCall,
  SkillsGetReply,
  SkillsInstallCall,
  SkillsInstallReply,
  SkillsUpdateCall,
  SkillsUpdateReply,
  SkillsRemoveCall,
  SkillsRemoveReply,
  SkillsFilesListCall,
  SkillsFilesListReply,
  SkillsFileReadCall,
  SkillsFileReadReply,
  SkillsSharePreviewCall,
  SkillsSharePreviewReply,
  SkillsShareApplyCall,
  SkillsShareApplyReply,
  SkillsShareRemoveCall,
  SkillsShareRemoveReply,
  SkillsShareResyncCall,
  SkillsShareResyncReply,
};

export type {
  SkillAdapterId,
  SkillAdapterInfo,
  SkillAdapterPartialError,
  SkillAdapterStatus,
  SkillAffectedLocation,
  SkillBindingSummary,
  SkillDetail,
  SkillError,
  SkillErrorKind,
  SkillFileEntry,
  SkillGroup,
  SkillInstallSource,
  SkillInstanceSummary,
  SkillOwnership,
  SkillProvenance,
  SkillRequestedShareMode,
  SkillShareMode,
  SkillSharePreview,
} from '@/generated/protocol/core/server-skills-list/v1';

export class SkillsPlugin implements TransportPlugin {
  readonly name = 'skills';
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
      throw new Error('Skills transport is not connected');
    }
    return this.connection;
  }

  listAdapters(req: SkillsAdaptersCall, timeoutMs = 15_000): Promise<SkillsAdaptersReply> {
    return this.surface().request<SkillsAdaptersReply>(ADAPTERS_WIRE, req, { timeoutMs });
  }

  listSkills(req: SkillsListCall, timeoutMs = 15_000): Promise<SkillsListReply> {
    return this.surface().request<SkillsListReply>(LIST_WIRE, req, { timeoutMs });
  }

  getSkill(req: SkillsGetCall, timeoutMs = 15_000): Promise<SkillsGetReply> {
    return this.surface().request<SkillsGetReply>(GET_WIRE, req, { timeoutMs });
  }

  installSkill(req: SkillsInstallCall, timeoutMs = 60_000): Promise<SkillsInstallReply> {
    return this.surface().request<SkillsInstallReply>(INSTALL_WIRE, req, { timeoutMs });
  }

  updateSkill(req: SkillsUpdateCall, timeoutMs = 60_000): Promise<SkillsUpdateReply> {
    return this.surface().request<SkillsUpdateReply>(UPDATE_WIRE, req, { timeoutMs });
  }

  removeSkill(req: SkillsRemoveCall, timeoutMs = 15_000): Promise<SkillsRemoveReply> {
    return this.surface().request<SkillsRemoveReply>(REMOVE_WIRE, req, { timeoutMs });
  }

  listFiles(req: SkillsFilesListCall, timeoutMs = 15_000): Promise<SkillsFilesListReply> {
    return this.surface().request<SkillsFilesListReply>(FILES_LIST_WIRE, req, { timeoutMs });
  }

  readFile(req: SkillsFileReadCall, timeoutMs = 15_000): Promise<SkillsFileReadReply> {
    return this.surface().request<SkillsFileReadReply>(FILE_READ_WIRE, req, { timeoutMs });
  }

  sharePreview(req: SkillsSharePreviewCall, timeoutMs = 15_000): Promise<SkillsSharePreviewReply> {
    return this.surface().request<SkillsSharePreviewReply>(SHARE_PREVIEW_WIRE, req, { timeoutMs });
  }

  shareApply(req: SkillsShareApplyCall, timeoutMs = 30_000): Promise<SkillsShareApplyReply> {
    return this.surface().request<SkillsShareApplyReply>(SHARE_APPLY_WIRE, req, { timeoutMs });
  }

  shareRemove(req: SkillsShareRemoveCall, timeoutMs = 15_000): Promise<SkillsShareRemoveReply> {
    return this.surface().request<SkillsShareRemoveReply>(SHARE_REMOVE_WIRE, req, { timeoutMs });
  }

  shareResync(req: SkillsShareResyncCall, timeoutMs = 30_000): Promise<SkillsShareResyncReply> {
    return this.surface().request<SkillsShareResyncReply>(SHARE_RESYNC_WIRE, req, { timeoutMs });
  }
}

export const skillsApi = new SkillsPlugin();
