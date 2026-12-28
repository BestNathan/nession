import { useEffect, useMemo, useState } from 'react';
import { FixtureTerminal } from '@/app/fixture/FixtureTerminal';
import type { TerminalChrome } from '@/app/ShellMain';
import { FIXTURE_CLIENT_SESSION_ID, FIXTURE_SELECTED_ID } from '@/app/fixture/fixtureData';
import { envApi } from '@/capabilities/env';
import { gitApi, githubApi } from '@/capabilities/git';
import { mapDomainState } from '@/product/session/model/domainState';
import { WorkspaceRegion } from '@/app/WorkspaceRegion';
import { SessionDetailsDialog } from '@/app/patterns/SessionDetailsDialog';
import { useSessionDetails } from '@/app/useSessionDetails';
import { experienceFromSearch, resolveExperienceMode } from '@/app/experienceMode';
import {
  filterSessions,
  type SortDirection,
  type SortField,
  type StatusFilter,
} from '@/app/useDashboard';
import { useMediaQuery } from '@/shared/hooks/useMediaQuery';
import type { Agent, Session } from '@/types';
import { fixtureAgents } from './fixtureAgents';
import {
  FIXTURE_CODING_AGENT_SELECTED_ID,
  fixtureCodingAgentEnabled,
  installFixtureCodingAgentSurface,
  withFixtureCodingAgentAgents,
  withFixtureCodingAgentSessions,
} from './fixtureCodingAgent';
import { fixtureConnection } from './fixtureConnection';
import { fixtureGitSurface } from './fixtureGit';
import { fixtureGithubSurface } from './fixtureGithub';
import { fixtureEnvSurface } from './fixtureEnv';
import { useFixtureImages } from './fixtureImages';
import { useFixtureAgentDirectory } from './fixtureAgentDirectory';
import type { Surface } from '@/app/patterns/SessionHeader';
import type { CapabilityId } from '@/product/capability';
import { fixturePaneCommand } from './fixturePaneCommand';
import { useFixtureSessions } from './useFixtureSessions';
import { useFixtureProjectShell } from './fixtureProjects';
import { useFixtureAgentLifecycle } from './fixtureAgentLifecycle';
import { FixtureProjectDialogs } from './FixtureProjectDialogs';
import { fixtureStaleAgents } from './fixtureStaleAgents';
import { fixtureOperation } from './fixtureOperations';
import { fixtureSelectedSession } from './fixtureSelectedSession';
import { AttachDialog } from '@/product/session/components/AttachDialog';
import { CreateSessionDialog } from '@/product/session/components/CreateSessionDialog';
import { FixtureSessionAttentionProvider } from './fixtureSessionAttention';

/**
 * Canonical Active Terminal screen (#561 Phase 2A): the real shell composition
 * rendered with deterministic data and a static terminal. No network, no auth.
 * Also the Phase 6 baseline source.
 *
 * The fixture is interactive where the shell is: search, status filter, sort
 * and selection are the route's real inputs rather than a screenshot with no
 * controls behind it. Its repository/session data still stays deterministic, so
 * the golden screenshots only move when the shell does.
 *
 * A narrow viewport follows the product's default App experience unless the
 * route asks for Web explicitly (`?experience=web`); that explicit route is
 * what makes the Web overlay drawer a reachable screen at 390px (#2851).
 */
function fixtureDomain(session: Session | null, agent: Agent | undefined) {
  return session
    ? mapDomainState({
        session,
        agent,
        staleAgentIds: [],
        clientSessionId: FIXTURE_CLIENT_SESSION_ID,
        attachInFlightId: null,
        attachFailedId: null,
      })
    : null;
}

/** The route-named operation and whether its surface is open. */
function useFixtureOperation(search: string) {
  const operation = fixtureOperation(search);
  const [open, setOpen] = useState(operation !== null);
  return { operation, open, close: () => setOpen(false) };
}

/** The fixture's route-derived data and experience decision. */
function useFixtureShellData(search: string) {
  const agents = useMemo(
    () => withFixtureCodingAgentAgents(fixtureAgents(search), search),
    [search],
  );
  const baseSessions = useFixtureSessions(search);
  const sessions = useMemo(
    () => withFixtureCodingAgentSessions(baseSessions, search),
    [baseSessions, search],
  );
  const [operationsReady, setOperationsReady] = useState(false);
  useEffect(() => setOperationsReady(true), []);
  const staleAgents = useMemo(() => fixtureStaleAgents(search), [search]);
  const connectionStatus = fixtureConnection(search);
  const experienceOverride = experienceFromSearch(search);
  const operationState = useFixtureOperation(search);
  const mediaWide = useMediaQuery('(min-width: 1024px)');
  // jsdom has no matchMedia. Component tests mount this fixture as the wide
  // screen they have always described; a real browser uses its actual width.
  const isWide = typeof window.matchMedia === 'function' ? mediaWide : true;
  return {
    agents,
    sessions,
    staleAgents,
    connectionStatus,
    experienceOverride,
    operationState,
    operationsReady,
    onRefreshAgents: new URLSearchParams(search).get('agents') === 'sidebar' ? () => {} : undefined,
    isWide,
  };
}

