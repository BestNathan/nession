import { useCallback, useRef, useState, type ReactNode } from 'react';
import { AppLayers, type AppLayer } from './AppLayers';
import { AppSessionsSurface } from './AppSessionsSurface';
import { useAppViewportEnvironment } from './useAppViewportEnvironment';
import { ShellMain } from '@/app/ShellMain';
import type { MainProps } from '@/app/experiences/web/WebLayout';
import type { SidebarProps } from '@/app/Sidebar';
import type { DomainState } from '@/product/session/model/domainState';
import type { Surface } from '@/app/patterns/SessionHeader';
import type { CapabilityId } from '@/product/capability';
import type { FileOps } from '@/capabilities/files';
import type { Agent, Session } from '@/types';
import type { Project } from '@/product/project/types';
import { agentSupportsUnifiedCodingAgent } from '@/capabilities/coding-agent';
import type { NeedsAttentionQueueItem } from '@/product/session/model/sessionAttention';
import type {
  CapabilityFocus,
  WorkspaceStackReport,
} from '@/app/workspace/workspaceContext';

/**
 * `collapsible` is dropped here rather than passed through as `false`: the App
 * surface has no rail, and `AppSessionsSurface` does not accept the prop at all
 * (#1050 Finding 1 — the App used to inherit its `true` default and could
 * collapse itself inside its own overlay). `collapsed`/`onCollapsedChange` are
 * dropped for the same reason on the controlled side (#1196 §8): rail state is
 * Web column composition state and has no App presentation at all.
 */
type SidebarFields = Omit<
  SidebarProps,
  'className' | 'onSelect' | 'collapsible' | 'collapsed' | 'onCollapsedChange'
>;

interface MainShared {
  selectedSession: Session | null;
  selectedAgent: Agent | undefined;
  agents: Agent[];
  domain: DomainState | null;
  tool: CapabilityId;
  fileOps: FileOps | null;
  onSurfaceChange: (surface: Surface) => void;
  onToolChange: (tool: CapabilityId) => void;
  projects?: readonly Project[];
  projectsLoading?: boolean;
}

/**
 * The App experience's composition (#1049 stage 2).
 *
 * Replaces `SpatialLayout`. The difference that matters is what is mounted and
 * when: the Terminal is the root and is always present, while the Workspace
 * and Sessions layers exist only while they are open. Previously all three
 * pages were permanently mounted, which is why the App rendered two
 * `session-header-line` elements at all times and why the two headers could
 * disagree about which surface they described.
 *
 * `showWorkspace={false}` on the Terminal's `ShellMain` is still correct and
 * now means something slightly different: the Workspace is a sibling layer
 * that mounts its own `ShellMain`, so the root must not also render a
 * WorkspacePanel.
 */
