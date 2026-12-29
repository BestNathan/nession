import { useEffect, useMemo, useRef, useState, type ComponentProps, type ReactNode } from 'react';
import { PanelLeftOpen } from 'lucide-react';
import { useSessionAttention } from '@/product/session/hooks/sessionAttentionState';
import {
  computeProjectAttentionCounts,
  type NeedsAttentionQueueItem,
} from '@/product/session/model/sessionAttention';
import { useSessionMetadata } from '@/product/session/hooks/useSessionMetadata';
import { metadataDisplayTitle } from '@/product/session/model/sessionMetadata';
import { cn } from '@/shared/lib/utils';
import { Button } from '@/components/ui/button';
import { ShellMain } from '@/app/ShellMain';
import { Sidebar } from '@/app/Sidebar';
import { SessionDrawer } from '@/app/SessionDrawer';
import { SidebarRail } from '@/app/patterns/SidebarRail';
import { emptyProjectShell } from '@/product/project/types';
import type { Surface } from '@/app/patterns/SessionHeader';
import type { CapabilityFocus } from '@/app/workspace/workspaceContext';
import { agentSupportsUnifiedCodingAgent } from '@/capabilities/coding-agent';
import type { Session } from '@/types';
import { useWebFilesNavigation } from './useWebFilesNavigation';

type SidebarProps = ComponentProps<typeof Sidebar>;
export type MainProps = ComponentProps<typeof ShellMain>;

export interface WebLayoutProps {
  /** Above the `lg` breakpoint the sidebar is a column; below it, an overlay. */
  isWide: boolean;
  /** Whether the narrow-width list overlay is open. */
  showList: boolean;
  onCloseDrawer: () => void;
  onBackToSessions?: () => void;
  /** Everything the sidebar needs except how it reports a selection. */
  sidebarProps: Omit<
    SidebarProps,
    'onSelect' | 'collapsible' | 'collapsed' | 'onCollapsedChange' | 'onCloseDrawer'
  >;
  onSelect: (session: Session) => void;
  onConfigure: (session: Session) => void;
  /** Everything the work region needs except what differs per experience. */
  mainShared: Omit<MainProps, 'surface' | 'onOpenDrawer' | 'terminal'>;
  surface: Surface;
  /** Fixture/testing override for the terminal; see `ShellMain.terminal`. */
  terminal?: MainProps['terminal'];
  /**
   * A standalone Project detail destination (#3025). It replaces the Session
   * work region without changing the selected Session, so the Terminal stays
   * mounted behind it in the App and selecting a Session returns to it.
   */
  projectDetail?: ReactNode;
  /**
   * A standalone Agent Details destination (#5660). Same sibling overlay
   * contract as `projectDetail` so the mounted Terminal survives Back.
   */
  agentDetail?: ReactNode;
}

const sidebarColumnWidth = 'w-[length:var(--nession-shell-sidebar-width)]';
const railColumnWidth = 'w-[length:var(--nession-shell-rail-width)]';
const shellWidthTransition =
  'transition-[width] duration-[var(--nession-motion-shell-duration)] ease-[var(--nession-motion-shell-ease)] motion-reduce:transition-none';

/** The narrow Web drawer's reopening control — the only floating control left. */
function FloatingDrawerOpen({
  testId,
  label,
  onClick,
  buttonRef,
}: {
  testId: string;
  label: string;
  onClick: () => void;
  buttonRef: React.RefObject<HTMLButtonElement | null>;
}) {
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon"
      ref={buttonRef}
      data-testid={testId}
      aria-label={label}
      title={label}
      onClick={() => onClick()}
      className={cn(
        'absolute left-[var(--nession-shell-space-3)] top-[var(--nession-shell-space-3)] z-20',
        'size-[length:var(--nession-shell-icon-button-size)] rounded-[var(--nession-radius-control)]',
        'bg-background text-muted-foreground shadow-[var(--nession-elevation-floating)] hover:bg-accent hover:text-accent-foreground',
      )}
    >
      <PanelLeftOpen className="size-[length:var(--nession-icon-md)]" aria-hidden />
    </Button>
  );
}

