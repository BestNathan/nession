import { useCallback, useEffect, useMemo, useState } from 'react';
import { useLocation } from 'react-router-dom';
import { AppLayout } from '@/app/experiences/app/AppLayout';
import { useAppLayer } from '@/app/experiences/app/useAppLayer';
import { useSessionDetails } from '@/app/useSessionDetails';
import { SessionDetailsDialog } from '@/app/patterns/SessionDetailsDialog';
import { filterSessions, type SortDirection, type SortField, type StatusFilter } from '@/app/useDashboard';
import { useDashboardFilter } from '@/app/useDashboardFilter';
import { mapDomainState, type DomainState } from '@/product/session/model/domainState';
import { FixtureTerminal } from '@/app/fixture/FixtureTerminal';
import { useFixtureProjectShell } from './fixtureProjects';
import { FixtureProjectDialogs } from './FixtureProjectDialogs';
import { FixtureAppProjectDetail } from './FixtureAppProjectDetail';
import { AppAgentDetail } from '@/app/patterns/AppAgentDetail';
import { useFixtureAgentLifecycle } from './fixtureAgentLifecycle';
import type { AgentShellProps } from '@/product/agent/types';
import type { Project, ProjectShellProps, SessionProjectContext } from '@/product/project/types';
import { SessionProjectDialog } from '@/product/project/components/SessionProjectDialog';
import { useSessionProjectBinding } from '@/app/useSessionProjectBinding';
import type { TerminalChrome } from '@/app/ShellMain';
import type { Agent, Session } from '@/types';
import type { SidebarProps } from '@/app/Sidebar';
import { FIXTURE_CLIENT_SESSION_ID } from '@/app/fixture/fixtureData';
import type { Surface } from '@/app/patterns/SessionHeader';
import type { CapabilityId } from '@/product/capability';
import { agyApi } from '@/capabilities/agy';
import { chromeApi } from '@/capabilities/chrome';
import { claudeCodeApi } from '@/capabilities/claude-code';
import { commandsApi } from '@/capabilities/commands';
import { sandboxApi } from '@/capabilities/sandbox';
import { timersApi } from '@/capabilities/timers';
import { workApi, type WorkRuntimeBridge } from '@/capabilities/work';
import { workersApi } from '@/capabilities/workers';
import { createFixtureWorkEnvironment } from './fixtureWork';
import { envApi } from '@/capabilities/env';
import { gitApi, githubApi } from '@/capabilities/git';
import { fixtureAgySurface } from './fixtureAgy';
import { fixtureChromeScenario, fixtureChromeSurface, withFixtureChromeAgents } from './fixtureChrome';
import {
  fixtureAiScenario,
  installFixtureAiResourcesSurface,
  withFixtureAiResourcesAgents,
  withFixtureAiResourcesSessions,
} from './fixtureAiResources';
import { fixtureAgents } from './fixtureAgents';
import {
  FIXTURE_CODING_AGENT_SELECTED_ID,
  fixtureCodingAgentEnabled,
  installFixtureCodingAgentSurface,
  withFixtureCodingAgentAgents,
  withFixtureCodingAgentSessions,
} from './fixtureCodingAgent';
import { fixtureCommandsSurface } from './fixtureCommands';
import { useFixtureAgentDirectory } from './fixtureAgentDirectory';
import { fixtureConnection } from './fixtureConnection';
import { fixtureTranscriptsSurface } from './fixtureTranscripts';
import { fixtureEnvSurface } from './fixtureEnv';
import { fixtureSandboxSurface } from './fixtureSandbox';
import { fixtureTimersSurface } from './fixtureTimers';
import { fixtureWorkersSurface } from './fixtureWorkers';
import { installWorkspaceSurface } from './fixtureWorkspaces';
import { fixtureFileOps } from './fixtureFileOps';
import { fixtureGitSurface } from './fixtureGit';
import { fixtureGithubSurface } from './fixtureGithub';
import { useFixtureImages } from './fixtureImages';
import { fixtureInputDrop } from './fixtureInputDrop';
import { fixtureStatusInputs } from './fixtureStatusNotices';
import { fixturePaneCommand } from './fixturePaneCommand';
import { fixtureSelectedId } from './fixtureSelection';
import { useFixtureSessions } from './useFixtureSessions';
import {
  resolveFocusedProject,
  relatedSessionsFor,
} from '@/product/project/model/focusedProject';
import { fixtureStaleAgents } from './fixtureStaleAgents';
import { fixtureOperation } from './fixtureOperations';
import { fixtureSelectedSession } from './fixtureSelectedSession';
import { AppAttachSurface } from '@/app/experiences/app/AppAttachSurface';
import { AppCreateSessionSurface } from '@/app/experiences/app/AppCreateSessionSurface';
import { FixtureSessionAttentionProvider } from './fixtureSessionAttention';

