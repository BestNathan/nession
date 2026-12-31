import { AppLayout } from '@/app/experiences/app/AppLayout';
import { useAppLayer } from '@/app/experiences/app/useAppLayer';
import { WebLayout, type MainProps } from '@/app/experiences/web/WebLayout';
import {
  resolveExperienceMode,
  type ExperienceMode,
} from '@/app/experienceMode';
import type { SortDirection, SortField, StatusFilter } from '@/app/useDashboard';
import type { DomainState } from '@/product/session/model/domainState';
import type { Surface } from '@/app/patterns/SessionHeader';
import type { CapabilityId } from '@/product/capability';
import type { FileOps } from '@/capabilities/files';
import type { Agent, Session } from '@/types';
import type { ConnectionState } from '@/platform/socket';
import {
  emptyProjectShell,
  type ProjectShellProps,
  type SessionProjectContext,
} from '@/product/project/types';
import { ProjectDetail } from '@/product/project/components/ProjectDetail';
import { SessionProjectDialog } from '@/product/project/components/SessionProjectDialog';
import { resolveFocusedProject, relatedSessionsFor } from '@/product/project/model/focusedProject';
import { ArrowLeft } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { agentDisplayName } from '@/shared/lib/format';
import { AppProjectDetail } from '@/app/patterns/AppProjectDetail';
import { AppAgentDetail } from '@/app/patterns/AppAgentDetail';
import { AgentLifecycleDetail } from '@/product/agent/components/AgentLifecycleDetail';
import { emptyAgentShell, type AgentShellProps } from '@/product/agent/types';
import { useSessionProjectBinding } from '@/app/useSessionProjectBinding';
import { buildWorkRuntimeBridge } from '@/app/workspace/workRuntime';
import { useMemo } from 'react';

export interface WorkspaceRegionProps {
  connectionStatus: ConnectionState;
  agents: Agent[];
  filteredSessions: Session[];
  /** Every Session, for the focused Project's related-Session list. */
  sessions?: Session[];
  serverScope?: string;
  /**
   * Total Sessions before search/filter. The collapsed rail quotes this so a
   * hidden filter never redefines what the number means (#1196 §3).
   */
  totalSessionCount: number;
  staleAgents: string[];
  selectedId: string | null;
  clientSessionId: string;
  loadingSessions: boolean;
  searchQuery: string;
  setSearchQuery: (q: string) => void;
  statusFilter: StatusFilter;
  setStatusFilter: (f: StatusFilter) => void;
  sortField: SortField;
  sortDirection: SortDirection;
  toggleSort: (field: SortField) => void;
  isSearchActive: boolean;
  selectedSession: Session | null;
  selectedAgent: Agent | undefined;
  domain: DomainState | null;
  surface: Surface;
  tool: CapabilityId;
  fileOps: FileOps | null;
  onCreate: () => void;
  onRefresh: () => void;
  refreshingSessions?: boolean;
  refreshingAgents?: boolean;
  onRefreshAgents?: () => void;
  onSelect: (session: Session) => void;
  onOpenWorktreeSession?: (worktree: import('@/capabilities/git/types').GitWorktree) => Promise<void>;
  onConfigure: (session: Session) => void;
  onKill: (session: Session) => void;
  onViewSessionDetails?: (session: Session) => void;
  onEditSessionDetails?: (session: Session) => void;
  onSurfaceChange: (surface: Surface) => void;
  onToolChange: (tool: CapabilityId) => void;
  isWide: boolean;
  /**
   * Explicit experience route (`?experience=web|app`). Absent keeps the
   * viewport default; a narrow viewport may explicitly keep the Web drawer.
   */
  experienceOverride?: ExperienceMode;
  showList: boolean;
  /** Mobile: leave the list overlay and return to the session detail. */
  onCloseDrawer: () => void;
  showDetail: boolean;
  onBackToSessions?: () => void;
  /** Project data and maintenance callbacks; a Project is independent of Session. */
  projectShell?: ProjectShellProps;
  /** Agent Details and registry removal callbacks; independent of Session (#5660). */
  agentShell?: AgentShellProps;
  /**
   * Fixture/testing override for the terminal. Defaults to the real attached
   * terminal. Applies only to the wide (non-spatial) render path; the spatial
   * layout always uses the real terminal. See `ShellMain.terminal` for the node
   * and function forms.
   */
  terminal?: MainProps['terminal'];
}