/** The rail/column focus round trip (#3075). */
function useSidebarFocus(
  sidebarCollapsed: boolean,
  setSidebarCollapsed: (collapsed: boolean) => void,
) {
  const [searchOpen, setSearchOpen] = useState(false);
  const [attentionCollapsed, setAttentionCollapsed] = useState(false);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const collapseButtonRef = useRef<HTMLButtonElement>(null);
  const attentionToggleRef = useRef<HTMLButtonElement>(null);
  const railExpandRef = useRef<HTMLButtonElement>(null);
  const pendingFocus = useRef<'collapse' | 'search' | 'attention' | null>(null);

  // The collapsed rail moves focus to its own Expand; expanding moves focus to
  // the action the user chose (the column's collapse toggle, Search, or Needs attention).
  useEffect(() => {
    if (sidebarCollapsed) {
      railExpandRef.current?.focus();
      return;
    }
    if (pendingFocus.current === 'collapse') {
      collapseButtonRef.current?.focus();
    } else if (pendingFocus.current === 'search') {
      searchInputRef.current?.focus();
    } else if (pendingFocus.current === 'attention') {
      attentionToggleRef.current?.focus();
    }
    pendingFocus.current = null;
  }, [sidebarCollapsed]);

  return {
    searchInputRef, searchOpen, setSearchOpen,
    attentionCollapsed, setAttentionCollapsed,
    attentionToggleRef,
    collapseButtonRef,
    railExpandRef,
    expand: (focus: 'collapse' | 'search' | 'attention') => {
      pendingFocus.current = focus;
      if (focus === 'search') {setSearchOpen(true);}
      if (focus === 'attention') {setAttentionCollapsed(false);}
      setSidebarCollapsed(false);
    },
  };
}

function CompactSidebar({
  showList, onCloseDrawer, sidebarProps, projectShell, onSelect, onConfigure, drawerTriggerRef, workRef,
}: Pick<WebLayoutProps, 'showList' | 'onCloseDrawer' | 'sidebarProps' | 'onSelect' | 'onConfigure'> & {
  projectShell: NonNullable<SidebarProps['projectShell']>;
  drawerTriggerRef: React.RefObject<HTMLButtonElement | null>;
  workRef: React.RefObject<HTMLElement | null>;
}) {
  const drawerDestination = useRef<'trigger' | 'work' | 'operation'>('trigger');
  const wrappedAgentShell = sidebarProps.agentShell
    ? {
        ...sidebarProps.agentShell,
        onOpenDetails: (agent: Parameters<NonNullable<SidebarProps['agentShell']>['onOpenDetails']>[0]) => {
          drawerDestination.current = 'work';
          sidebarProps.agentShell?.onOpenDetails(agent);
          onCloseDrawer();
        },
        onStartRemove: (agent: Parameters<NonNullable<SidebarProps['agentShell']>['onStartRemove']>[0]) => {
          drawerDestination.current = 'work';
          sidebarProps.agentShell?.onStartRemove(agent);
          onCloseDrawer();
        },
        onViewSessions: (agent: Parameters<NonNullable<SidebarProps['agentShell']>['onViewSessions']>[0]) => {
          sidebarProps.agentShell?.onViewSessions(agent);
          onCloseDrawer();
        },
      }
    : undefined;
  return (
    <SessionDrawer
      open={showList}
      onClose={onCloseDrawer}
      finalFocus={() => drawerDestination.current === 'trigger' ? drawerTriggerRef.current ?? false : false}
      onDismissed={() => {
        if (drawerDestination.current === 'work') {
          requestAnimationFrame(() => workRef.current?.focus({ preventScroll: true }));
        }
        drawerDestination.current = 'trigger';
      }}
      sidebar={
        <Sidebar
          {...sidebarProps}
          collapsible={false}
          onCloseDrawer={onCloseDrawer}
          agentShell={wrappedAgentShell}
          projectShell={{
            ...projectShell,
            onSelect: (project) => {
              drawerDestination.current = 'work';
              projectShell.onSelect(project);
              onCloseDrawer();
            },
          }}
          onSelect={(session) => {
            drawerDestination.current = 'work';
            onCloseDrawer();
            onSelect(session);
          }}
          onConfigure={(session) => {
            drawerDestination.current = 'operation';
            onCloseDrawer();
            onConfigure(session);
          }}
          onSelectAttention={
            sidebarProps.onSelectAttention
              ? (item) => {
                  drawerDestination.current = 'work';
                  onCloseDrawer();
                  sidebarProps.onSelectAttention?.(item);
                }
              : undefined
          }
        />
      }
    />
  );
}

