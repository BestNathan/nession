import { Button } from '@/components/ui/button'
import type { WebAgentInfo } from '@/generated/protocol/core/server-agent-list/v1'

export function AgentRegistryView({ agents, openSessions }: { agents: WebAgentInfo[]; openSessions: (agentId: string) => void }) {
  if (!agents.length) {return <p>No registered Agents.</p>}
  return <>
    <p className="secondary">Server registry observations</p>
    <ul className="rows">{agents.map(agent => (
      <li key={agent.agent_id}>
        <div className="row">
          <div>
            <strong>{agent.display_name || agent.hostname}</strong> <span className="secondary">{agent.status || 'unknown'}</span>
            <p className="secondary">{agent.session_count} registered · {agent.active_sessions} attached{agent.status !== 'online' && ' · may be stale'}</p>
          </div>
          <Button variant="outline" size="sm" onClick={() => openSessions(agent.agent_id)}>Sessions</Button>
        </div>
        <details><summary>Registry details</summary>
          <p>{agent.metadata?.os_version || 'OS unavailable'} · {agent.metadata?.architecture || 'Architecture unavailable'} · {agent.metadata?.nession_version || 'Version unavailable'}</p>
          <p>Heartbeat · {agent.last_heartbeat || 'Unavailable'}</p>
          {agent.addresses?.map((probe, index) => <p key={index}>Probe {index + 1} · {probe.status}{typeof probe.rtt_ms === 'number' && ` · ${probe.rtt_ms} ms`}</p>)}
          <p>Protocols · {agent.protocols ? Object.keys(agent.protocols.protocols).join(", ") || "None advertised" : 'Unavailable'}</p>
        </details>
      </li>
    ))}</ul>
  </>
}
