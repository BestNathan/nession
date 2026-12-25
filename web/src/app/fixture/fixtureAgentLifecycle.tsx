import { useCallback, useMemo, useRef, useState } from 'react';
import {
  AgentLifecycleApiError,
  type AgentFilterRequest,
  type AgentRemovePreviewResponse,
  type AgentRemoveRequest,
  type AgentRemoveResponse,
  type AgentShellProps,
} from '@/product/agent/types';
import { agentDisplayName } from '@/shared/lib/format';
import type { Agent } from '@/types';

const INITIAL_LIFECYCLE_AGENTS: Agent[] = [
  {
    agent_id: 'devbox-01',
    hostname: 'devbox-01',
    display_name: 'devbox-01',
    ip_address: '10.0.0.11',
    port: 19091,
    status: 'online',
    session_count: 3,
    active_sessions: 1,
    last_heartbeat: '2026-09-01T11:59:30Z',
    registered_at: '2026-08-01T00:00:00Z',
    registry_revision: 12,
    connectivity_generation: 4,
    metadata: {
      tmux_version: '3.6b',
      os_version: 'Ubuntu 24.04',
      nession_version: '0.35.0',
      architecture: 'amd64',
      os: 'linux',
    },
    protocols: {
      provider: 'devbox-01',
      protocols: {
        'git.status': { versions: [1, 2], wire: ['git.status'] },
        'claude-code.transcripts': { versions: [1], wire: ['claude-code.transcripts'] },
        'agent.directory.list': { versions: [1], wire: ['agent.directory.list'] },
      },
    },
  },
  {
    agent_id: 'macbook-pro',
    hostname: 'macbook-pro.local',
    display_name: 'macbook-pro',
    ip_address: '10.0.0.12',
    port: 19091,
    status: 'degraded',
    session_count: 1,
    active_sessions: 0,
    last_heartbeat: '2026-09-01T11:42:00Z',
    registered_at: '2026-08-10T00:00:00Z',
    registry_revision: 7,
    connectivity_generation: 2,
    metadata: {
      tmux_version: '3.5a',
      os_version: 'macOS 15.2',
      nession_version: '0.34.1',
      architecture: 'arm64',
      os: 'darwin',
    },
    protocols: null,
  },
  {
    agent_id: 'gpu-remote-03',
    hostname: 'gpu-remote-03.internal',
    display_name: 'gpu-remote-03',
    ip_address: '10.0.4.23',
    port: 19091,
    status: 'offline',
    session_count: 2,
    active_sessions: 0,
    last_heartbeat: '2026-09-01T09:15:00Z',
    registered_at: '2026-07-15T00:00:00Z',
    registry_revision: 9,
    connectivity_generation: 3,
    metadata: {
      tmux_version: '3.4',
      os_version: 'Ubuntu 22.04',
      nession_version: '0.33.0',
      architecture: 'amd64',
      os: 'linux',
    },
    protocols: null,
  },
  {
    agent_id: 'retired-box',
    hostname: 'retired-box.old',
    display_name: 'retired-box',
    ip_address: '10.0.9.40',
    port: 19091,
    status: 'offline',
    session_count: 0,
    active_sessions: 0,
    last_heartbeat: '2026-08-29T04:00:00Z',
    registered_at: '2026-06-01T00:00:00Z',
    registry_revision: 5,
    connectivity_generation: 1,
    metadata: {
      tmux_version: '3.4',
      os_version: 'Debian 12',
      nession_version: '0.32.0',
      architecture: 'amd64',
      os: 'linux',
    },
    protocols: null,
  },
];

const FIXTURE_STALE_IDS = ['macbook-pro'];