/**
 * The Web experience: one frame holding the Session navigation and the work
 * surface.
 *
 * Wide screens render the sidebar as an in-flow column; below `lg` the same
 * sidebar is an overlay drawer. Collapse is one state owned here (#1195):
 * expanded reserves the Session-first 246px column, collapsed reserves the
 * **56px navigation rail** (#3075, superseding #2851's 0px tuck-away). The rail
 * is a real flex sibling — Main begins at its right edge and no control floats
 * over the work surface. The expanded Sidebar stays mounted and `inert` while
 * collapsed, so selection, search and the list's scroll position survive.
 *
 * The narrow overlay exists as an explicit Web mode even though the default
 * narrow viewport is the App experience (see `WorkspaceRegion`). It closes on
 * selection, the top Close action, Escape or the scrim, and keeps its own
 * floating opening control; it never reserves a rail.
 */
function WideSidebarColumn({
  sidebarCollapsed,
  setSidebarCollapsed,
  sidebarProps,
  onSelect,
  selectedName,
  projectShell,
  createDisabled,
  focus,
  attentionCount,
  projectAttentionById,
}: {
  sidebarCollapsed: boolean;
  setSidebarCollapsed: (collapsed: boolean) => void;
  sidebarProps: WebLayoutProps['sidebarProps'];
  onSelect: (session: Session) => void;
  selectedName: string | undefined;
  projectShell: ReturnType<typeof emptyProjectShell>;
  createDisabled: boolean;
  focus: ReturnType<typeof useSidebarFocus>;
  attentionCount: number;
  projectAttentionById: ReadonlyMap<string, number>;
}) {
  return (
    <div
      data-testid="sidebar-column"
      data-collapsed={sidebarCollapsed ? 'true' : undefined}
      className={cn(
        'relative flex min-h-0 shrink-0 overflow-hidden',
        shellWidthTransition,
        sidebarCollapsed ? railColumnWidth : sidebarColumnWidth,
      )}
    >
      <div
        data-testid="sidebar-full"
        inert={sidebarCollapsed ? true : undefined}
        className={cn(
          'flex min-h-0',
          sidebarCollapsed
            ? cn('pointer-events-none invisible absolute inset-y-0 left-0', sidebarColumnWidth)
            : 'w-full',
        )}
      >
        <Sidebar
          {...sidebarProps}
          className="w-full"
          collapsed={sidebarCollapsed}
          onCollapsedChange={setSidebarCollapsed}
          onSelect={onSelect}
          searchInputRef={focus.searchInputRef}
          searchDisclosure={{ open: focus.searchOpen, onOpenChange: focus.setSearchOpen }}
          attentionDisclosure={{
            collapsed: focus.attentionCollapsed,
            onCollapsedChange: focus.setAttentionCollapsed,
          }}
          attentionToggleRef={focus.attentionToggleRef}
          collapseButtonRef={focus.collapseButtonRef}
        />
      </div>
      {sidebarCollapsed ? (
        <SidebarRail
          expandRef={focus.railExpandRef}
          selectedName={selectedName}
          onExpand={() => focus.expand('collapse')}
          onCreate={() => sidebarProps.onCreate()}
          createDisabled={createDisabled}
          onSearch={() => focus.expand('search')}
          connectionStatus={sidebarProps.connectionStatus}
          projectShell={projectShell}
          attentionCount={attentionCount}
          onOpenAttention={() => focus.expand('attention')}
          projectAttentionById={projectAttentionById}
        />
      ) : null}
    </div>
  );
}

function useAttentionFocusNavigation({
  sidebarProps,
  onSelect,
  mainShared,
}: Pick<WebLayoutProps, 'sidebarProps' | 'onSelect' | 'mainShared'>) {
  const filesNavigation = useWebFilesNavigation(
    mainShared.onToolChange,
    mainShared.onSurfaceChange,
  );
  const [incomingAttentionFocus, setIncomingAttentionFocus] = useState<CapabilityFocus | undefined>();
  const handleSelectAttention = (item: NeedsAttentionQueueItem) => {
    sidebarProps.onSelectAttention?.(item);
    onSelect(item.session);
    const agent = sidebarProps.agents.find((a) => a.agent_id === item.session.agent_id);
    if (item.primaryRequest.reason === 'approval' && agentSupportsUnifiedCodingAgent(agent)) {
      setIncomingAttentionFocus({
        capabilityId: 'coding-agent',
        resourceId: item.primaryRequest.reference ?? item.primaryRequest.attention_ref,
      });
      mainShared.onToolChange('coding-agent');
      mainShared.onSurfaceChange('workspace');
    }
  };
  const effectiveIncomingFocus = incomingAttentionFocus ?? filesNavigation.incomingFileFocus;
  const clearIncomingFocus = () => {
    if (incomingAttentionFocus) {
      setIncomingAttentionFocus(undefined);
    } else {
      filesNavigation.clearIncomingFileFocus();
    }
  };
  return {
    openFileFromTerminal: filesNavigation.openFileFromTerminal,
    handleSelectAttention,
    effectiveIncomingFocus,
    clearIncomingFocus,
  };
}