// Module-stable — the stub is immutable and stateless (same pattern as
// FixtureWorkspace's fixtureOps).
const fixtureOps = fixtureFileOps();

/**
 * Canonical App Active Terminal screen (#561 Phase 2C): the Terminal-root
 * layer composition at 390×844 (#1049) — single-row App header, static
 * terminal with the app scroll overlay, files plugin app layout,
 * deterministic data. No network. Also the Phase 6 baseline source.
 *
 * The fixture renders `AppLayout` directly rather than reimplementing the
 * composition, so the canonical baseline reflects shipped geometry. It used to
 * build its own `AppSpatialShell` with a reversed surface/index derivation,
 * which meant the fixture and the product could disagree about the shell
 * without any test noticing.
 *
 * The Session list is the product's, not a snapshot of one (#1050 stage 5):
 * the filter/sort state is `useDashboardFilter` and the list is
 * `filterSessions`, which is exactly the pair `useDashboard` composes with its
 * transport. So the search field filters, the Filters disclosure sorts, and the
 * route renders an order the app can reach — the three props that used to be
 * static (`searchQuery: ''`, `setSearchQuery: () => {}` and the unfiltered
 * list) made the field inert and left the canonical screen showing a Session
 * order no sort in the product produces.
 */
/**
 * The App fixture's details/edit owner (#2875). Extracted so the canonical
 * fixture component stays within the one-screen size budget while composing
 * the same `useSessionDetails` + `SessionDetailsDialog` pair as the shipped
 * App; the row menu's first two actions become reachable here.
 */
function useFixtureSessionDetails(
  agents: Agent[],
  staleAgents: string[],
) {
  const details = useSessionDetails({
    agents,
    staleAgentIds: staleAgents,
    clientSessionId: FIXTURE_CLIENT_SESSION_ID,
  });
  return {
    onViewDetails: (session: Session) => details.show(session, false),
    onEditDetails: (session: Session) => details.show(session, true),
    dialog: (
      <SessionDetailsDialog
        session={details.target?.session ?? null}
        state={details.domain}
        editing={details.target?.editing ?? false}
        onClose={details.close}
      />
    ),
  };
}


/**
 * The App fixture's `SidebarProps`, split out so the canonical fixture
 * component stays within the one-screen code budget. The row actions forward
 * the shipped details/edit owner (#2875); the remaining handlers stay inert.
 */
function fixtureSidebarProps({
  agents,
  filteredSessions,
  sessions,
  staleAgents,
  selectedId,
  searchQuery,
  setSearchQuery,
  statusFilter,
  setStatusFilter,
  sortField,
  sortDirection,
  toggleSort,
  isSearchActive,
  connectionStatus,
  domain,
  sessionDetails,
  projectShell,
  agentShell,
  onAssociateProject,
  onCreate,
  onConfigure,
  onRefresh,
  refreshingSessions,
  onRefreshAgents,
  refreshingAgents,
}: {
  agents: Agent[];
  filteredSessions: Session[];
  sessions: Session[];
  staleAgents: string[];
  selectedId: SidebarProps['selectedId'];
  searchQuery: string;
  setSearchQuery: (value: string) => void;
  statusFilter: StatusFilter;
  setStatusFilter: (value: StatusFilter) => void;
  sortField: SortField;
  sortDirection: SortDirection;
  toggleSort: (field: SortField) => void;
  isSearchActive: boolean;
  connectionStatus: SidebarProps['connectionStatus'];
  domain: DomainState | null;
  sessionDetails: ReturnType<typeof useFixtureSessionDetails>;
  projectShell: ProjectShellProps;
  agentShell?: AgentShellProps;
  onAssociateProject: (session: Session) => void;
  onCreate: () => void;
  onConfigure: (session: Session) => void;
  onRefresh?: () => void;
  refreshingSessions?: boolean;
  onRefreshAgents?: () => void;
  refreshingAgents?: boolean;
}) {
  return {
    onAssociateProject,
    agents,
    filteredSessions,
    sessions,
    serverScope: 'fixture',
    // The unfiltered population: this fixture exercises real filters.
    totalSessionCount: sessions.length,
    staleAgents,
    selectedId,
    clientSessionId: FIXTURE_CLIENT_SESSION_ID,
    loadingSessions: false,
    searchQuery,
    setSearchQuery,
    statusFilter,
    setStatusFilter,
    sortField,
    sortDirection,
    toggleSort,
    isSearchActive,
    connectionStatus,
    domain,
    onCreate,
    onRefresh: onRefresh ?? (() => {}),
    refreshingSessions,
    onRefreshAgents,
    refreshingAgents,
    onConfigure,
    onKill: () => {},
    onViewDetails: sessionDetails.onViewDetails,
    onEditDetails: sessionDetails.onEditDetails,
    projectShell,
    agentShell,
  };
}