export function AppLayout(props: {
  layer: AppLayer;
  onLayerChange: (layer: AppLayer) => void;
  sidebarProps: SidebarFields;
  onLayerSelect: (session: Session) => void;
  mainShared: MainShared;
  /**
   * Whether a Session exists for Workspace to be the depth *around* (#1082).
   * False means the layer is not rendered at all — `AppLayers` takes `null` as
   * "this layer does not exist", not as "render an empty one".
   */
  workspaceAvailable: boolean;
  /**
   * Fixture/testing override for the terminal, same contract as
   * `WorkspaceRegion.terminal`. The canonical App fixtures pass the static
   * `FixtureTerminal` here so a baseline can be captured without a live attach.
   */
  terminal?: MainProps['terminal'];
  /**
   * A standalone Project detail (#3025). When present it replaces the Sessions
   * list inside the Sessions layer; the Terminal layer stays mounted, so the
   * selected Session and its attach state survive Back.
   */
  projectDetail?: ReactNode;
  /**
   * A standalone Agent Details destination (#5660). Replaces the Sessions layer
   * while the Terminal stays mounted behind it.
   */
  agentDetail?: ReactNode;
}) {
  const {
    layer,
    onLayerChange,
    sidebarProps,
    onLayerSelect,
    mainShared,
    workspaceAvailable,
    terminal,
    projectDetail,
    agentDetail,
  } = props;

  // Whether a Workspace capability has pushed a detail (#1081).
  //
  // Held here because this is the nearest ancestor of both readers: the pager
  // below must stand down, and the Workspace layer above is what knows. The
  // layer is the only place that knows, so it reports through the same
  // arrangement it already uses to report a surface change. Reset when the
  // panel unmounts — the Workspace layer is unmounted whenever it is closed,
  // and a stale `true` would silence the Terminal's own gesture.
  const [workspaceDetailPushed, setWorkspaceDetailPushed] = useState(false);
  // The inner stack destinations a claimed contact may operate (#3971). Held
  // here because `AppLayers` is the single gesture coordinator and the
  // Workspace panel is the component that knows what its stack can do.
  const [workspaceStack, setWorkspaceStack] = useState<WorkspaceStackReport | null>(null);
  const [incomingWorkspaceFocus, setIncomingWorkspaceFocus] = useState<CapabilityFocus | undefined>();

  // One read/coordinate owner for the whole App Experience (#3523). The frame
  // keeps its layout height; the environment publishes what the browser makes
  // visible so the active layer can reveal a focused control without touching
  // Terminal geometry.
  const frameRef = useRef<HTMLDivElement>(null);
  useAppViewportEnvironment(frameRef);

  const handleOpenFileFromTerminal = useCallback(
    (path: string, line?: number, column?: number) => {
      setIncomingWorkspaceFocus({ capabilityId: 'files', resourceId: path, line, column });
      mainShared.onToolChange('files');
      onLayerChange('workspace');
    },
    [mainShared, onLayerChange],
  );

  const handleSelectAttention = useCallback(
    (item: NeedsAttentionQueueItem) => {
      onLayerSelect(item.session);
      const agent = mainShared.agents.find((a) => a.agent_id === item.session.agent_id);
      if (
        item.primaryRequest.reason === 'approval' &&
        agentSupportsUnifiedCodingAgent(agent)
      ) {
        setIncomingWorkspaceFocus({
          capabilityId: 'coding-agent',
          resourceId: item.primaryRequest.reference ?? item.primaryRequest.attention_ref,
        });
        mainShared.onToolChange('coding-agent');
        onLayerChange('workspace');
      }
    },
    [onLayerSelect, mainShared, onLayerChange],
  );

  return (
    <div
      ref={frameRef}
      data-app-viewport-environment=""
      className="flex min-h-0 flex-1"
    >
      <AppLayers
        layer={layer}
        onLayerChange={onLayerChange}
        workspaceDetailPushed={workspaceDetailPushed}
        workspaceStack={workspaceStack}
        sessions={
          agentDetail ?? projectDetail ?? (
            <div className="flex h-full min-h-0 flex-col">
              <AppSessionsSurface
                {...sidebarProps}
                onSelect={onLayerSelect}
                onSelectAttention={handleSelectAttention}
              />
            </div>
          )
        }
        terminal={
          <div className="flex h-full min-h-0 flex-col">
            <ShellMain
              {...mainShared}
              surface="terminal"
              showWorkspace={false}
              experience="app"
              onOpenDrawer={() => onLayerChange('sessions')}
              onOpenWorkspace={() => onLayerChange('workspace')}
              onOpenWorkspaceFile={handleOpenFileFromTerminal}
              onWorkspaceFocus={setIncomingWorkspaceFocus}
              terminal={terminal}
              keyboardAvoidanceActive={layer === 'terminal'}
            />
          </div>
        }
        workspace={!workspaceAvailable ? null : (
          /* Opaque, deliberately (#1051). The layers are stacked at `inset-0`,
             so a transparent Workspace layer showed the Terminal's chrome and
             its scrollback through its own header band: the baseline drew two
             session titles superimposed and `$ git status --short` under the
             page header. Making the *layer* carry the Workspace's ground is what
             makes "one navigation bar owns this depth" true of the pixels and
             not only of the DOM — and it is what the Sessions layer already
             does, so the two sibling layers stop disagreeing about whether the
             Terminal is visible behind them.

             `workspace.background` and not the canvas directly: `domain.json`
             names this ground, and `WorkspaceShell` draws the work region on the
             same token, so the layer and the region it contains cannot drift. */
          <div className="flex h-full min-h-0 flex-col bg-workspace-background">
            <ShellMain
              {...mainShared}
              surface="workspace"
              showTerminal={false}
              experience="app"
              onWorkspaceDepthChange={setWorkspaceDetailPushed}
              onWorkspaceStackChange={setWorkspaceStack}
              incomingFocus={incomingWorkspaceFocus}
              onIncomingFocusApplied={() => setIncomingWorkspaceFocus(undefined)}
            />
          </div>
        )}
      />
    </div>
  );
}
