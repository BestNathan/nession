import type { CapabilityFacts, CapabilityId, CapabilityState } from '@/product/capability';
import type { Agent, Session } from '@/types';
import {
  PROTOCOL as STATUS_V2_PROTOCOL,
  VERSION as STATUS_V2_VERSION,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';

export const CODING_AGENT_CAPABILITY_ID: CapabilityId = 'coding-agent';
export const CODING_AGENT_TITLE = 'Conversation';
export const CODING_AGENT_SHORT_TITLE = 'Native';

const CODING_AGENT_COMMANDS = new Set([
  'claude',
  'claude.exe',
  'codex',
  'codex.exe',
  'agy',
  'agy.exe',
]);

export function isCodingAgentCommand(command: string): boolean {
  return CODING_AGENT_COMMANDS.has(command);
}

/**
 * Whether an Agent advertises the unified Coding Agent v2 status contract (#5710).
 *
 * Keeps the Workspace capability hidden on older Agents so unsupported hosts
 * never gain dead navigation chrome or alter existing baselines.
 */
export function agentSupportsUnifiedCodingAgent(
  agent: Pick<Agent, 'protocols'> | undefined,
): boolean {
  const versions = agent?.protocols?.protocols?.[STATUS_V2_PROTOCOL]?.versions;
  return Array.isArray(versions) && versions.includes(STATUS_V2_VERSION);
}

/**
 * Session-first presence for the Native Coding Agent Workspace capability (#5711).
 *
 * - Without a Session, `unavailable`.
 * - Without unified protocol support, stays `unavailable` unless already open
 *   (so an active view shows truthful recovery instead of vanishing).
 * - With a verified binding or active coding-agent foreground command, `active`.
 * - When a coding agent was previously observed in the Session, `relevant`.
 * - Otherwise `available` on unified-protocol Agents.
 */
export function resolveCodingAgentState(
  agent: Pick<Agent, 'protocols'> | undefined,
  session: Pick<Session, 'session_id' | 'coding_agent_binding'> | null,
  facts: CapabilityFacts | undefined,
  activeCapabilityId?: CapabilityId,
): CapabilityState {
  if (!session?.session_id) {
    return 'unavailable';
  }
  if (!agentSupportsUnifiedCodingAgent(agent)) {
    return activeCapabilityId === CODING_AGENT_CAPABILITY_ID ? 'available' : 'unavailable';
  }
  if (activeCapabilityId === CODING_AGENT_CAPABILITY_ID) {
    return 'active';
  }
  if (session.coding_agent_binding?.binding_state === 'verified') {
    return 'active';
  }
  const current = facts?.sessionForegroundCommand;
  if (current && isCodingAgentCommand(current)) {
    return 'active';
  }
  const observed = facts?.sessionObservedCommands ?? [];
  if (observed.some(isCodingAgentCommand)) {
    return 'relevant';
  }
  return 'available';
}