function buildAgentDetailNodes({
  agentShell,
  agents,
  sessions,
  staleAgents,
}: {
  agentShell: AgentShellProps;
  agents: Agent[];
  sessions: Session[];
  staleAgents: string[];
}) {
  const selectedDetailAgentId = agentShell.selectedAgentId;
  if (!selectedDetailAgentId) {
    return { agentDetail: undefined, appAgentDetail: null };
  }
  const selectedDetailAgent =
    agents.find((agent) => agent.agent_id === selectedDetailAgentId) ?? null;
  const detailTitle = selectedDetailAgent
    ? agentDisplayName(selectedDetailAgent)
    : agentShell.committedAgentLabel ?? selectedDetailAgentId;
  const sharedProps = {
    agent: selectedDetailAgent,
    agentId: selectedDetailAgentId,
    sessions,
    staleAgentIds: staleAgents,
    openRemovalPreview: agentShell.removalIntentAgentId === selectedDetailAgentId,
    committedRemoval: agentShell.committedRemoval,
    committedAgentLabel: agentShell.committedAgentLabel,
    onViewSessions: agentShell.onViewSessions,
    onPreviewRemove: agentShell.onPreviewRemove,
    onConfirmRemove: agentShell.onConfirmRemove,
    onCancelRemove: agentShell.onCancelRemove,
  };
  return {
    agentDetail: (
      <div className="flex min-h-0 flex-1 flex-col">
        <header className="flex shrink-0 items-center gap-[var(--nession-shell-space-3)] border-b border-border px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-2)]">
          <Button
            type="button"
            variant="ghost"
            size="sm"
            data-testid="agent-detail-back"
            onClick={() => agentShell.onCloseDetails()}
          >
            <ArrowLeft aria-hidden />
            Back to session
          </Button>
          <h1 data-testid="agent-detail-title" className={chromeSansRole('title')}>
            {detailTitle}
          </h1>
        </header>
        <div className="min-h-0 flex-1 overflow-y-auto">
          <AgentLifecycleDetail {...sharedProps} />
        </div>
      </div>
    ),
    appAgentDetail: (
      <AppAgentDetail {...sharedProps} onBack={agentShell.onCloseDetails} />
    ),
  };
}

function buildProjectDetailNodes(
  projectShell: ProjectShellProps,
  agents: Agent[],
) {
  const selectedProject =
    projectShell.projects.find(
      (project) => project.project_id === projectShell.selectedProjectId,
    ) ?? null;
  return {
    projectDetail: selectedProject ? (
      <ProjectDetail
        project={selectedProject}
        agents={agents}
        onCreateSession={projectShell.onCreateSession}
        onSettings={projectShell.onSettings}
      />
    ) : undefined,
    appProjectDetail: selectedProject ? (
      <AppProjectDetail
        project={selectedProject}
        agents={agents}
        onCreateSession={projectShell.onCreateSession}
        onSettings={projectShell.onSettings}
        onBack={projectShell.onClose}
      />
    ) : null,
  };
}

function buildSessionProjectContext({
  selectedSession,
  sessions,
  projectShell,
  onAssociate,
  onOpenSession,
}: {
  selectedSession: Session | null;
  sessions: Session[];
  projectShell: ProjectShellProps;
  onAssociate: (session: Session) => void;
  onOpenSession: (session: Session) => void;
}): { focusedProject: ReturnType<typeof resolveFocusedProject>; sessionProject: SessionProjectContext | undefined } {
  const focusedProject = resolveFocusedProject(selectedSession, projectShell.projects, projectShell.loading);
  const sessionProject = selectedSession
    ? {
        focusedProject,
        relatedSessions: relatedSessionsFor(selectedSession, sessions),
        onAssociate: () => onAssociate(selectedSession),
        onOpenSession,
        onProjectSettings: projectShell.onSettings,
        onCreateProjectSession: projectShell.onCreateSession,
      }
    : undefined;
  return { focusedProject, sessionProject };
}