function fixtureAppMainShared({
  selectedSession,
  selectedAgent,
  agents,
  domain,
  tool,
  setSurface,
  setTool,
  sessionProject,
  projects,
  projectsLoading,
  workRuntime,
  onCreate,
}: {
  selectedSession: Session | null;
  selectedAgent: Agent | undefined;
  agents: Agent[];
  domain: DomainState | null;
  tool: CapabilityId;
  setSurface: (surface: Surface) => void;
  setTool: (tool: CapabilityId) => void;
  sessionProject?: SessionProjectContext;
  projects?: readonly Project[];
  projectsLoading?: boolean;
  workRuntime?: WorkRuntimeBridge;
  onCreate: () => void;
}) {
  return {
    selectedSession,
    sessionProject,
    projects,
    projectsLoading,
    workRuntime,
    selectedAgent,
    agents,
    domain,
    tool,
    fileOps: fixtureOps,
    connectionStatus: 'connected' as const,
    onSurfaceChange: setSurface,
    onToolChange: setTool,
    onOpenAgent: () => {},
    // Inert, like every other handler here: the home's "New Session" opens the
    // product's dialog, and a fixture that opened one would be asserting on a
    // flow it does not own (#1082).
    onCreate,
  };
}

function fixtureSessionProject(
  selectedSession: Session | null,
  sessions: Session[],
  projectShell: ProjectShellProps,
): SessionProjectContext | undefined {
  if (!selectedSession) {
    return undefined;
  }
  return {
    focusedProject: resolveFocusedProject(
      selectedSession,
      projectShell.projects,
      projectShell.loading,
    ),
    relatedSessions: relatedSessionsFor(selectedSession, sessions),
    onAssociate: () => {},
    onOpenSession: () => {},
    onProjectSettings: projectShell.onSettings,
    onCreateProjectSession: projectShell.onCreateSession,
  };
}

function FixtureAppDialogs({
  sessionDetails,
  projectBinding,
  projectLayer,
  agents,
  selectedSession,
  attachIntent,
  onAttachClose,
  createOpen,
  onCreateClose,
}: {
  sessionDetails: ReturnType<typeof useFixtureSessionDetails>;
  projectBinding: ReturnType<typeof useSessionProjectBinding>;
  projectLayer: ReturnType<typeof useFixtureProjectShell>;
  agents: Agent[];
  selectedSession: Session | null;
  attachIntent: 'attach' | 'configure' | null;
  onAttachClose: () => void;
  createOpen: boolean;
  onCreateClose: () => void;
}) {
  return (
    <>
      {sessionDetails.dialog}
      <SessionProjectDialog
        session={projectBinding.target}
        projects={projectLayer.projectShell.projects}
        loading={projectLayer.projectShell.loading}
        busy={projectBinding.busy}
        error={projectBinding.error}
        conflict={projectBinding.conflict}
        onSave={(projectId) => {
          void projectBinding.save(projectId);
        }}
        onClose={projectBinding.close}
      />
      <FixtureProjectDialogs shell={projectLayer} agents={agents} experience="app" />
      <AppAttachSurface
        isOpen={attachIntent !== null}
        intent={attachIntent ?? 'attach'}
        session={selectedSession}
        agents={agents}
        onClose={onAttachClose}
        onConfirm={onAttachClose}
      />
      <AppCreateSessionSurface
        isOpen={createOpen}
        agents={agents}
        onClose={onCreateClose}
        onCreated={onCreateClose}
      />
    </>
  );
}

/** The route-named App operation state (#3089). */
function useFixtureAppOperations(search: string) {
  const operation = fixtureOperation(search);
  const [createOpen, setCreateOpen] = useState(operation === 'create-session');
  const [attachIntent, setAttachIntent] = useState<'attach' | 'configure' | null>(
    operation === 'attach'
      ? 'attach'
      : operation === 'attach-settings'
        ? 'configure'
        : null,
  );
  const [ready, setReady] = useState(false);
  useFixtureImages(search);
  useEffect(() => setReady(true), []);
  return { createOpen, setCreateOpen, attachIntent, setAttachIntent, ready };
}