function useFixtureFilteredSessions(
  sessions: Session[],
  agents: Agent[],
  filters: {
    statusFilter: StatusFilter;
    searchQuery: string;
    sortField: SortField;
    sortDirection: SortDirection;
  },
): Session[] {
  const { statusFilter, searchQuery, sortField, sortDirection } = filters;
  return useMemo(
    () =>
      filterSessions(sessions, agents, {
        statusFilter,
        searchQuery,
        sortField,
        sortDirection,
      }),
    [sessions, agents, statusFilter, searchQuery, sortField, sortDirection],
  );
}

/** The fixture route's interactive view state. */
function useFixtureShellUi(search: string) {
  const codingAgent = fixtureCodingAgentEnabled(search);
  const requestedSurface = new URLSearchParams(search).get('surface');
  const [selectedId, setSelectedId] = useState(
    codingAgent ? FIXTURE_CODING_AGENT_SELECTED_ID : FIXTURE_SELECTED_ID,
  );
  const [searchQuery, setSearchQuery] = useState('');
  const [statusFilter, setStatusFilter] = useState<StatusFilter>('all');
  const [sortField, setSortField] = useState<SortField>('name');
  const [sortDirection, setSortDirection] = useState<SortDirection>('desc');
  const [listOpen, setListOpen] = useState(true);
  const [surface, setSurface] = useState<Surface>(
    requestedSurface === 'workspace' ? 'workspace' : 'terminal',
  );
  const [tool, setTool] = useState<CapabilityId>(codingAgent ? 'coding-agent' : 'files');
  return {
    selectedId, setSelectedId,
    searchQuery, setSearchQuery,
    statusFilter, setStatusFilter,
    sortField, setSortField,
    sortDirection, setSortDirection,
    listOpen, setListOpen,
    surface, setSurface,
    tool, setTool,
  };
}

function toggleFixtureSort(
  field: SortField,
  sortField: SortField,
  setSortField: (field: SortField) => void,
  setSortDirection: (update: (direction: SortDirection) => SortDirection) => void,
): void {
  if (field === sortField) {
    setSortDirection((direction) => (direction === 'asc' ? 'desc' : 'asc'));
  } else {
    setSortField(field);
    setSortDirection(() => 'desc');
  }
}

function useFixtureWebStubs(search: string): void {
  useEffect(() => gitApi.install(fixtureGitSurface(search)), [search]);
  useEffect(() => githubApi.install(fixtureGithubSurface(search)), [search]);
  useEffect(() => envApi.install(fixtureEnvSurface(search)), [search]);
  useFixtureAgentDirectory(search);
  useFixtureImages(search);
}

function wrapProjectShellForAgents(
  projectShell: ReturnType<typeof useFixtureProjectShell>['projectShell'],
  agentLifecycle: ReturnType<typeof useFixtureAgentLifecycle>,
) {
  if (!agentLifecycle) {
    return projectShell;
  }
  return {
    ...projectShell,
    onSelect: (project: Parameters<typeof projectShell.onSelect>[0]) => {
      agentLifecycle.agentShell.onCloseDetails();
      projectShell.onSelect(project);
    },
  };
}

