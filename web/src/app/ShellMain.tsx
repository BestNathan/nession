import { useRef, type ReactNode } from 'react';
import { useIncomingCapabilityFocus } from '@/app/useIncomingCapabilityFocus';
import {
  useTerminalReferenceRuntime,
  type TerminalReferenceRuntime,
} from '@/app/workspace/useTerminalReferenceRuntime';
import { useShellMainFocusTooling } from '@/app/useShellMainFocusTooling';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { FileOps } from '@/capabilities/files';
import type { DomainState } from '@/product/session/model/domainState';
import { AppHome } from '@/app/experiences/app/AppHome';
import { TerminalRegion } from '@/app/TerminalRegion';
import type { CapsuleCapabilityContribution } from '@/app/capsulePresence';
import type { CapsuleCapabilityProjection } from '@/product/terminal/capsule/types';
import type { ResolvedWorkContext } from '@/product/terminal/capsule/workAwareness';
import { TerminalWell } from '@/app/TerminalWell';
import { AppKeyboardAvoidanceScrollport } from '@/app/experiences/app/AppKeyboardAvoidanceScrollport';
import type { CapabilityFacts, CapabilityId } from '@/product/capability';
import type {
  CapabilityFocus,
  Experience,
  WorkspaceStackReport,
} from '@/app/workspace/workspaceContext';
import type { Surface } from '@/app/patterns/SessionHeader';
import { SessionMainHeader } from '@/app/SessionMainHeader';
import { SurfaceDestinationAction } from '@/product/workspace/patterns/SurfaceDestinationAction';
import { WorkspacePanel } from '@/app/WorkspacePanel';
import { useCapsuleCapability } from '@/app/useCapsuleCapability';
import { useCapsuleMorph } from '@/product/terminal/capsule/useCapsuleMorph';
import { useWorkSignals } from '@/app/useWorkSignals';
import { Button } from '@/components/ui/button';
import { PROJECT_CAPABILITY_ID } from '@/capabilities/project';
import { SessionAttentionBanner } from '@/app/patterns/SessionAttentionBanner';
import { agentSupportsUnifiedCodingAgent } from '@/capabilities/coding-agent';
import type { Project, SessionProjectContext } from '@/product/project/types';
import type { WorkRuntimeBridge } from '@/capabilities/work';
import type { Agent, Session } from '@/types';

