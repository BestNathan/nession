import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { useLocation } from 'react-router-dom';
import { WorkspaceShell } from '@/app/workspace/WorkspaceShell';
import { SurfaceDestinationAction } from '@/product/workspace/patterns/SurfaceDestinationAction';
import { fixtureCapabilityFacts } from '@/app/fixture/fixtureCapabilityFacts';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import type { Agent } from '@/types';
import {
  FIXTURE_AGENTS,
  FIXTURE_SELECTED_ID,
  FIXTURE_SESSIONS,
} from '@/app/fixture/fixtureData';
import { mapDomainState } from '@/product/session/model/domainState';
import type { CapabilityId } from '@/product/capability';
import { agyApi } from '@/capabilities/agy';
import { chromeApi } from '@/capabilities/chrome';
import { claudeCodeApi } from '@/capabilities/claude-code';
import { envApi } from '@/capabilities/env';
import { gitApi, githubApi } from '@/capabilities/git';
import { sandboxApi } from '@/capabilities/sandbox';
import { timersApi } from '@/capabilities/timers';
import { workApi } from '@/capabilities/work';
import { workersApi } from '@/capabilities/workers';
import { createFixtureWorkEnvironment } from '@/app/fixture/fixtureWork';
import { imagesApi } from '@/capabilities/images';
import { fixtureAgyScenario, fixtureAgySurface, useFixtureAgySessionControl } from './fixtureAgy';
import {
  FIXTURE_CODING_AGENT_SELECTED_ID,
  fixtureCodingAgentEnabled,
  installFixtureCodingAgentSurface,
  withFixtureCodingAgentAgents,
  withFixtureCodingAgentSessions,
} from './fixtureCodingAgent';
import { fixtureChromeScenario, fixtureChromeSurface, withFixtureChromeAgents } from './fixtureChrome';
import {
  fixtureAiScenario,
  installFixtureAiResourcesSurface,
  withFixtureAiResourcesAgents,
  withFixtureAiResourcesSessions,
} from './fixtureAiResources';
import { fixtureImagesSurface } from './fixtureImages';
import { fixtureTranscriptsSurface } from './fixtureTranscripts';
import { fixtureEnvSurface } from './fixtureEnv';
import { fixtureSandboxSurface } from './fixtureSandbox';
import { fixtureTimersSurface } from './fixtureTimers';
import { fixtureWorkersSurface } from './fixtureWorkers';
import { installWorkspaceSurface } from './fixtureWorkspaces';
import { fixtureFileOps } from './fixtureFileOps';
import { fixtureGitSurface } from './fixtureGit';
import { fixtureGithubSurface } from './fixtureGithub';
import { MCP_KIT_FIXTURE_VIEW, MCP_KIT_FIXTURE_VIEW_ID } from './fixtureMcpUiKitView';
import {
  FIXTURE_AGENT_PROCESS_SESSIONS,
  fixtureAgentProcessSessionId,
  fixtureAgentProcessesAgents,
  fixtureAgentProcessesScenario,
  installFixtureAgentProcessSurface,
  subscribeFixtureAgentProcessSession,
} from './fixtureAgentProcesses';
import {
  fixtureOwnershipSessionId,
  fixtureSessionMetadataScenario,
  isFixtureControlledScenario,
  subscribeFixtureOwnershipSession,
  useFixtureSessionMetadata,
} from './fixtureSessionMetadata';

// Module-stable — the stub is immutable and stateless, so a single instance
// is safe to share across renders (same pattern as fixtureRoute).
const fixtureOps = fixtureFileOps();

/**
 * Canonical Workspace surface (#561 Phase 2B): the real plugin shell with
 * deterministic files data, no network. Phase 6 baseline source.
 */
/** Routes that expose the Session-switch control while a Git request is in flight. */
function isGitSessionScenario(scenario: string | null): boolean {
  return (
    scenario === 'demand' ||
    scenario === 'selection-overlap' ||
    scenario === 'mutation-overlap' ||
    scenario === 'history-overlap'
  );
}

/** The fixture-only MCP kit view; stable so the shell's binding map does not churn. */
const MCP_KIT_FIXTURE_BINDINGS = [MCP_KIT_FIXTURE_VIEW] as const;

