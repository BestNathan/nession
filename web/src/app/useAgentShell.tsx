import { useCallback, useRef, useState } from 'react';
import { agentsApi } from '@/product/agent';
import type {
  AgentFilterRequest,
  AgentRemoveRequest,
  AgentRemoveResponse,
  AgentShellProps,
} from '@/product/agent/types';
import { agentDisplayName } from '@/shared/lib/format';
import type { useShellState } from '@/app/useShellState';
import type { Agent } from '@/types';

/**
 * Agent Details destination and server-fenced removal actions for the shipped shell (#5660).
 *
 * Mirrors `useProjectShell`: Agent Details is a sibling destination that leaves
 * `selectedId` (and the mounted Terminal) untouched across Details / Back.
 */
export function useAgentShell(state: ReturnType<typeof useShellState>): AgentShellProps {
  const [removalIntentAgentId, setRemovalIntentAgentId] = useState<string | null>(null);
  const [committedRemoval, setCommittedRemoval] = useState<AgentRemoveResponse | null>(null);
  const [committedAgentLabel, setCommittedAgentLabel] = useState<string | null>(null);
  const [agentFilterRequest, setAgentFilterRequest] = useState<AgentFilterRequest | null>(null);
  const filterNonceRef = useRef(0);

  const onOpenDetails = useCallback(
    (agent: Agent) => {
      setRemovalIntentAgentId(null);
      setCommittedRemoval(null);
      setCommittedAgentLabel(null);
      state.handleSelectAgent(agent.agent_id);
    },
    [state],
  );

  const onStartRemove = useCallback(
    (agent: Agent) => {
      setCommittedRemoval(null);
      setCommittedAgentLabel(null);
      setRemovalIntentAgentId(agent.agent_id);
      state.handleSelectAgent(agent.agent_id);
    },
    [state],
  );

  const onCloseDetails = useCallback(() => {
    setRemovalIntentAgentId(null);
    setCommittedRemoval(null);
    setCommittedAgentLabel(null);
    state.handleCloseAgent();
  }, [state]);

  const onViewSessions = useCallback(
    (agent: Agent) => {
      setRemovalIntentAgentId(null);
      setCommittedRemoval(null);
      setCommittedAgentLabel(null);
      state.handleCloseAgent();
      state.handleCloseProject();
      filterNonceRef.current += 1;
      setAgentFilterRequest({ agentId: agent.agent_id, nonce: filterNonceRef.current });
    },
    [state],
  );

  const onPreviewRemove = useCallback((agentId: string) => {
    return agentsApi.previewRemoveAgent(agentId);
  }, []);

  const onConfirmRemove = useCallback(
    async (req: AgentRemoveRequest) => {
      const target = state.data.agents.find((a) => a.agent_id === req.agent_id);
      const label = target ? agentDisplayName(target) : req.agent_id;
      const result = await agentsApi.removeAgent(req);
      setCommittedRemoval(result);
      setCommittedAgentLabel(label);
      setRemovalIntentAgentId(null);
      void state.data.refreshAgents();
      return result;
    },
    [state.data],
  );

  const onCancelRemove = useCallback(() => {
    setRemovalIntentAgentId(null);
  }, []);

  return {
    selectedAgentId: state.selectedAgentId,
    removalIntentAgentId,
    committedRemoval,
    committedAgentLabel,
    agentFilterRequest,
    onOpenDetails,
    onStartRemove,
    onCloseDetails,
    onViewSessions,
    onPreviewRemove,
    onConfirmRemove,
    onCancelRemove,
  };
}