export function WorkspaceRegion(props: WorkspaceRegionProps) {
  const {
    connectionStatus, agents, filteredSessions, sessions = filteredSessions, totalSessionCount, staleAgents, selectedId, clientSessionId,
    loadingSessions, searchQuery, setSearchQuery, statusFilter, setStatusFilter,
    sortField, sortDirection, toggleSort, isSearchActive, selectedSession,
    selectedAgent, domain, surface, tool, fileOps, onCreate, onRefresh, refreshingSessions, refreshingAgents, onRefreshAgents, onSelect,
    onConfigure, onKill, onViewSessionDetails, onEditSessionDetails,
    onSurfaceChange, onToolChange, onOpenWorktreeSession, isWide,
    experienceOverride, showList, onBackToSessions, onCloseDrawer, terminal,
    projectShell = emptyProjectShell(),
    agentShell = emptyAgentShell(),
  } = props;

  // Which experience renders is a **viewport** fact by default (#1082), with
  // an explicit URL override for the one composition the viewport default
  // cannot reach: Web's narrow overlay drawer (#2851). The override selects
  // which composition renders; `isWide` still decides its geometry, so a
  // narrow Web remains a drawer rather than a squeezed column.
  const isApp = resolveExperienceMode(isWide, experienceOverride) === 'app';
  const projectBinding = useSessionProjectBinding();
  const { sessionProject } = buildSessionProjectContext({
    selectedSession,
    sessions,
    projectShell,
    onAssociate: projectBinding.open,
    onOpenSession: onSelect,
  });
  const workRuntime = useMemo(
    () => buildWorkRuntimeBridge({ sessions, onOpenSession: onSelect, onRefreshSessions: onRefresh }),
    [onRefresh, onSelect, sessions],
  );
  const sessionProjectDialog = (
    <SessionProjectDialog
      session={projectBinding.target}
      projects={projectShell.projects}
      loading={projectShell.loading}
      busy={projectBinding.busy}
      error={projectBinding.error}
      conflict={projectBinding.conflict}
      onSave={(projectId) => {
        void projectBinding.save(projectId);
      }}
      onClose={projectBinding.close}
    />
  );
  const { layer, onLayerChange, onLayerSelect, workspaceAvailable } = useAppLayer({
    selectedId,
    surface,
    active: isApp,
    onSurfaceChange,
    onSelect,
  });

  const sidebarProps = {
    agents, filteredSessions, sessions, serverScope: props.serverScope, totalSessionCount, staleAgents, selectedId, clientSessionId, connectionStatus, domain,
    loadingSessions, searchQuery, setSearchQuery, statusFilter, setStatusFilter,
    sortField, sortDirection, toggleSort, isSearchActive, onCreate, onRefresh, refreshingSessions, refreshingAgents, onRefreshAgents,
    onConfigure, onKill, onViewDetails: onViewSessionDetails, onEditDetails: onEditSessionDetails,
    onAssociateProject: (session: Session) => projectBinding.open(session),
    projectShell,
    agentShell,
  };

  const { projectDetail, appProjectDetail } = buildProjectDetailNodes(
    projectShell,
    agents,
  );

  const { agentDetail, appAgentDetail } = buildAgentDetailNodes({
    agentShell,
    agents,
    sessions,
    staleAgents,
  });

  const mainShared = {
    selectedSession, selectedAgent, agents, domain, tool, fileOps,
    onSurfaceChange, onToolChange,
    // The same handler the sidebar's New Session calls, so the App home's
    // primary action opens the one creation flow rather than a second one
    // (#1082). Web ignores it — its empty state is a caption beside a sidebar.
    onCreate,
    onOpenWorktreeSession,
    sessionProject,
    projects: projectShell.projects,
    projectsLoading: projectShell.loading,
    workRuntime,
  };

  // The two experiences, named. Which one renders is the whole of this
  // component's decision — everything above it is shared state, and everything
  // below it is a composition that lives in its own directory.
  if (isApp) {
    return (
      <>
        <AppLayout
          layer={layer}
          onLayerChange={onLayerChange}
          sidebarProps={sidebarProps}
          onLayerSelect={onLayerSelect}
          mainShared={mainShared}
          workspaceAvailable={workspaceAvailable}
          projectDetail={appProjectDetail}
          agentDetail={appAgentDetail}
          terminal={terminal}
        />
        {sessionProjectDialog}
      </>
    );
  }

  return (
    <>
      <WebLayout
        isWide={isWide}
        showList={showList}
        onCloseDrawer={onCloseDrawer}
        onBackToSessions={onBackToSessions}
        sidebarProps={{ ...sidebarProps, sessions, serverScope: props.serverScope }}
        onSelect={onSelect}
        onConfigure={onConfigure}
        mainShared={mainShared}
        surface={surface}
        terminal={terminal}
        projectDetail={projectDetail}
        agentDetail={agentDetail}
      />
      {sessionProjectDialog}
    </>
  );
}
