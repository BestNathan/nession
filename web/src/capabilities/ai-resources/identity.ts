import type { CapabilityId, CapabilityState } from '@/product/capability';
import type { Agent, Session } from '@/types';
import { PROTOCOL as AGENT_SKILLS_LIST_PROTOCOL } from '@/generated/protocol/core/agent-skills-list/v1';
import { PROTOCOL as AGENT_MCP_CONFIG_LIST_PROTOCOL } from '@/generated/protocol/core/agent-mcp-config-list/v1';

export const AI_RESOURCES_CAPABILITY_ID: CapabilityId = 'ai';
export const AI_RESOURCES_TITLE = 'AI';

/** Reachable App Workspace routes for exhaustive scroll-coverage verification. */
export type AiResourcesAppRoute = 'skills-list' | 'skills-detail' | 'mcp-list' | 'mcp-detail';

export type AiResourcesDomainTab = 'skills' | 'mcp';

/**
 * Whether the owning Agent advertises either user-level Skills or MCP Config
 * protocol units at v1.
 */
export function agentSupportsAiResources(agent: Pick<Agent, 'protocols'> | undefined): boolean {
  const map = agent?.protocols?.protocols;
  if (!map) {
    return false;
  }
  const skills = map[AGENT_SKILLS_LIST_PROTOCOL]?.versions;
  const mcp = map[AGENT_MCP_CONFIG_LIST_PROTOCOL]?.versions;
  return (
    (Array.isArray(skills) && skills.includes(1)) ||
    (Array.isArray(mcp) && mcp.includes(1))
  );
}

/**
 * Workspace presence policy for AI Resources (`#3251`).
 *
 * - Visible (`available`) when the current Session's Agent advertises either
 *   `agent.skills.list` v1 or `agent.mcp-config.list` v1.
 * - Stays `available` while actively open so no-session / offline / unsupported
 *   states render truthfully rather than silently vanishing.
 * - Hidden (`unavailable`) on Agents without AI resource units when not open,
 *   preserving quiet navigation and all existing visual baselines.
 */
export function resolveAiResourcesState(
  agent: Pick<Agent, 'protocols' | 'status'> | undefined,
  session: Pick<Session, 'session_id'> | null,
  activeCapabilityId?: CapabilityId,
): CapabilityState {
  if (activeCapabilityId === AI_RESOURCES_CAPABILITY_ID) {
    return 'available';
  }
  if (!session || !agent) {
    return 'unavailable';
  }
  return agentSupportsAiResources(agent) ? 'available' : 'unavailable';
}