function buildFixturePreview(agent: Agent): AgentRemovePreviewResponse {
  const rev = agent.registry_revision ?? 1;
  const gen = agent.connectivity_generation ?? 1;

  if (agent.agent_id === 'gpu-remote-03') {
    return {
      agent_id: agent.agent_id,
      display_name: agent.display_name ?? null,
      hostname: agent.hostname,
      status: agent.status,
      registry_revision: rev,
      connectivity_generation: gen,
      permitted: false,
      blockers: [
        {
          kind: 'session',
          code: 'session_present',
          ref_id: 'gpu-remote-03:train-run',
          display_name: 'Session gpu-remote-03:train-run',
          remediation: 'Kill or migrate this session before removing the agent.',
          redacted: false,
        },
        {
          kind: 'attention',
          code: 'unresolved_attention',
          ref_id: 'attn-gpu-1',
          display_name: 'Unresolved attention item (pending)',
          remediation: 'Resolve or acknowledge the pending attention request.',
          redacted: false,
        },
        {
          kind: 'project_location',
          code: 'project_location_bound',
          ref_id: 'proj-ml-core',
          display_name: 'Project Location: ml-core',
          remediation: 'Remove or reassign this agent location in Project Settings.',
          redacted: false,
        },
        {
          kind: 'timer',
          code: 'timer_assigned',
          ref_id: null,
          display_name: 'Restricted timer assignment (redacted)',
          remediation: 'Contact a workspace owner to unassign the restricted timer.',
          redacted: true,
        },
      ],
      historical_records_preserved: true,
      scope_summary:
        'Removing deletes only the Server registry record. Remote processes and files are untouched.',
    };
  }

  if (agent.status !== 'offline') {
    return {
      agent_id: agent.agent_id,
      display_name: agent.display_name ?? null,
      hostname: agent.hostname,
      status: agent.status,
      registry_revision: rev,
      connectivity_generation: gen,
      permitted: false,
      blockers: [
        {
          kind: 'connectivity',
          code: 'agent_not_offline',
          ref_id: agent.agent_id,
          display_name: `Agent status is ${agent.status}`,
          remediation: 'Stop or disconnect the agent and wait for confirmed offline state.',
          redacted: false,
        },
      ],
      historical_records_preserved: true,
      scope_summary:
        'Removing deletes only the Server registry record. Remote processes and files are untouched.',
    };
  }

  return {
    agent_id: agent.agent_id,
    display_name: agent.display_name ?? null,
    hostname: agent.hostname,
    status: agent.status,
    registry_revision: rev,
    connectivity_generation: gen,
    permitted: true,
    blockers: [],
    historical_records_preserved: true,
    scope_summary:
      'Deletes only the Server registry record. Remote host processes, files, and credentials are not touched.',
  };
}

export interface FixtureAgentLifecycleState {
  active: boolean;
  agents: Agent[];
  staleAgents: string[];
  agentShell: AgentShellProps;
}

function useFixtureLifecycleMutations({
  agents,
  setAgents,
  injectError,
  setCommittedAgentLabel,
  setCommittedRemoval,
  setRemovalIntentAgentId,
}: {
  agents: Agent[];
  setAgents: React.Dispatch<React.SetStateAction<Agent[]>>;
  injectError: string | null;
  setCommittedAgentLabel: (label: string | null) => void;
  setCommittedRemoval: (res: AgentRemoveResponse | null) => void;
  setRemovalIntentAgentId: (id: string | null) => void;
}) {
  const idempotencyRef = useRef(new Map<string, AgentRemoveResponse>());
  const injectedOnceRef = useRef(false);

  const onPreviewRemove = useCallback(
    async (agentId: string): Promise<AgentRemovePreviewResponse> => {
      const target = agents.find((a) => a.agent_id === agentId);
      if (!target) {
        throw new AgentLifecycleApiError({
          success: false,
          code: 'not_found',
          error: `Agent ${agentId} is no longer present in the active registry.`,
        });
      }
      return buildFixturePreview(target);
    },
    [agents],
  );

  const onConfirmRemove = useCallback(
    async (req: AgentRemoveRequest): Promise<AgentRemoveResponse> => {
      const existing = idempotencyRef.current.get(req.idempotency_key);
      if (existing) {
        const replayed = { ...existing, replayed: true };
        setCommittedRemoval(replayed);
        setRemovalIntentAgentId(null);
        return replayed;
      }

      if (injectError === 'stale_revision' && !injectedOnceRef.current) {
        injectedOnceRef.current = true;
        setAgents((prev) =>
          prev.map((a) =>
            a.agent_id === req.agent_id
              ? { ...a, registry_revision: (a.registry_revision ?? 1) + 1 }
              : a,
          ),
        );
        throw new AgentLifecycleApiError({
          success: false,
          code: 'stale_revision',
          error: 'Registry revision changed on the Server. Preview refreshed.',
          current_revision: req.expected_revision + 1,
          current_connectivity_generation: req.expected_connectivity_generation,
        });
      }

      const target = agents.find((a) => a.agent_id === req.agent_id);
      if (!target) {
        throw new AgentLifecycleApiError({
          success: false,
          code: 'already_removed',
          error: 'Agent has already been removed from the registry.',
        });
      }

      const preview = buildFixturePreview(target);
      if (!preview.permitted) {
        throw new AgentLifecycleApiError({
          success: false,
          code: 'blockers_present',
          error: 'Removal blocked by live references.',
          blockers: preview.blockers,
        });
      }

      const committed: AgentRemoveResponse = {
        success: true,
        agent_id: target.agent_id,
        committed_revision: req.expected_revision + 1,
        fenced_through_generation: req.expected_connectivity_generation,
        idempotency_key: req.idempotency_key,
        replayed: false,
        historical_records_preserved: true,
      };
      idempotencyRef.current.set(req.idempotency_key, committed);
      setCommittedAgentLabel(agentDisplayName(target));
      setCommittedRemoval(committed);
      setRemovalIntentAgentId(null);
      setAgents((prev) => prev.filter((a) => a.agent_id !== target.agent_id));
      return committed;
    },
    [agents, injectError, setAgents, setCommittedAgentLabel, setCommittedRemoval, setRemovalIntentAgentId],
  );

  return { onPreviewRemove, onConfirmRemove };
}