function useFixtureCodingAgentInstall(codingAgent: boolean, agents: Agent[]): boolean {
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

function useFixtureGitSessionControl(enabled: boolean, initialId: string): string {
  const [sessionId, setSessionId] = useState(initialId);
  const ref = useRef(initialId);
  useEffect(() => {
    if (!enabled || typeof window === 'undefined') {
      return;
    }
    const control = window as Window & {
      fixtureGitSelectSession?: (id: string) => void;
      fixtureGitSelectedSession?: () => string;
    };
    control.fixtureGitSelectSession = (id) => {
      ref.current = id;
      setSessionId(id);
    };
    control.fixtureGitSelectedSession = () => ref.current;
    return () => {
      delete control.fixtureGitSelectSession;
      delete control.fixtureGitSelectedSession;
    };
  }, [enabled]);
  return sessionId;
}

function useFixtureAiSessionControl(enabled: boolean, initialId: string): string {
  const [sessionId, setSessionId] = useState(initialId);
  const ref = useRef(initialId);
  useEffect(() => {
    if (!enabled || typeof window === 'undefined') {
      return;
    }
    const control = window as Window & {
      fixtureAiSelectSession?: (id: string) => void;
      fixtureAiSelectedSession?: () => string;
    };
    control.fixtureAiSelectSession = (id) => {
      ref.current = id;
      setSessionId(id);
    };
    control.fixtureAiSelectedSession = () => ref.current;
    return () => {
      delete control.fixtureAiSelectSession;
      delete control.fixtureAiSelectedSession;
    };
  }, [enabled]);
  return sessionId;
}

function selectFixtureWorkspaceSession(args: {
  agentProcessScenario: ReturnType<typeof fixtureAgentProcessesScenario>;
  agentProcessSessionId: string;
  agyStaleRace: boolean;
  agySessionId: string;
  gitSessionScenario: boolean;
  gitSessionId: string;
  aiScenario: ReturnType<typeof fixtureAiScenario>;
  aiSessionId: string;
  metadataControlled: boolean;
  ownershipSessionId: string;
  codingAgent: boolean;
}): string {
  if (args.agentProcessScenario) {
    return args.agentProcessSessionId;
  }
  if (args.agyStaleRace) {
    return args.agySessionId;
  }
  if (args.gitSessionScenario) {
    return args.gitSessionId;
  }
  if (args.aiScenario) {
    return args.aiSessionId;
  }
  if (args.metadataControlled) {
    return args.ownershipSessionId;
  }
  return args.codingAgent ? FIXTURE_CODING_AGENT_SELECTED_ID : FIXTURE_SELECTED_ID;
}

function resolveFixtureWorkspaceAgents(search: string, agentProcessScenario: ReturnType<typeof fixtureAgentProcessesScenario>, agyOffline: boolean): Agent[] {
  let base = FIXTURE_AGENTS;
  if (agentProcessScenario) {
    base = fixtureAgentProcessesAgents(agentProcessScenario);
  } else if (agyOffline) {
    base = FIXTURE_AGENTS.map((a) => (a.agent_id === 'devbox-01' ? { ...a, status: 'offline' as const } : a));
  }
  return withFixtureAiResourcesAgents(
    withFixtureCodingAgentAgents(withFixtureChromeAgents(base, search), search),
    search,
  );
}

export function FixtureWorkspace() {
  const search = useLocation().search;
  const facts = fixtureCapabilityFacts(search);
  useFixtureSessionMetadata(search);
  const capability = openedCapability(search);
  const aiScenario = fixtureAiScenario(search);
  const noSession = new URLSearchParams(search).get('session') === 'none' || aiScenario === 'no-session';
  const gitSessionScenario = isGitSessionScenario(new URLSearchParams(search).get('git'));
  const gitSessionId = useFixtureGitSessionControl(gitSessionScenario, FIXTURE_SELECTED_ID);
  const aiSessionId = useFixtureAiSessionControl(aiScenario !== null, FIXTURE_SELECTED_ID);
  const agyStaleRace = capability === 'agy' && fixtureAgyScenario(search) === 'stale-race';
  const agySessionId = useFixtureAgySessionControl(agyStaleRace, FIXTURE_SELECTED_ID);
  const fileOps = new URLSearchParams(search).get('files') === 'unavailable' ? null : fixtureOps;
  const capabilitySurfacesReady = useFixtureCapabilitySurfaces(search, capability);
  const agentProcessScenario = fixtureAgentProcessesScenario(search);
  const agentProcessReady = useFixtureSurface(
    capability === 'agent' && agentProcessScenario !== null,
    search,
    installFixtureAgentProcessSurface,
  );
  const agentProcessSessionId = useSyncExternalStore(
    subscribeFixtureAgentProcessSession,
    fixtureAgentProcessSessionId,
  );
  const codingAgent = fixtureCodingAgentEnabled(search);
  const baseSessions = agentProcessScenario
    ? FIXTURE_AGENT_PROCESS_SESSIONS
    : withFixtureCodingAgentSessions(FIXTURE_SESSIONS, search);
  const sessions = withFixtureAiResourcesSessions(baseSessions, search);
  const agents = resolveFixtureWorkspaceAgents(
    search,
    agentProcessScenario,
    capability === 'agy' && fixtureAgyScenario(search) === 'offline',
  );
  const metadataControlled = isFixtureControlledScenario(fixtureSessionMetadataScenario(search));
  const ownershipSessionId = useSyncExternalStore(
    subscribeFixtureOwnershipSession,
    fixtureOwnershipSessionId,
  );
  const selectedId = selectFixtureWorkspaceSession({
    agentProcessScenario,
    agentProcessSessionId,
    agyStaleRace,
    agySessionId,
    gitSessionScenario,
    gitSessionId,
    aiScenario,
    aiSessionId,
    metadataControlled,
    ownershipSessionId,
    codingAgent,
  });
  const selectedSession = noSession
    ? null
    : (sessions.find((s) => s.session_id === selectedId) ?? null);
  const selectedAgent = agents.find((a) => a.agent_id === selectedSession?.agent_id);
  const domain = selectedSession
    ? mapDomainState({
        session: selectedSession,
        agent: selectedAgent,
        staleAgentIds: [],
        clientSessionId: selectedSession.session_id,
        attachInFlightId: null,
        attachFailedId: null,
      })
    : null;
  const codingAgentReady = useFixtureCodingAgentInstall(codingAgent, agents);
  const [workEnv, setWorkEnv] = useState<ReturnType<typeof createFixtureWorkEnvironment> | null>(null);
  useEffect(() => {
    if (capability !== 'work') {
      setWorkEnv(null);
      return undefined;
    }
    const env = createFixtureWorkEnvironment(search, agents, sessions);
    const uninstall = workApi.install(env.surface);
    setWorkEnv(env);
    return () => {
      uninstall();
      setWorkEnv(null);
    };
  }, [agents, capability, search, sessions]);
  const surfacesReady =
    capabilitySurfacesReady
    && agentProcessReady
    && codingAgentReady
    && (capability !== 'work' || workEnv !== null);
  if (!surfacesReady) {
    // One frame, and only while the asked-for route's stub is being bound.
    return null;
  }

  const ctx: WorkspaceContext = {
    session: selectedSession,
    agent: selectedAgent,
    agents,
    domain,
    fileOps,
    experience: 'web',
    facts,
    ...(aiScenario ? { activeCapabilityId: capability } : {}),
    ...(workEnv ? { workRuntime: workEnv.runtime } : {}),
    onToolChange: () => {},
  };
  return (
    <div
      data-testid="shell"
      data-sf-design="polish"
      className="shell flex h-dvh flex-col bg-background"
    >
      <WorkspaceShell
        ctx={ctx}
        activeCapabilityId={capability}
        extraViewBindings={MCP_KIT_FIXTURE_BINDINGS}
        /* The same surface-leave action `WorkspacePanel` composes on Web
           (#1204) — inert here, but the canonical Workspace screen is not the
           shipped one without it. */
        surfaceAction={
          noSession ? undefined : (
            <SurfaceDestinationAction destination="terminal" onOpen={() => {}} />
          )
        }
      />
    </div>
  );
}

/**
 * Which capability the route opens, defaulting to Files.
 *
 * Git, Claude Code, Environment and Agent have canned backends installed below;
 * every other capability keeps the canonical route exactly as the golden
 * screenshots capture it.
 */
function openedCapability(search: string): CapabilityId {
  const requested = new URLSearchParams(search).get('capability');
  if (requested === 'agy') {
    return 'agy';
  }
  if (requested === 'chrome') {
    return 'chrome';
  }
  if (requested === 'git') {
    return 'git';
  }
  if (requested === 'claude-code') {
    return 'claude-code';
  }
  if (requested === 'coding-agent') {
    return 'coding-agent';
  }
  if (requested === 'env') {
    return 'env';
  }
  if (requested === 'agent') {
    return 'agent';
  }
  if (requested === 'sandbox') {
    return 'sandbox';
  }
  if (requested === 'timers') {
    return 'timers';
  }
  if (requested === 'work') {
    return 'work';
  }
  if (requested === 'workers') {
    return 'workers';
  }
  if (requested === 'images') {
    return 'images';
  }
  if (requested === 'ai') {
    return 'ai';
  }
  if (requested === 'mcp-kit') {
    return MCP_KIT_FIXTURE_VIEW_ID;
  }
  return requested === 'session' ? 'session' : 'files';
}

/** Bind the Git stub to the shared singleton. */
function installGitSurface(search: string): () => void {
  return gitApi.install(fixtureGitSurface(search));
}

/** Bind the GitHub hosting stub beside the Git stub. */
function installGithubSurface(search: string): () => void {
  return githubApi.install(fixtureGithubSurface(search));
}

/**
 * Bind the Environment stub (#1202). Gated like Git: `?capability=env`
 * renders the capability at mount, and the child effect would ask into an
 * unbound singleton before this component's own effect could install.
 */
function installEnvSurface(search: string): () => void {
  return envApi.install(fixtureEnvSurface(search));
}

/** Bind the Sandbox Agent stub (#3124). Gated for the same mount-order reason. */
function installSandboxSurface(search: string): () => void {
  return sandboxApi.install(fixtureSandboxSurface(search));
}

/** Bind the Timer Workspace Server stub (#3810). */
function installTimersSurface(search: string): () => void {
  return timersApi.install(fixtureTimersSurface(search));
}

function installWorkersSurface(search: string): () => void {
  return workersApi.install(fixtureWorkersSurface(search));
}

/** Bind the Agent Workspace registry stub (#3407, #3408). */
function installWorkspacesSurface(): () => void {
  return installWorkspaceSurface();
}

/**
 * Bind the Claude Code conversation stub.
 *
 * This is the route the conversation is reachable from: the App route can open
 * the capability, but Claude Code's *Workspace* is what draws a transcript, and
 * `#/fixture/workspace?capability=claude-code` is how a spec gets there.
 */
function installAgySurface(search: string): () => void {
  return agyApi.install(fixtureAgySurface(search));
}

function installChromeSurface(search: string): () => void {
  return chromeApi.install(fixtureChromeSurface(search));
}

function installImagesSurface(search: string): () => void {
  return imagesApi.install(fixtureImagesSurface(search));
}

function installConversationSurface(search: string): () => void {
  return claudeCodeApi.install(fixtureTranscriptsSurface(search));
}


/**
 * Stand in for the agent while the route asks for a capability the fixture
 * cannot otherwise reach, and report whether it is in place yet.
 *
 * The gate is not decoration. Effects run bottom-up, so an install in this
 * component's effect would land *after* `GitWorkspace`'s own effect had already
 * asked into an unbound plugin — the first request would fail and the view
 * would settle on a transport error. Holding the subtree back until the stub is
 * bound closes that window. It costs one frame, and only on the route that
 * asked for Git: every other route renders immediately.
 *
 * Released on unmount, because the singleton is shared — in the browser the
 * fixture is one route among several, and in tests a leaked binding would
 * answer for whatever ran next.
 *
 * Takes the installer rather than naming a capability, because Git and Claude
 * Code both need this and the reasoning above is subtle enough that a second
 * copy of it would be a second chance to get it wrong. The installer must be
 * stable — module scope, not a closure created per render — or the effect
 * re-runs and rebinds the singleton every time.
 */
function useFixtureSurface(
  needed: boolean,
  search: string,
  install: (search: string) => () => void,
): boolean {
  const key = needed ? search : null;
  const [installed, setInstalled] = useState<string | null>(null);

  useEffect(() => {
    if (key === null) {
      setInstalled(null);
      return;
    }
    const release = install(key);
    setInstalled(key);
    return () => {
      release();
      setInstalled(null);
    };
  }, [key, install]);

  return !needed || installed === key;
}

/**
 * Bind every capability-local surface the requested fixture route needs.
 *
 * Readiness is reported as one boolean so the route's render gate stays a
 * single branch; each surface is still installed and released by
 * `useFixtureSurface`.
 */
function useFixtureCapabilitySurfaces(search: string, capability: CapabilityId): boolean {
  const gitReady = useFixtureSurface(capability === 'git', search, installGitSurface);
  const githubReady = useFixtureSurface(capability === 'git', search, installGithubSurface);
  const conversationReady = useFixtureSurface(
    capability === 'claude-code',
    search,
    installConversationSurface,
  );
  const envReady = useFixtureSurface(capability === 'env', search, installEnvSurface);
  const sandboxReady = useFixtureSurface(capability === 'sandbox', search, installSandboxSurface);
  const timersReady = useFixtureSurface(capability === 'timers', search, installTimersSurface);
  const workersReady = useFixtureSurface(
    capability === 'workers' || capability === 'git',
    search,
    installWorkersSurface,
  );
  const imagesReady = useFixtureSurface(
    capability === 'images' || capability === 'sandbox',
    search,
    installImagesSurface,
  );
  const agyReady = useFixtureSurface(capability === 'agy', search, installAgySurface);
  const chromeReady = useFixtureSurface(
    capability === 'chrome' || fixtureChromeScenario(search) !== null,
    search,
    installChromeSurface,
  );
  const aiReady = useFixtureSurface(
    capability === 'ai' || fixtureAiScenario(search) !== null,
    search,
    installFixtureAiResourcesSurface,
  );
  const workspacesReady = useFixtureSurface(
    capability === 'sandbox',
    search,
    installWorkspacesSurface,
  );
  return [
    agyReady,
    aiReady,
    chromeReady,
    gitReady,
    githubReady,
    conversationReady,
    envReady,
    sandboxReady,
    timersReady,
    workersReady,
    imagesReady,
    workspacesReady,
  ].every(Boolean);
}
