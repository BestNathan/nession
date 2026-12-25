import type { Agent } from '@/types';

/**
 * Process discovery wire types (`#2514`).
 *
 * Re-exported from the generated contract rather than restated: the Rust
 * contract is the owner and the generated file is its projection.
 */
export type {
  DiscoveredProcess,
  PaneProcessSnapshot,
  ProcessCoverage,
  ProcessDiscoveryLimits,
  ProcessDiscoveryMethod,
  ProcessMetric,
  ProcessMetricState,
  ProcessSnapshot,
} from '@/generated/protocol/core/server-session-processes/v1';

/** Wire response of `client.agents.list` (correlated by request id). */
export interface AgentsListResponse {
  agents: Agent[];
}

/** Wire response of `client.agent.rename`. */
export interface AgentRenameResponse {
  success: boolean;
  error?: string;
  agent?: Agent;
}

/** Wire response of `client.agent.delete` (legacy fail-closed endpoint). */
export interface AgentDeleteResponse {
  success: boolean;
  code?: string;
  error?: string;
}

/**
 * Agent lifecycle wire types (#5660).
 *
 * Re-exported from the generated contracts rather than restated: the Rust
 * contract is the owner and the generated files are its projection.
 */
export type {
  AgentGetResponse,
  AgentLifecycleError,
  AgentLifecycleErrorCode,
  AgentRemovalBlocker,
  AgentRemovalBlockerKind,
  AgentTombstoneInfo,
} from '@/generated/protocol/core/server-agent-get/v1';
export type { AgentRemovePreviewResponse } from '@/generated/protocol/core/server-agent-remove-preview/v1';
export type {
  AgentRemovePayload as AgentRemoveRequest,
  AgentRemoveResponse,
} from '@/generated/protocol/core/server-agent-remove/v1';
export type { AgentReenrollResponse } from '@/generated/protocol/core/server-agent-reenroll/v1';

import type {
  AgentLifecycleError,
  AgentLifecycleErrorCode,
  AgentRemovalBlocker,
} from '@/generated/protocol/core/server-agent-get/v1';
import type { AgentRemovePreviewResponse } from '@/generated/protocol/core/server-agent-remove-preview/v1';
import type {
  AgentRemovePayload,
  AgentRemoveResponse,
} from '@/generated/protocol/core/server-agent-remove/v1';

/** Typed error thrown when the Server refuses an Agent lifecycle request (#5660). */
export class AgentLifecycleApiError extends Error {
  readonly code: AgentLifecycleErrorCode;
  readonly currentRevision?: number | null;
  readonly currentConnectivityGeneration?: number | null;
  readonly blockers?: AgentRemovalBlocker[] | null;

  constructor(err: AgentLifecycleError) {
    super(err.error || err.code);
    this.name = 'AgentLifecycleApiError';
    this.code = err.code;
    this.currentRevision = err.current_revision;
    this.currentConnectivityGeneration = err.current_connectivity_generation;
    this.blockers = err.blockers;
  }
}

/** One-shot request to filter ordinary Sessions to a specific Agent. */
export interface AgentFilterRequest {
  agentId: string;
  nonce: number;
}

/** Shell-owned navigation and removal handlers for Agent rows (#5660). */
export interface AgentShellProps {
  /** Agent currently open in the standalone sibling/pushed Agent Details route. */
  selectedAgentId: string | null;
  /** Non-null when Details should immediately open the removal preview panel. */
  removalIntentAgentId: string | null;
  /** Snapshot of the last committed removal so the confirmation screen survives list sync. */
  committedRemoval: AgentRemoveResponse | null;
  /** Display name captured before the Agent left the live registry list. */
  committedAgentLabel: string | null;
  /** One-shot filter trigger applied by Sidebar / AppSessionsSurface. */
  agentFilterRequest?: AgentFilterRequest | null;
  /** Open the standalone Agent Details route without changing selected Session. */
  onOpenDetails: (agent: Agent) => void;
  /** Open Agent Details and request a fresh removal preview. */
  onStartRemove: (agent: Agent) => void;
  /** Leave Agent Details and preserve selected Session + filters. */
  onCloseDetails: () => void;
  /** Filter ordinary Sessions by this Agent without hiding Needs attention (#5658). */
  onViewSessions: (agent: Agent) => void;
  /** Fetch the server-owned removal preview. */
  onPreviewRemove: (agentId: string) => Promise<AgentRemovePreviewResponse>;
  /** Submit a CAS-guarded removal mutation. */
  onConfirmRemove: (req: AgentRemovePayload) => Promise<AgentRemoveResponse>;
  /** Clear the removal preview intent without leaving Agent Details. */
  onCancelRemove: () => void;
}

export function emptyAgentShell(): AgentShellProps {
  return {
    selectedAgentId: null,
    removalIntentAgentId: null,
    committedRemoval: null,
    committedAgentLabel: null,
    agentFilterRequest: null,
    onOpenDetails: () => {},
    onStartRemove: () => {},
    onCloseDetails: () => {},
    onViewSessions: () => {},
    onPreviewRemove: () => Promise.reject(new Error('Agent removal preview unavailable')),
    onConfirmRemove: () => Promise.reject(new Error('Agent removal unavailable')),
    onCancelRemove: () => {},
  };
}