export interface ShellMainProps {
  selectedSession: Session | null;
  selectedAgent: Agent | undefined;
  agents: Agent[];
  domain: DomainState | null;
  surface: Surface;
  tool: CapabilityId;
  fileOps: FileOps | null;
  onSurfaceChange: (surface: Surface) => void;
  onToolChange: (tool: CapabilityId) => void;
  onOpenDrawer?: () => void;
  onOpenWorkspace?: () => void;
  /**
   * Opens the existing `CreateSessionDialog`. Only the App's no-Session root
   * reads it (#1082); Web reaches creation from the sidebar it always has.
   */
  onCreate?: () => void;
  /**
   * Reports whether a Workspace capability has pushed a detail depth (#1081).
   *
   * The App's pager reads this to stand down while a depth offers its own
   * leave. Only the App passes it; Web has no top-level gesture to suppress, so
   * the callback is absent there and the report is dropped.
   */
  onWorkspaceDepthChange?: (pushed: boolean) => void;
  /**
   * Reports the active Workspace inner stack (#3971): what a right swipe would
   * pop and what a left swipe would restore. The App pager is the single
   * gesture coordinator; Web drops the report.
   */
  onWorkspaceStackChange?: (stack: WorkspaceStackReport | null) => void;
  /** Spatial shell: omit terminal on the Workspace page to avoid a second xterm. */
  showTerminal?: boolean;
  /** Spatial shell: omit workspace panel on the Terminal page. */
  showWorkspace?: boolean;
  /**
   * Fixture/testing override for the terminal. Defaults to the real attached
   * terminal.
   *
   * A node replaces the terminal region; a **function** receives the chrome the
   * shell resolved — the capsule's capability contribution and any projection —
   * so a supplied terminal can draw the same surface the product does rather
   * than a capsule with no capability entry in it (#838).
   *
   * It has to be handed down rather than resolved by the caller: the
   * contribution comes from `useCapsuleCapability` here, and a caller that
   * rendered its own `TerminalSurface` around the node would nest a second
   * surface inside this one's.
   */
  terminal?: ReactNode | ((chrome: TerminalChrome) => ReactNode);
  /** App experience: the SessionHeader renders no Terminal|Workspace switcher. */
  experience?: Experience;
  onOpenWorktreeSession?: (
    worktree: import('@/capabilities/git/types').GitWorktree,
  ) => Promise<void>;
  /** App: focus handed from the Terminal layer (#1175). */
  incomingFocus?: CapabilityFocus;
  /**
   * App: report a capsule → Workspace focus to the Experience before the
   * Workspace layer mounts. The Workspace is a sibling `ShellMain` in the App,
   * so its local focus state cannot receive the handoff on its own (#4711).
   */
  onWorkspaceFocus?: (focus: CapabilityFocus) => void;
  onIncomingFocusApplied?: () => void;
  /** App Terminal: open a workspace-relative file in Files. */
  onOpenWorkspaceFile?: (path: string, line?: number, column?: number) => void;
  /** Focused Session's Project context and actions (#3082). */
  sessionProject?: SessionProjectContext;
  /** All authorized Projects available in the workspace (#5850). */
  projects?: readonly Project[];
  /** Whether the workspace Project list is currently loading (#5850). */
  projectsLoading?: boolean;
  /** Layer-safe runtime bridge for Work V1 (#2541). */
  workRuntime?: WorkRuntimeBridge;
  /**
   * Whether this App Terminal layer is the one the user is currently in
   * (#3523). The Experience's keyboard-avoidance scrollport releases a focused
   * control when the layer becomes inactive, so a covered layer cannot keep
   * owning the visible keyboard.
   */
  keyboardAvoidanceActive?: boolean;
}

/**
 * The capsule chrome the shell resolves, for a caller that supplies a terminal.
 *
 * Both fields are optional because a capability contribution is: a Session with
 * nothing reachable yields none, and a node-rendering caller ignores this
 * entirely.
 */
export interface TerminalChrome {
  capsuleCapabilities?: CapsuleCapabilityContribution;
  /**
   * The resolved work context (#1347 SC-14/SC-35), resolved here because the
   * capsule's sensed-first disclosure is shell state — a supplied terminal
   * draws the same `+` the product does only if it is handed it, on the same
   * line as `capsuleCapabilities` and `surfaceAction`.
   */
  workContext?: ResolvedWorkContext;
  capsuleProjection?: CapsuleCapabilityProjection;
  /** Contextual Session Project identity/action inside the composer (#3082). */
  sessionContextAction?: ReactNode;
  /**
   * The Web's "Open Workspace" destination action beside the capsule (#1204) —
   * resolved here because the action is the shell's navigation, and a supplied
   * terminal draws the same surface the product does only if it is handed it.
   */
  surfaceAction?: ReactNode;
}

function renderTerminal(
  terminal: ShellMainProps['terminal'],
  chrome: TerminalChrome,
): ReactNode {
  if (typeof terminal === 'function') {
    return terminal(chrome);
  }
  return terminal ?? null;
}

/**
 * What the work area holds before a Session exists.
 *
 * Two answers, because the two experiences genuinely differ. Web keeps a
 * caption: it always has the sidebar, so "Select a session" is a label beside a
 * list of them. App gets a home with an action (#1082) — on a phone the list is
 * a drawer that can be dismissed, so the caption was the whole screen with no
 * way off it.
 */