/** The selected Session, its Agent and the domain state the shell reads. */
function fixtureAppSelection({
  sessions,
  agents,
  selectedId,
  paneCommand,
  staleAgents,
}: {
  sessions: Session[];
  agents: Agent[];
  selectedId: string | null;
  paneCommand: string | null;
  staleAgents: string[];
}) {
  const selectedSession = fixtureSelectedSession(sessions, selectedId, paneCommand);
  const selectedAgent = agents.find(
    (agent) => agent.agent_id === selectedSession?.agent_id,
  );
  const domain = selectedSession
    ? mapDomainState({
        session: selectedSession,
        agent: selectedAgent,
        staleAgentIds: staleAgents,
        clientSessionId: FIXTURE_CLIENT_SESSION_ID,
        attachInFlightId: null,
        attachFailedId: null,
      })
    : null;
  return { selectedSession, selectedAgent, domain };
}

/**
 * Bind the App fixture's Agent surfaces: the Sandbox context (#3124) and the
 * Agent Workspace registry the Workspaces section reads (#3407).
 */
function useFixtureAppSurfaces(search: string): void {
  useEffect(() => sandboxApi.install(fixtureSandboxSurface(search)), [search]);
  useEffect(() => timersApi.install(fixtureTimersSurface(search)), [search]);
  useEffect(() => workersApi.install(fixtureWorkersSurface(search)), [search]);
  useEffect(() => {
    if (fixtureChromeScenario(search) === null) {
      return undefined;
    }
    return chromeApi.install(fixtureChromeSurface(search));
  }, [search]);
  useEffect(() => {
    if (fixtureAiScenario(search) === null) {
      return undefined;
    }
    return installFixtureAiResourcesSurface(search);
  }, [search]);
  useEffect(() => installWorkspaceSurface(), []);
}

/**
 * The fixture's refresh is deterministic: it reports busy for one tick and
 * settles, so browser proof can observe the action's real state machine without
 * a transport. Population is unchanged by design.
 */
function useFixtureRefresh() {
  const [refreshingSessions, setRefreshingSessions] = useState(false);
  const [refreshingAgents, setRefreshingAgents] = useState(false);
  const onRefresh = useCallback(() => {
    setRefreshingSessions(true);
    setTimeout(() => setRefreshingSessions(false), 250);
  }, []);
  const onRefreshAgents = useCallback(() => {
    setRefreshingAgents(true);
    setTimeout(() => setRefreshingAgents(false), 250);
  }, []);
  return { refreshingSessions, onRefresh, refreshingAgents, onRefreshAgents };
}

function useFixtureAppStubs(search: string): void {
  useFixtureGitSurfaces(search);
  useEffect(() => claudeCodeApi.install(fixtureTranscriptsSurface(search)), [search]);
  useEffect(() => envApi.install(fixtureEnvSurface(search)), [search]);
  useEffect(() => commandsApi.install(fixtureCommandsSurface(search)), [search]);
  useFixtureAgentDirectory(search);
  useFixtureAppSurfaces(search);
}

function buildFixtureAppAgentDetail({
  agentLifecycle,
  agents,
  sessions,
  staleAgents,
}: {
  agentLifecycle: ReturnType<typeof useFixtureAgentLifecycle>;
  agents: Agent[];
  sessions: Session[];
  staleAgents: string[];
}) {
  const selectedDetailAgentId = agentLifecycle?.agentShell.selectedAgentId ?? null;
  if (!agentLifecycle || !selectedDetailAgentId) {
    return null;
  }
  const selectedDetailAgent =
    agents.find((agent) => agent.agent_id === selectedDetailAgentId) ?? null;
  return (
    <AppAgentDetail
      agent={selectedDetailAgent}
      agentId={selectedDetailAgentId}
      sessions={sessions}
      staleAgentIds={staleAgents}
      openRemovalPreview={
        agentLifecycle.agentShell.removalIntentAgentId === selectedDetailAgentId
      }
      committedRemoval={agentLifecycle.agentShell.committedRemoval}
      committedAgentLabel={agentLifecycle.agentShell.committedAgentLabel}
      onViewSessions={agentLifecycle.agentShell.onViewSessions}
      onPreviewRemove={agentLifecycle.agentShell.onPreviewRemove}
      onConfirmRemove={agentLifecycle.agentShell.onConfirmRemove}
      onCancelRemove={agentLifecycle.agentShell.onCancelRemove}
      onBack={agentLifecycle.agentShell.onCloseDetails}
    />
  );
}