/**
 * Deterministic Agent lifecycle fixture gated on `?agentLifecycle=canonical` (#5660).
 *
 * Returns `null` for all other fixture routes so existing golden screenshots and
 * fixtures remain completely unchanged.
 */
export function useFixtureAgentLifecycle(
  search: string,
  onCloseProject: () => void,
): FixtureAgentLifecycleState | null {
  const params = new URLSearchParams(search);
  const active = params.get('agentLifecycle') === 'canonical';
  const injectError = params.get('agentLifecycleError');

  const [agents, setAgents] = useState<Agent[]>(INITIAL_LIFECYCLE_AGENTS);
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);
  const [removalIntentAgentId, setRemovalIntentAgentId] = useState<string | null>(null);
  const [committedRemoval, setCommittedRemoval] = useState<AgentRemoveResponse | null>(null);
  const [committedAgentLabel, setCommittedAgentLabel] = useState<string | null>(null);
  const [agentFilterRequest, setAgentFilterRequest] = useState<AgentFilterRequest | null>(null);
  const filterNonceRef = useRef(0);

  const onOpenDetails = useCallback(
    (agent: Agent) => {
      onCloseProject();
      setRemovalIntentAgentId(null);
      setCommittedRemoval(null);
      setCommittedAgentLabel(null);
      setSelectedAgentId(agent.agent_id);
    },
    [onCloseProject],
  );
  const onStartRemove = useCallback(
    (agent: Agent) => {
      onCloseProject();
      setCommittedRemoval(null);
      setCommittedAgentLabel(null);
      setSelectedAgentId(agent.agent_id);
      setRemovalIntentAgentId(agent.agent_id);
    },
    [onCloseProject],
  );
  const onCloseDetails = useCallback(() => {
    setSelectedAgentId(null);
    setRemovalIntentAgentId(null);
    setCommittedRemoval(null);
    setCommittedAgentLabel(null);
  }, []);
  const onViewSessions = useCallback(
    (agent: Agent) => {
      onCloseProject();
      setSelectedAgentId(null);
      setRemovalIntentAgentId(null);
      setCommittedRemoval(null);
      setCommittedAgentLabel(null);
      filterNonceRef.current += 1;
      setAgentFilterRequest({ agentId: agent.agent_id, nonce: filterNonceRef.current });
    },
    [onCloseProject],
  );
  const { onPreviewRemove, onConfirmRemove } = useFixtureLifecycleMutations({
    agents,
    setAgents,
    injectError,
    setCommittedAgentLabel,
    setCommittedRemoval,
    setRemovalIntentAgentId,
  });
  const onCancelRemove = useCallback(() => setRemovalIntentAgentId(null), []);

  const agentShell = useMemo<AgentShellProps>(
    () => ({
      selectedAgentId,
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
    }),
    [
      selectedAgentId,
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
    ],
  );

  if (!active) {
    return null;
  }

  return { active: true, agents, staleAgents: FIXTURE_STALE_IDS, agentShell };
}