function MainOverlay({
  agentDetail,
  projectDetail,
}: Pick<WebLayoutProps, 'agentDetail' | 'projectDetail'>) {
  if (agentDetail) {
    return (
      <div
        data-testid="web-agent-detail"
        className="absolute inset-0 z-10 flex min-h-0 flex-col overflow-hidden bg-background"
      >
        {agentDetail}
      </div>
    );
  }
  if (projectDetail) {
    return (
      <div
        data-testid="web-project-detail"
        className="absolute inset-0 z-10 flex min-h-0 flex-col overflow-y-auto bg-background"
      >
        {projectDetail}
      </div>
    );
  }
  return null;
}

export function WebLayout(props: WebLayoutProps) {
  const {
    isWide,
    showList,
    onCloseDrawer,
    onBackToSessions,
    sidebarProps,
    onSelect,
    onConfigure,
    mainShared,
    surface,
    terminal,
    projectDetail,
    agentDetail,
  } = props;
  const drawerTriggerRef = useRef<HTMLButtonElement>(null);
  const workRef = useRef<HTMLElement>(null);
  const selected = mainShared.selectedSession;
  const selectedMetadata = useSessionMetadata(selected?.session_id ?? null);
  const selectedName = selected
    ? metadataDisplayTitle(selectedMetadata.metadata, selected.session_name)
    : undefined;
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const focus = useSidebarFocus(sidebarCollapsed, setSidebarCollapsed);
  const searchDisclosure = {
    open: focus.searchOpen,
    onOpenChange: focus.setSearchOpen,
  };
  const { openAttentionBySession, projectAttentionCounts } = useSessionAttention();
  const allSessions = sidebarProps.sessions ?? sidebarProps.filteredSessions;
  const projectCounts = useMemo(
    () =>
      computeProjectAttentionCounts({
        sessions: allSessions,
        openAttentionBySession,
        serverReportedCounts: projectAttentionCounts,
      }),
    [allSessions, openAttentionBySession, projectAttentionCounts],
  );
  const {
    openFileFromTerminal,
    handleSelectAttention,
    effectiveIncomingFocus,
    clearIncomingFocus,
  } = useAttentionFocusNavigation({ sidebarProps, onSelect, mainShared });
  const projectShell = sidebarProps.projectShell ?? emptyProjectShell();
  const createDisabled = sidebarProps.agents.every(
    (agent) => agent.status !== 'online',
  );

  return (
    <div className="relative flex min-h-0 flex-1">
      {isWide ? (
        <WideSidebarColumn
          sidebarCollapsed={sidebarCollapsed}
          setSidebarCollapsed={setSidebarCollapsed}
          sidebarProps={{
            ...sidebarProps,
            onSelectAttention: handleSelectAttention,
          }}
          onSelect={onSelect}
          selectedName={selectedName}
          projectShell={projectShell}
          createDisabled={createDisabled}
          focus={focus}
          attentionCount={projectCounts.totalDistinctSessions}
          projectAttentionById={projectCounts.byProjectId}
        />
      ) : (
        <CompactSidebar
          showList={showList}
          onCloseDrawer={onCloseDrawer}
          sidebarProps={{
            ...sidebarProps,
            searchInputRef: focus.searchInputRef,
            searchDisclosure,
            onSelectAttention: handleSelectAttention,
          }}
          projectShell={projectShell}
          onSelect={onSelect}
          onConfigure={onConfigure}
          drawerTriggerRef={drawerTriggerRef}
          workRef={workRef}
        />
      )}
      <main
        ref={workRef}
        tabIndex={-1}
        className="relative flex min-h-0 min-w-0 flex-1 flex-col"
      >
        {!isWide && !showList && onBackToSessions ? (
          <FloatingDrawerOpen
            testId="session-drawer-open"
            label="Open sessions"
            buttonRef={drawerTriggerRef}
            onClick={onBackToSessions}
          />
        ) : null}
        <ShellMain
          {...mainShared}
          surface={surface}
          onOpenDrawer={() => onBackToSessions?.()}
          terminal={terminal}
          onOpenWorkspaceFile={openFileFromTerminal}
          incomingFocus={effectiveIncomingFocus}
          onIncomingFocusApplied={clearIncomingFocus}
        />
        <MainOverlay agentDetail={agentDetail} projectDetail={projectDetail} />
      </main>
    </div>
  );
}