function useFixtureCodingAgentInstall(search: string, agents: Agent[]): boolean {
  const codingAgent = fixtureCodingAgentEnabled(search);
  const [ready, setReady] = useState(!codingAgent);
  useEffect(() => {
    if (!codingAgent) {
      setReady(true);
      return undefined;
    }
    const release = installFixtureCodingAgentSurface(agents);
    setReady(true);
    return release;
  }, [codingAgent, agents]);
  return ready;
}

function useFixtureWorkBridge(
  search: string,
  tool: CapabilityId,
  baseAgents: Agent[],
  sessions: Session[],
) {
  const requested = new URLSearchParams(search).get('capability');
  const [workEnv, setWorkEnv] = useState<ReturnType<typeof createFixtureWorkEnvironment> | null>(null);
  useEffect(() => {
    if (tool !== 'work' && requested !== 'work') {
      setWorkEnv(null);
      return undefined;
    }
    const env = createFixtureWorkEnvironment(search, baseAgents, sessions);
    const uninstall = workApi.install(env.surface);
    setWorkEnv(env);
    return () => {
      uninstall();
      setWorkEnv(null);
    };
  }, [baseAgents, requested, search, sessions, tool]);
  return workEnv?.runtime;
}

function initialFixtureSurface(search: string, aiScenario: string | null): Surface {
  const param = new URLSearchParams(search).get('surface');
  if (param === 'workspace' || param === 'terminal') {
    return param;
  }
  const capability = new URLSearchParams(search).get('capability');
  return aiScenario || capability === 'work' ? 'workspace' : 'terminal';
}

function initialFixtureTool(search: string, codingAgent: boolean, aiScenario: string | null): CapabilityId {
  if (codingAgent) {
    return 'coding-agent';
  }
  if (aiScenario) {
    return 'ai';
  }
  return new URLSearchParams(search).get('capability') === 'work' ? 'work' : 'files';
}