function NoSessionSurface({
  experience,
  onCreate,
  onBrowse,
  createDisabled,
  onOpenImages,
}: {
  experience: Experience;
  onCreate: () => void;
  onBrowse: () => void;
  createDisabled: boolean;
  onOpenImages: () => void;
}) {
  if (experience === 'app') {
    return (
      <AppHome
        onCreate={onCreate}
        onBrowse={onBrowse}
        createDisabled={createDisabled}
        onOpenImages={onOpenImages}
      />
    );
  }
  return (
    <div
      data-testid="session-empty-state"
      className={cn('flex min-h-0 flex-1 flex-col items-center justify-center gap-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('secondary'))}
    >
      <p>Select a session to start working</p>
      <Button
        type="button"
        variant="ghost"
        data-testid="session-empty-open-images"
        onClick={() => onOpenImages()}
      >
        Server Images
      </Button>
    </div>
  );
}

/**
 * The no-Session work area: either the Workspace (where Images is discoverable
 * without a Session) or the experience's ordinary empty/home screen.
 */
function NoSessionWorkArea({
  surface,
  showWorkspace,
  agents,
  tool,
  fileOps,
  experience,
  facts,
  onSurfaceChange,
  onToolChange,
  onWorkspaceDepthChange,
  focus,
  onFocusConsumed,
  openWorktreeSession,
  sessionProject,
  projects,
  projectsLoading,
  workRuntime,
  onCreate,
  onOpenDrawer,
}: {
  surface: Surface;
  showWorkspace: boolean;
  agents: Agent[];
  tool: CapabilityId;
  fileOps: FileOps | null;
  experience: Experience;
  facts: CapabilityFacts | undefined;
  onSurfaceChange: (surface: Surface) => void;
  onToolChange: (tool: CapabilityId) => void;
  onWorkspaceDepthChange?: (pushed: boolean) => void;
  focus: CapabilityFocus | undefined;
  onFocusConsumed: (() => void) | undefined;
  openWorktreeSession: ShellMainProps['onOpenWorktreeSession'];
  sessionProject: SessionProjectContext | undefined;
  projects: readonly Project[] | undefined;
  projectsLoading: boolean | undefined;
  workRuntime: WorkRuntimeBridge | undefined;
  onCreate: () => void;
  onOpenDrawer?: () => void;
}) {
  if (surface === 'workspace' && showWorkspace) {
    return (
      <WorkspacePanel
        selectedSession={null}
        selectedAgent={undefined}
        agents={agents}
        domain={null}
        surface={surface}
        tool={tool}
        fileOps={fileOps}
        experience={experience}
        facts={facts}
        onSurfaceChange={onSurfaceChange}
        onToolChange={onToolChange}
        onDepthChange={onWorkspaceDepthChange}
        focus={focus}
        onFocusConsumed={onFocusConsumed}
        openWorktreeSession={openWorktreeSession}
        focusedProject={sessionProject?.focusedProject}
        sessionProject={sessionProject}
        projects={projects}
        projectsLoading={projectsLoading}
        workRuntime={workRuntime}
      />
    );
  }
  return (
    <NoSessionSurface
      experience={experience}
      onCreate={onCreate}
      onBrowse={() => onOpenDrawer?.()}
      createDisabled={agents.every((agent) => agent.status !== 'online')}
      onOpenImages={() => {
        onToolChange('images');
        onSurfaceChange('workspace');
      }}
    />
  );
}

/**
 * The Web's Terminal → Workspace route (#1204): one circular destination
 * action beside the capsule, replacing the floating top-right switcher. The
 * shell owns the navigation; the capsule owns only the slot's geometry.
 */
function WebOpenWorkspaceAction({
  onSurfaceChange,
}: {
  onSurfaceChange: (surface: Surface) => void;
}) {
  return (
    <SurfaceDestinationAction
      destination="workspace"
      onOpen={() => onSurfaceChange('workspace')}
    />
  );
}

/**
 * The Terminal half of the work area: the well, a caller-supplied terminal or
 * the real `TerminalRegion`, hidden rather than unmounted on the Workspace
 * surface so the reciprocal morph (#1347 SC-08) has both elements to measure.
 */
function ShellTerminal({
  surface,
  selectedSession,
  terminal,
  experience,
  capsuleCapabilities,
  capsuleProjection,
  surfaceAction,
  sessionContextAction,
  onOpenWorkspaceFile,
  referenceRuntime,
  workContext,
  keyboardAvoidanceActive,
}: {
  surface: Surface;
  selectedSession: Session | null;
  terminal: ShellMainProps['terminal'];
  experience: Experience;
  capsuleCapabilities?: CapsuleCapabilityContribution;
  capsuleProjection?: CapsuleCapabilityProjection;
  surfaceAction?: ReactNode;
  sessionContextAction?: ReactNode;
  onOpenWorkspaceFile?: (path: string, line?: number, column?: number) => void;
  referenceRuntime?: TerminalReferenceRuntime | null;
  workContext?: ResolvedWorkContext;
  keyboardAvoidanceActive: boolean;
}) {
  const well = (
    <TerminalWell
      className={cn('min-h-0', (surface !== 'terminal' || !selectedSession) && 'hidden')}
    >
      {renderTerminal(terminal, {
        capsuleCapabilities,
        capsuleProjection,
        surfaceAction,
        sessionContextAction,
        workContext,
      }) ?? (
        <TerminalRegion
          hidden={surface !== 'terminal' || !selectedSession}
          onError={() => undefined}
          experience={experience}
          capsuleCapabilities={capsuleCapabilities}
          capsuleProjection={capsuleProjection}
          surfaceAction={surfaceAction}
          sessionContextAction={sessionContextAction}
          onOpenWorkspaceFile={onOpenWorkspaceFile}
          referenceRuntime={referenceRuntime}
          workContext={workContext}
        />
      )}
    </TerminalWell>
  );
  // App only (#3523): the Terminal layer is the one App surface with no scroll
  // ancestor of its own. The scrollport wraps the well, not the Session
  // header, so a soft keyboard lifts the work while the shell's only App
  // header stays put — and the well's measured height never changes.
  if (experience === 'app') {
    return (
      <AppKeyboardAvoidanceScrollport active={keyboardAvoidanceActive}>
        {well}
      </AppKeyboardAvoidanceScrollport>
    );
  }
  return well;
}

/**
 * The compact Session Project identity (#3082).
 *
 * Conditional: absent for an unbound Session. A ready or loading Project opens
 * its capability Peek; an unavailable Project offers the association dialog
 * rather than disclosing stale data. It is a contextual composer action, not a
 * permanent toolbar slot.
 */
function SessionProjectChip({
  context,
  onOpen,
}: {
  context: SessionProjectContext;
  onOpen: () => void;
}) {
  const focused = context.focusedProject;
  if (focused.status === 'unbound') {
    return null;
  }
  const label =
    focused.status === 'ready'
      ? focused.project.name
      : focused.status === 'loading'
        ? 'Project'
        : 'Project unavailable';
  const projectId = focused.status === 'ready' ? focused.project.project_id : focused.projectId;
  return (
    <Button
      type="button"
      variant="ghost"
      size="sm"
      data-testid="session-project-chip"
      data-project-id={projectId}
      title="Project"
      className="min-w-0 max-w-[calc(var(--nession-shell-space-5)*6)] px-[var(--nession-shell-space-2)] text-muted-foreground hover:text-foreground"
      onClick={() => (focused.status === 'unavailable' ? context.onAssociate() : onOpen())}
    >
      <span className="truncate">{label}</span>
    </Button>
  );
}

function useSessionCapsuleChrome({
  selectedSession,
  selectedAgent,
  agents,
  domain,
  fileOps,
  experience,
  openTool,
  onSurfaceChange,
  openWorkspaceFromCapsule,
  sessionProject,
  referenceRuntime,
}: {
  selectedSession: Session | null;
  selectedAgent: Agent | undefined;
  agents: Agent[];
  domain: DomainState | null;
  fileOps: FileOps | null;
  experience: Experience;
  openTool: (id: CapabilityId) => void;
  onSurfaceChange: (surface: Surface) => void;
  openWorkspaceFromCapsule: (id: CapabilityId, resourceId?: string) => void;
  sessionProject?: SessionProjectContext;
  referenceRuntime?: TerminalReferenceRuntime | null;
}) {
  const result = useCapsuleCapability({
    session: selectedSession,
    agent: selectedAgent,
    agents,
    domain,
    fileOps,
    experience,
    onToolChange: openTool,
    onSurfaceChange: () => onSurfaceChange('workspace'),
    onOpenWorkspace: openWorkspaceFromCapsule,
    focusedProject: sessionProject?.focusedProject,
    projectContext: sessionProject,
    referenceRuntime,
  });
  const sessionContextAction =
    sessionProject && selectedSession ? (
      <SessionProjectChip
        context={sessionProject}
        onOpen={() => result.chooseCapability(PROJECT_CAPABILITY_ID)}
      />
    ) : undefined;
  return {
    facts: result.facts,
    capsuleCapabilities: result.capabilities,
    projection: result.projection,
    sessionContextAction,
  };
}

/**
 * Session identity is the **Terminal surface's** navigation bar (#1051).
 *
 * The App's Workspace layer mounts its own `ShellMain`, and that one used to
 * render a second `SessionMainHeader` at the same position — two session titles
 * drawn on top of each other, neither legible, because the Workspace layer's
 * own header region is transparent. The Workspace depth's bar is its page
 * header, which announces what the user opened; Session identity belongs to the
 * depth they opened it from. Web renders no header on any surface (#748), so
 * the surface gate is inert there.
 */
function TerminalSessionHeader({
  surface,
  session,
  domain,
  experience,
  onOpenDrawer,
  onOpenWorkspace,
}: {
  surface: Surface;
  session: Session | null;
  domain: DomainState | null;
  experience: Experience;
  onOpenDrawer?: () => void;
  onOpenWorkspace?: () => void;
}) {
  if (surface !== 'terminal') {
    return null;
  }
  return (
    <SessionMainHeader
      session={session}
      domain={domain}
      experience={experience}
      onOpenDrawer={onOpenDrawer}
      onOpenWorkspace={onOpenWorkspace}
    />
  );
}

function resolveWorkspaceRoot(
  sessionProject: SessionProjectContext | undefined,
  agentId: string | undefined,
): string | undefined {
  if (sessionProject?.focusedProject.status !== 'ready' || !agentId) {
    return undefined;
  }
  const match = sessionProject.focusedProject.project.locations.find(
    (location) => location.kind.type === 'existing' && location.kind.agent_id === agentId,
  );
  return match?.kind.type === 'existing' ? match.kind.path : undefined;
}

export function ShellMain(props: ShellMainProps) {
  const {
    selectedSession,
    selectedAgent,
    agents,
    domain,
    surface,
    tool,
    fileOps,
    onSurfaceChange,
    onToolChange,
    onOpenDrawer,
    onOpenWorkspace,
    onCreate,
    onWorkspaceDepthChange,
    onWorkspaceStackChange,
    showTerminal = true,
    showWorkspace = true,
    terminal,
    experience = 'web',
    onOpenWorktreeSession,
    incomingFocus,
    onIncomingFocusApplied,
    onWorkspaceFocus,
    onOpenWorkspaceFile,
    sessionProject,
    projects,
    projectsLoading,
    workRuntime,
    keyboardAvoidanceActive = true,
  } = props;
  const hasSession = selectedSession !== null && domain !== null;
  const { focus, setFocus, consumeFocus } = useIncomingCapabilityFocus(incomingFocus, onIncomingFocusApplied);
  const { openTool, openWorkspaceFromCapsule } = useShellMainFocusTooling(setFocus, onToolChange, onSurfaceChange, onWorkspaceFocus);
  const openReferenceWorkspaceFocus = (nextFocus: CapabilityFocus) => {
    setFocus(nextFocus);
    onWorkspaceFocus?.(nextFocus);
    onToolChange(nextFocus.capabilityId);
    onSurfaceChange('workspace');
  };
  const workspaceRoot = resolveWorkspaceRoot(sessionProject, selectedAgent?.agent_id ?? selectedSession?.agent_id);
  const referenceRuntime = useTerminalReferenceRuntime({
    session: selectedSession, agent: selectedAgent, fileOps, workspaceRoot, experience, onOpenWorkspaceFocus: openReferenceWorkspaceFocus,
  });
  const { facts, capsuleCapabilities, projection, sessionContextAction } = useSessionCapsuleChrome({
    selectedSession, selectedAgent, agents, domain, fileOps, experience,
    openTool, onSurfaceChange, openWorkspaceFromCapsule, sessionProject,
    referenceRuntime: terminal === undefined ? referenceRuntime : null,
  });
  const workContext = useWorkSignals(facts);
  const surfaceAction = hasSession && experience === 'web' ? <WebOpenWorkspaceAction onSurfaceChange={onSurfaceChange} /> : undefined;
  const capsuleZoneRef = useRef<HTMLDivElement>(null);
  useCapsuleMorph(surface, capsuleZoneRef);
  return (
    <>
      <TerminalSessionHeader surface={surface} session={selectedSession} domain={domain} experience={experience} onOpenDrawer={onOpenDrawer} onOpenWorkspace={onOpenWorkspace} />
      <div ref={capsuleZoneRef} data-testid="main-content" className="relative flex min-h-0 flex-1 flex-col gap-0">
        {!hasSession ? (
          <NoSessionWorkArea
            surface={surface} showWorkspace={showWorkspace} agents={agents} tool={tool} fileOps={fileOps}
            experience={experience} facts={facts} onSurfaceChange={onSurfaceChange} onToolChange={openTool}
            onWorkspaceDepthChange={onWorkspaceDepthChange} focus={focus} onFocusConsumed={consumeFocus}
            openWorktreeSession={onOpenWorktreeSession} sessionProject={sessionProject}
            projects={projects} projectsLoading={projectsLoading}
            workRuntime={workRuntime}
            onCreate={() => onCreate?.()} onOpenDrawer={onOpenDrawer}
          />
        ) : (
          <>
            {showTerminal && surface === 'terminal' ? (
              <SessionAttentionBanner
                session={selectedSession}
                agent={selectedAgent}
                experience={experience}
                onOpenPermission={
                  agentSupportsUnifiedCodingAgent(selectedAgent)
                    ? (req) => {
                        const nextFocus: CapabilityFocus = {
                          capabilityId: 'coding-agent',
                          resourceId: req.reference ?? req.attention_ref,
                        };
                        setFocus(nextFocus);
                        onWorkspaceFocus?.(nextFocus);
                        onToolChange('coding-agent');
                        onSurfaceChange('workspace');
                      }
                    : undefined
                }
              />
            ) : null}
            {showTerminal ? (
              <ShellTerminal
                surface={surface} selectedSession={selectedSession} terminal={terminal} experience={experience}
                capsuleCapabilities={capsuleCapabilities} capsuleProjection={projection} surfaceAction={surfaceAction}
                sessionContextAction={sessionContextAction} onOpenWorkspaceFile={onOpenWorkspaceFile}
                referenceRuntime={referenceRuntime}
                workContext={workContext} keyboardAvoidanceActive={keyboardAvoidanceActive}
              />
            ) : null}
            {showWorkspace ? (
              <WorkspacePanel
                selectedSession={selectedSession} selectedAgent={selectedAgent} agents={agents} domain={domain}
                surface={surface} tool={tool} fileOps={fileOps} experience={experience} facts={facts}
                onSurfaceChange={onSurfaceChange} onToolChange={openTool} onDepthChange={onWorkspaceDepthChange}
                onStackChange={onWorkspaceStackChange} focus={focus} onFocusConsumed={consumeFocus}
                openWorktreeSession={onOpenWorktreeSession} focusedProject={sessionProject?.focusedProject}
                sessionProject={sessionProject} projects={projects} projectsLoading={projectsLoading}
                workRuntime={workRuntime}
              />
            ) : null}
          </>
        )}
      </div>
    </>
  );
}
