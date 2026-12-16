import { agentDisplayName } from '@/shared/lib/format';
import type { Project } from '@/product/project/types';
import type { Agent, Session } from '@/types';

export type WebSessionView = 'flat' | 'project' | 'agent';
export type WebAgentStatus = 'online' | 'offline' | 'unknown' | 'degraded';

export const agentStatusLabels: Record<WebAgentStatus, string> = {
  online: 'Online',
  offline: 'Offline',
  unknown: 'Unknown',
  degraded: 'Degraded',
};

export const webSessionViews = [
  { value: 'flat', label: 'Sessions' },
  { value: 'project', label: 'By Project' },
  { value: 'agent', label: 'By Agent' },
] satisfies { value: WebSessionView; label: string }[];

export interface WebSessionFilters {
  project: string;
  agent: string;
  status: string;
}

export const emptyWebSessionFilters: WebSessionFilters = { project: '', agent: '', status: '' };

interface NavigationOption {
  value: string;
  label: string;
}

export interface WebSessionGroup {
  key: string;
  name: string;
  status?: string;
  sessions: Session[];
}

const noProject = { value: 'unbound', label: 'No project' };
const unavailableProject = { value: 'unavailable', label: 'Project unavailable' };

export function webSessionNavigation({
  sessions, agents, projects, projectLoading, staleAgentIds,
}: {
  sessions: Session[];
  agents: Agent[];
  projects: Project[];
  projectLoading: boolean;
  staleAgentIds: string[];
}) {
  const projectById = new Map(projects.map((project) => [project.project_id, project]));
  const agentById = new Map(agents.map((agent) => [agent.agent_id, agent]));
  const staleAgents = new Set(staleAgentIds);
  const nameCounts = new Map<string, number>();
  for (const agent of agents) {
    const name = agentDisplayName(agent);
    nameCounts.set(name, (nameCounts.get(name) ?? 0) + 1);
  }
  const projectOption = (session: Session): NavigationOption => {
    if (!session.project_id) {return noProject;}
    const project = projectById.get(session.project_id);
    if (project) {return { value: `project:${project.project_id}`, label: project.name };}
    return projectLoading
      ? { value: 'loading', label: 'Loading projects…' }
      : unavailableProject;
  };
  const agentOption = (id: string): NavigationOption => {
    const agent = agentById.get(id);
    if (!agent) {return { value: id, label: id };}
    const name = agentDisplayName(agent);
    return { value: id, label: (nameCounts.get(name) ?? 0) > 1 ? `${name} · ${id}` : name };
  };
  const agentStatus = (id: string): WebAgentStatus => {
    const status = agentById.get(id)?.status;
    return !status || (staleAgents.has(id) && status !== 'offline') ? 'unknown' : status;
  };
  const projectOptions = new Map(projects.map((project) => [
    `project:${project.project_id}`, { value: `project:${project.project_id}`, label: project.name },
  ]));
  const agentOptions = new Map(agents.map((agent) => [agent.agent_id, agentOption(agent.agent_id)]));
  for (const session of sessions) {
    const project = projectOption(session);
    projectOptions.set(project.value, project);
    agentOptions.set(session.agent_id, agentOption(session.agent_id));
  }
  function filter(query: string, filters: WebSessionFilters) {
    const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
    return sessions.filter((session) => {
      const project = projectOption(session);
      const agent = agentById.get(session.agent_id);
      const termsSource = [session.session_name, project.label, agent?.hostname, agent?.display_name, session.agent_id]
        .join(' ').toLowerCase();
      return (!filters.project || filters.project === project.value)
        && (!filters.agent || filters.agent === session.agent_id)
        && (!filters.status || filters.status === agentStatus(session.agent_id))
        && terms.every((term) => termsSource.includes(term));
    });
  }

  function groups(rows: Session[], view: Exclude<WebSessionView, 'flat'>): WebSessionGroup[] {
    const result = new Map<string, WebSessionGroup>();
    const trailing = new Map<string, WebSessionGroup>();
    for (const session of rows) {
      const group = view === 'project' ? projectOption(session) : agentOption(session.agent_id);
      const destination = view === 'project' && !group.value.startsWith('project:') ? trailing : result;
      const existing = destination.get(group.value);
      if (existing) {
        existing.sessions.push(session);
      } else {
        destination.set(group.value, {
          key: group.value,
          name: group.label,
          status: view === 'agent' ? agentStatusLabels[agentStatus(session.agent_id)] : undefined,
          sessions: [session],
        });
      }
    }
    return [...result.values(), ...trailing.values()];
  }

  return { projectOptions: [...projectOptions.values()], agentOptions: [...agentOptions.values()], filter, groups };
}