export function FixtureApp() {
  const search = useLocation().search;
  const projectLayer = useFixtureProjectShell(search);
  const agentLifecycle = useFixtureAgentLifecycle(search, projectLayer.projectShell.onClose);
  const projectBinding = useSessionProjectBinding();
  const { createOpen, setCreateOpen, attachIntent, setAttachIntent, ready: operationsReady } = useFixtureAppOperations(search);
  useFixtureAppStubs(search);

  const codingAgent = fixtureCodingAgentEnabled(search);
  const aiScenario = fixtureAiScenario(search);
  const [surface, setSurface] = useState<Surface>(() => initialFixtureSurface(search, aiScenario));
  const [tool, setTool] = useState<CapabilityId>(() => initialFixtureTool(search, codingAgent, aiScenario));
  const { searchQuery, setSearchQuery, statusFilter, setStatusFilter, sortField, sortDirection, toggleSort, isSearchActive } = useDashboardFilter();

  const baseStaleAgents = fixtureStaleAgents(search);
  const { historyDegraded, terminalControl, clipboardNotice } = fixtureStatusInputs(search);
  const baseSessions = useFixtureSessions(search);
  const sessions = useMemo(() => withFixtureAiResourcesSessions(withFixtureCodingAgentSessions(baseSessions, search), search), [baseSessions, search]);
  const baseAgents = useMemo(
    () =>
      withFixtureAiResourcesAgents(
        withFixtureCodingAgentAgents(withFixtureChromeAgents(fixtureAgents(search), search), search),
        search,
      ),
    [search],
  );
  const agents = agentLifecycle ? agentLifecycle.agents : baseAgents;
  const staleAgents = agentLifecycle ? agentLifecycle.staleAgents : baseStaleAgents;
  const codingAgentReady = useFixtureCodingAgentInstall(search, agents);
  const sessionDetails = useFixtureSessionDetails(agents, staleAgents);
  const connectionStatus = fixtureConnection(search);
  const {
    refreshingSessions,
    onRefresh: handleFixtureRefresh,
    refreshingAgents,
    onRefreshAgents: handleFixtureRefreshAgents,
  } = useFixtureRefresh();

  const filteredSessions = useMemo(
    () => filterSessions(sessions, agents, { statusFilter, searchQuery, sortField, sortDirection }),
    [sessions, agents, statusFilter, searchQuery, sortField, sortDirection],
  );
  const [selectedId, setSelectedId] = useState(() => (codingAgent ? FIXTURE_CODING_AGENT_SELECTED_ID : fixtureSelectedId(search)));
  useEffect(() => { setSelectedId(codingAgent ? FIXTURE_CODING_AGENT_SELECTED_ID : fixtureSelectedId(search)); }, [search, codingAgent]);
  const paneCommand = fixturePaneCommand(search);
  const { selectedSession, selectedAgent, domain } = fixtureAppSelection({ sessions, agents, selectedId, paneCommand, staleAgents });
  const sessionProject = fixtureSessionProject(selectedSession, sessions, projectLayer.projectShell);
  const sidebarProps = fixtureSidebarProps({
    agents, filteredSessions, sessions, staleAgents, selectedId, searchQuery, setSearchQuery,
    statusFilter, setStatusFilter, sortField, sortDirection, toggleSort, isSearchActive,
    connectionStatus, domain, sessionDetails, onRefresh: handleFixtureRefresh, refreshingSessions,
    onRefreshAgents: handleFixtureRefreshAgents, refreshingAgents,
    projectShell: agentLifecycle
      ? { ...projectLayer.projectShell, onSelect: (p) => { agentLifecycle.agentShell.onCloseDetails(); projectLayer.projectShell.onSelect(p); } }
      : projectLayer.projectShell,
    agentShell: agentLifecycle?.agentShell,
    onAssociateProject: (session) => projectBinding.open(session),
    onCreate: () => setCreateOpen(true),
    onConfigure: () => setAttachIntent('configure'),
  });
  const workRuntime = useFixtureWorkBridge(search, tool, baseAgents, sessions);
  const mainShared = fixtureAppMainShared({
    selectedSession,
    selectedAgent,
    agents,
    domain,
    tool,
    setSurface,
    setTool,
    sessionProject,
    projects: projectLayer.projectShell.projects,
    projectsLoading: projectLayer.projectShell.loading,
    workRuntime,
    onCreate: () => setCreateOpen(true),
  });
  const { layer, onLayerChange, onLayerSelect, workspaceAvailable } = useAppLayer({
    selectedId, surface, active: true, onSurfaceChange: setSurface,
    onSelect: (session) => { projectLayer.projectShell.onClose(); agentLifecycle?.agentShell.onCloseDetails(); setSelectedId(session.session_id); },
  });
  const appAgentDetail = buildFixtureAppAgentDetail({ agentLifecycle, agents, sessions, staleAgents });
  const projectDetailNode = projectLayer.projectShell.selectedProjectId ? (
    <FixtureAppProjectDetail shell={projectLayer.projectShell} agents={agents} />
  ) : null;
  const terminalNode = (chrome: TerminalChrome) => (
    <FixtureTerminal chrome={chrome} experience="app" inputDrop={fixtureInputDrop(search)} historyDegraded={historyDegraded} terminalControl={terminalControl} clipboardNotice={clipboardNotice} />
  );
  if (!codingAgentReady) { return null; }

  return (
    <FixtureSessionAttentionProvider search={search}>
      <div data-testid="shell" data-sf-design="polish" data-experience="app" className="shell flex h-dvh flex-col bg-background">
        <AppLayout layer={layer} onLayerChange={onLayerChange} sidebarProps={sidebarProps} onLayerSelect={onLayerSelect} mainShared={mainShared} workspaceAvailable={workspaceAvailable} projectDetail={projectDetailNode} agentDetail={appAgentDetail} terminal={terminalNode} />
        <FixtureAppDialogs sessionDetails={sessionDetails} projectBinding={projectBinding} projectLayer={projectLayer} agents={agents} selectedSession={selectedSession} attachIntent={operationsReady ? attachIntent : null} onAttachClose={() => setAttachIntent(null)} createOpen={operationsReady && createOpen} onCreateClose={() => setCreateOpen(false)} />
      </div>
    </FixtureSessionAttentionProvider>
  );
}


/** Glue the Git, GitHub, and AGY transport stubs to the route's lifetime. */
function useFixtureGitSurfaces(search: string): void {
  useEffect(() => {
    const releaseGit = gitApi.install(fixtureGitSurface(search));
    const releaseGithub = githubApi.install(fixtureGithubSurface(search));
    const releaseAgy = agyApi.install(fixtureAgySurface(search));
    return () => {
      releaseGit();
      releaseGithub();
      releaseAgy();
    };
  }, [search]);
}