export function FixtureShell() {
  const search = window.location.hash.replace(/^[^?]*/, '');
  const projectLayer = useFixtureProjectShell(search);
  const agentLifecycle = useFixtureAgentLifecycle(search, projectLayer.projectShell.onClose);
  useFixtureWebStubs(search);

  const {
    agents: baseAgents,
    sessions,
    staleAgents: baseStaleAgents,
    connectionStatus,
    experienceOverride,
    operationState,
    operationsReady, onRefreshAgents,
    isWide,
  } = useFixtureShellData(search);
  const agents = agentLifecycle?.agents ?? baseAgents;
  const staleAgents = agentLifecycle?.staleAgents ?? baseStaleAgents;
  const codingAgent = fixtureCodingAgentEnabled(search);
  const [codingAgentReady, setCodingAgentReady] = useState(!codingAgent);
  useEffect(() => {
    if (!codingAgent) {
      setCodingAgentReady(true);
      return;
    }
    const release = installFixtureCodingAgentSurface(agents);
    setCodingAgentReady(true);
    return () => {
      release();
    };
  }, [codingAgent, agents]);
  const ui = useFixtureShellUi(search);
  const { selectedId, setSelectedId, searchQuery, statusFilter, sortField, sortDirection, listOpen, setListOpen } = ui;
  const [createOpen, setCreateOpen] = useState(operationState.operation === 'create-session');
  const filteredSessions = useFixtureFilteredSessions(sessions, agents, { statusFilter, searchQuery, sortField, sortDirection });
  const selectedSession = fixtureSelectedSession(sessions, selectedId, fixturePaneCommand(search));
  const selectedAgent = agents.find((agent) => agent.agent_id === selectedSession?.agent_id);
  const sessionDetails = useSessionDetails({ agents, staleAgentIds: staleAgents, clientSessionId: FIXTURE_CLIENT_SESSION_ID });
  const domain = fixtureDomain(selectedSession, selectedAgent);
  if (!codingAgentReady) {
    return null;
  }

  return (
    <FixtureSessionAttentionProvider search={search}>
      <div
        data-testid="shell"
        data-sf-design="polish"
        className="shell flex h-dvh flex-col bg-background"
      >
      <div className="relative flex min-h-0 flex-1 flex-col">
        <WorkspaceRegion
          agents={agents}
          {...{ filteredSessions, sessions, onRefreshAgents }}
          totalSessionCount={sessions.length}
          staleAgents={staleAgents}
          selectedId={selectedId}
          clientSessionId={FIXTURE_CLIENT_SESSION_ID}
          loadingSessions={false}
          searchQuery={ui.searchQuery}
          setSearchQuery={ui.setSearchQuery}
          statusFilter={ui.statusFilter}
          setStatusFilter={ui.setStatusFilter}
          sortField={ui.sortField}
          sortDirection={ui.sortDirection}
          toggleSort={(field) => toggleFixtureSort(field, ui.sortField, ui.setSortField, ui.setSortDirection)}
          isSearchActive={searchQuery.trim().length > 0 || statusFilter !== 'all'}
          selectedSession={selectedSession}
          selectedAgent={selectedAgent}
          domain={domain}
          surface={ui.surface}
          tool={ui.tool}
          fileOps={null}
          onCreate={() => setCreateOpen(true)}
          onRefresh={() => {}}
          onSelect={(session) => {
            projectLayer.projectShell.onClose();
            agentLifecycle?.agentShell.onCloseDetails();
            setSelectedId(session.session_id);
          }}
          onConfigure={() => {}}
          onKill={() => {}}
          onViewSessionDetails={(session) => sessionDetails.show(session, false)}
          onEditSessionDetails={(session) => sessionDetails.show(session, true)}
          onSurfaceChange={ui.setSurface}
          onToolChange={ui.setTool}
          onCloseDrawer={() => setListOpen(false)}
          isWide={isWide}
          experienceOverride={experienceOverride}
          showList={isWide || listOpen}
          showDetail
          onBackToSessions={() => setListOpen(true)}
          connectionStatus={connectionStatus}
          projectShell={wrapProjectShellForAgents(projectLayer.projectShell, agentLifecycle)}
          agentShell={agentLifecycle?.agentShell}
          terminal={(chrome: TerminalChrome) => (
            <FixtureTerminal chrome={chrome} experience="web" />
          )}
        />
      </div>
      <FixtureShellDialogs
        sessionDetails={sessionDetails}
        projectLayer={projectLayer}
        agents={agents}
        selectedSession={selectedSession}
        operationState={operationState}
        operationsReady={operationsReady}
        createOpen={createOpen}
        setCreateOpen={setCreateOpen}
        isWide={isWide}
        experienceOverride={experienceOverride}
      />
      </div>
    </FixtureSessionAttentionProvider>
  );
}

/** The fixture route's dialog set, composed outside the main screen body. */
function FixtureShellDialogs({
  sessionDetails,
  projectLayer,
  agents,
  selectedSession,
  operationState,
  operationsReady,
  createOpen,
  setCreateOpen,
  isWide,
  experienceOverride,
}: {
  sessionDetails: ReturnType<typeof useSessionDetails>;
  projectLayer: ReturnType<typeof useFixtureProjectShell>;
  agents: Agent[];
  selectedSession: Session | null;
  operationState: ReturnType<typeof useFixtureOperation>;
  operationsReady: boolean;
  createOpen: boolean;
  setCreateOpen: (open: boolean) => void;
  isWide: boolean;
  experienceOverride: ReturnType<typeof experienceFromSearch>;
}) {
  return (
    <>
      <SessionDetailsDialog
        session={sessionDetails.target?.session ?? null}
        state={sessionDetails.domain}
        editing={sessionDetails.target?.editing ?? false}
        onClose={sessionDetails.close}
      />
      <FixtureProjectDialogs
        shell={projectLayer}
        agents={agents}
        experience={resolveExperienceMode(isWide, experienceOverride)}
      />
      <FixtureOperationDialogs
        operation={
          operationState.operation === 'create-session'
            ? null
            : operationState.operation
        }
        open={operationState.open && operationsReady}
        session={selectedSession}
        onClose={operationState.close}
      />
      <CreateSessionDialog
        isOpen={createOpen && operationsReady}
        agents={agents}
        preselectedAgentId={null}
        onCreated={() => setCreateOpen(false)}
        onClose={() => setCreateOpen(false)}
      />
    </>
  );
}

/** The Web attach/create dialogs a #3089 Case opens through the route. */
function FixtureOperationDialogs({
  operation,
  open,
  session,
  onClose,
}: {
  operation: ReturnType<typeof fixtureOperation>;
  open: boolean;
  session: Session | null;
  onClose: () => void;
}) {
  if (operation === null || operation === 'create-session') {
    return null;
  }
  return (
    <AttachDialog
      isOpen={open}
      intent={operation === 'attach-settings' ? 'configure' : 'attach'}
      session={session}
      onClose={onClose}
      onConfirm={onClose}
    />
  );
}
