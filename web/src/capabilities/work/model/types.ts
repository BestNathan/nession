import type { Session } from '@/types';
import type { NativeWorkStatus } from '@/generated/protocol/core/server-work-list/v1';
import type { WorkRef, WorkRefKind } from './workRef';

export const WORK_CAPABILITY_ID = 'work';
export const WORK_TITLE = 'Work';

export type WorkSourceTab = 'nession' | 'github' | 'session';
export type WorkGithubStateFilter = 'open' | 'closed' | 'all';

export interface WorkSourceCapabilities {
  canCreate: boolean;
  canEdit: boolean;
  canChangeStatus: boolean;
  canDelete: boolean;
  canRefresh: boolean;
  isExternal: boolean;
}

export interface WorkItemSummary {
  ref: WorkRef;
  title: string;
  status: string;
  descriptionPreview?: string | null;
  projectId?: string | null;
  labels?: readonly string[];
  author?: string | null;
  updatedAt?: string | null;
  externalUrl?: string | null;
}

export interface WorkItemDetail extends WorkItemSummary {
  description?: string | null;
  createdAt?: string | null;
}

export interface WorkSourceError {
  code: string;
  message: string;
  retryAfterSeconds?: number | null;
}

export interface WorkRepositoryContext {
  host: string;
  owner: string;
  repo: string;
  remoteName: string;
  sourceUrl: string;
  branch?: string | null;
  choices: readonly { remoteName: string; host: string; owner: string; repo: string }[];
}

export type WorkSourceListResult =
  | {
      kind: 'ok';
      items: WorkItemSummary[];
      repository?: WorkRepositoryContext | null;
      hasMore?: boolean;
      nextCursor?: string | null;
    }
  | {
      kind: 'error';
      error: WorkSourceError;
      repository?: WorkRepositoryContext | null;
    };

export type WorkSourceDetailResult =
  | {
      kind: 'ok';
      item: WorkItemDetail;
      repository?: WorkRepositoryContext | null;
    }
  | {
      kind: 'degraded';
      ref: WorkRef;
      reasonCode: string;
      reasonMessage: string;
      externalUrl: string | null;
    }
  | {
      kind: 'error';
      error: WorkSourceError;
    };

export interface WorkNativeDraft {
  title: string;
  description?: string | null;
  status: NativeWorkStatus;
  project_id?: string | null;
}

export interface WorkMutationResult {
  success: boolean;
  item?: WorkItemDetail;
  deletedBindingsCount?: number;
  error?: string;
  errorKind?: string;
}

export interface WorkAdapterContext {
  session?: Session | null;
  agentId?: string | null;
  remoteName?: string;
  statusFilter?: string;
  refresh?: boolean;
}

export interface WorkSourceAdapter {
  readonly kind: WorkRefKind;
  readonly label: string;
  readonly capabilities: WorkSourceCapabilities;
  formatKey(ref: WorkRef): string;
  formatShortLabel(ref: WorkRef): string;
  list(ctx: WorkAdapterContext): Promise<WorkSourceListResult>;
  get(ref: WorkRef, ctx: WorkAdapterContext): Promise<WorkSourceDetailResult>;
  create?(draft: WorkNativeDraft): Promise<WorkMutationResult>;
  update?(workId: string, draft: WorkNativeDraft): Promise<WorkMutationResult>;
  delete?(workId: string): Promise<WorkMutationResult>;
}

// ── Cross-capability runtime bridge injected by app/ ────────────────────

export interface WorkGithubRepositoryResponse {
  state: 'ok' | 'error';
  resolution?: 'resolved' | 'no_remote' | 'ambiguous' | 'host_not_allowed' | 'unsupported_host' | 'not_a_repository';
  repository?: {
    host: string;
    owner: string;
    repo: string;
    remote_name: string;
    source_url: string;
  } | null;
  branch?: string | null;
  choices?: readonly { remote_name: string; host: string; owner: string; repo: string }[];
  code?: string;
  message?: string;
  retry_after_seconds?: number | null;
}

export interface WorkGithubIssuesResponse {
  state: 'ok' | 'error';
  repository?: {
    host: string;
    owner: string;
    repo: string;
    remote_name: string;
    source_url: string;
  };
  issues?: readonly {
    number: number;
    title: string;
    state: string;
    author: { login: string };
    labels: readonly { name: string; color?: string | null }[];
    updated_at: string;
    url: string;
  }[];
  has_more?: boolean;
  next_cursor?: string | null;
  code?: string;
  message?: string;
  retry_after_seconds?: number | null;
}

export interface WorkGithubIssueDetailResponse {
  state: 'ok' | 'error';
  repository?: {
    host: string;
    owner: string;
    repo: string;
    remote_name: string;
    source_url: string;
  };
  issue?: {
    number: number;
    title: string;
    state: string;
    author: { login: string };
    labels: readonly { name: string; color?: string | null }[];
    created_at: string;
    updated_at: string;
    url: string;
    body: string;
  };
  code?: string;
  message?: string;
  retry_after_seconds?: number | null;
}

/**
 * Narrow transport view over `githubApi` (#1290).
 * Notice: NO host/owner/repo fields exist on any request method.
 */
export interface WorkGithubTransport {
  repository(req: { agent_id: string; session: string; remote_name?: string }): Promise<WorkGithubRepositoryResponse>;
  issues(req: {
    agent_id: string;
    session: string;
    remote_name?: string;
    state?: WorkGithubStateFilter;
    limit?: number;
    cursor?: string;
    refresh?: boolean;
  }): Promise<WorkGithubIssuesResponse>;
  issueDetail(req: {
    agent_id: string;
    session: string;
    remote_name?: string;
    number: number;
  }): Promise<WorkGithubIssueDetailResponse>;
}

export interface WorkCodingAgentProvider {
  provider_id: string;
  display_name: string;
}

export type WorkCodingAgentDispatchResult =
  | {
      ok: true;
      providerId: string;
      operationRequestId: string;
      outcomeLabel: string;
      dispatchedAt: number;
    }
  | {
      ok: false;
      code: string;
      message: string;
    };

export interface WorkCodingAgentBridge {
  listProviders(agentId: string): Promise<WorkCodingAgentProvider[]>;
  dispatchPrompt(params: {
    agentId: string;
    session: Session;
    providerId: string;
    prompt: string;
  }): Promise<WorkCodingAgentDispatchResult>;
}

export interface WorkRuntimeBridge {
  sessions: readonly Session[];
  onOpenSession?: (session: Session) => void;
  createSession: (req: {
    agentId: string;
    name: string;
    workingDir?: string;
  }) => Promise<{
    success: boolean;
    sessionId?: string;
    instanceId?: string | null;
    error?: string;
  }>;
  refreshSessions?: () => Promise<void>;
  github: WorkGithubTransport;
  codingAgent: WorkCodingAgentBridge;
}
