import { useCallback, useEffect, useRef, useState } from 'react';
import { useAtomValue } from 'jotai';
import { Bot, ChevronRight, Globe, Lock, Plus, RefreshCw } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { WorkspaceBoundedScrollport } from '@/components/ui/workspace-scrollport';
import { cn } from '@/shared/lib/utils';
import type { WorkspaceAppViewProps } from '@/app/workspace/workspaceContext';
import type { ChromeClient } from '../ChromePlugin';
import { useChromeWorkspace, type ChromeWorkspaceController } from '../hooks/useChromeWorkspace';
import { isExternalInstance } from '../model';
import { chromeSelectionAtom } from '../state/chromeSelectionAtom';
import { ChromeAuthPanel } from './ChromeAuthPanel';
import { ChromeCreateDialog } from './ChromeCreateDialog';
import { ChromeRemoteViewport } from './ChromeRemoteViewport';
import { ChromeSemanticInspector } from './ChromeSemanticInspector';
import { ChromeToolbar } from './ChromeToolbar';
import {
  CHROME_GAP_1,
  CHROME_GAP_2,
  CHROME_GAP_3,
  CHROME_ICON_MD,
  CHROME_ICON_SM,
  CHROME_PAD_PANEL,
  CHROME_PAD_ROW,
  CHROME_RADIUS_SURFACE,
  CHROME_ROW_TOUCH,
  CHROME_TEXT_CODE,
  CHROME_TEXT_METADATA,
  CHROME_TEXT_PRIMARY,
} from './chromeStyles';

export interface ChromeAppWorkspaceProps extends WorkspaceAppViewProps {
  client?: ChromeClient;
  holderId?: string;
}

function ChromeAppTabRow({ tab, onOpen }: { tab: ChromeWorkspaceController['tabs'][number]; onOpen: () => void }) {
  return (
    <li>
      <button
        type="button"
        data-testid={`chrome-app-tab-${tab.handle.tab_id}`}
        onClick={onOpen}
        className={cn(
          'flex w-full items-center justify-between border border-border bg-card text-left transition-colors hover:bg-accent/50',
          CHROME_ROW_TOUCH, CHROME_GAP_3, CHROME_PAD_ROW, CHROME_RADIUS_SURFACE,
        )}
      >
        <div className="min-w-0 flex-1">
          <div className={cn('flex items-center', CHROME_GAP_1)}>
            {tab.access === 'read_only' ? <Lock className={cn(CHROME_ICON_SM, 'text-muted-foreground')} /> : null}
            {tab.lease?.holder_kind === 'agent' ? <Bot className={cn(CHROME_ICON_SM, 'text-foreground')} /> : null}
            <p className={cn('truncate text-foreground', CHROME_TEXT_PRIMARY)}>{tab.title || tab.url}</p>
          </div>
          <p className={cn('truncate text-muted-foreground', CHROME_TEXT_CODE)}>{tab.url}</p>
        </div>
        <div className={cn('flex shrink-0 items-center', CHROME_GAP_1)}>
          <Badge variant="outline">{tab.access === 'interactive' ? 'Interactive' : 'Read only'}</Badge>
          <ChevronRight className={cn(CHROME_ICON_SM, 'text-muted-foreground')} />
        </div>
      </button>
    </li>
  );
}

function ChromeAppTabsView({ chrome }: { chrome: ChromeWorkspaceController }) {
  const inst = chrome.selectedInstance;
  if (!inst) {
    return null;
  }
  const isExt = isExternalInstance(inst);

  return (
    <WorkspaceBoundedScrollport data-testid="chrome-app-tabs" className={cn('flex flex-col', CHROME_GAP_3, CHROME_PAD_PANEL)}>
      <div className={cn('flex flex-wrap items-center justify-between border border-border bg-card', CHROME_GAP_2, CHROME_PAD_ROW, CHROME_RADIUS_SURFACE, CHROME_TEXT_METADATA)}>
        <div className={cn('flex flex-col', CHROME_GAP_1)}>
          <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>{inst.display_name}</p>
          <p className="text-muted-foreground">{inst.ownership} · {inst.mode} · {inst.persistence} · {inst.connection}</p>
        </div>
        <div className={cn('flex items-center', CHROME_GAP_1)}>
          {isExt && inst.supported_operations.includes('disconnect') ? (
            <Button type="button" variant="outline" size="sm" disabled={chrome.actionBusy} onClick={() => void chrome.disconnectInstance(inst)}>Disconnect</Button>
          ) : !isExt && inst.supported_operations.includes('start') ? (
            <Button type="button" size="sm" disabled={chrome.actionBusy} onClick={() => void chrome.startInstance(inst)}>Start</Button>
          ) : !isExt && inst.supported_operations.includes('stop') ? (
            <Button type="button" variant="outline" size="sm" disabled={chrome.actionBusy} onClick={() => void chrome.stopInstance(inst)}>Stop</Button>
          ) : null}
        </div>
      </div>

      {isExt ? (
        <ChromeAuthPanel
          authStatus={chrome.authStatus}
          unsupported={chrome.authUnsupported}
          busy={chrome.authBusy}
          onDecide={(req, decision) => void chrome.decideAuth(req, decision)}
          onRevokeOrigin={(origin) => void chrome.revokeOrigin(origin)}
        />
      ) : null}

      {chrome.tabs.length === 0 ? (
        <div className={cn('flex flex-col items-center border border-dashed border-border text-center text-muted-foreground', CHROME_GAP_2, CHROME_PAD_PANEL, CHROME_RADIUS_SURFACE, CHROME_TEXT_METADATA)}>
          <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>No authorized tabs</p>
          <p>{isExt ? 'Share a tab from the Nession Chrome extension popup to view it here.' : 'Open a new tab to start browsing on this managed instance.'}</p>
          {!isExt ? (
            <Button type="button" size="sm" onClick={() => void chrome.openNewTab()}><Plus className={CHROME_ICON_SM} /> Open tab</Button>
          ) : null}
        </div>
      ) : (
        <ul className={cn('flex flex-col', CHROME_GAP_2)}>
          {chrome.tabs.map((tab) => (
            <ChromeAppTabRow key={tab.handle.tab_id} tab={tab} onOpen={() => chrome.selectTab(tab, 'page')} />
          ))}
        </ul>
      )}
    </WorkspaceBoundedScrollport>
  );
}

function ChromeAppInstancesView({
  chrome,
  agentLabel,
  onOpenCreate,
}: {
  chrome: ChromeWorkspaceController;
  agentLabel: string;
  onOpenCreate: () => void;
}) {
  return (
    <WorkspaceBoundedScrollport
      data-testid="chrome-app-instances"
      className={cn('flex flex-col', CHROME_GAP_3, CHROME_PAD_PANEL)}
    >
      {chrome.chromeAgents.length > 1 ? (
        <div className={cn('flex flex-wrap', CHROME_GAP_1)}>
          {chrome.chromeAgents.map((agent) => (
            <Button
              key={agent.agent_id}
              type="button"
              size="sm"
              variant={agent.agent_id === chrome.activeAgentId ? 'default' : 'outline'}
              onClick={() => chrome.selectAgent(agent.agent_id)}
            >
              {agent.display_name || agent.hostname || agent.agent_id}
            </Button>
          ))}
        </div>
      ) : null}

      {!chrome.activeAgentOnline ? (
        <div
          className={cn(
            'flex flex-col items-center border border-border bg-card text-center text-muted-foreground',
            CHROME_GAP_2,
            CHROME_PAD_PANEL,
            CHROME_RADIUS_SURFACE,
            CHROME_TEXT_METADATA,
          )}
        >
          <Globe className={CHROME_ICON_MD} />
          <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>Agent unreachable</p>
          <p>{agentLabel} is currently offline.</p>
          <Button type="button" variant="outline" size="sm" onClick={() => void chrome.refreshInstances()}>
            <RefreshCw className={CHROME_ICON_SM} />
            Retry
          </Button>
        </div>
      ) : chrome.instances.length === 0 ? (
        <div
          className={cn(
            'flex flex-col items-center border border-dashed border-border text-center text-muted-foreground',
            CHROME_GAP_2,
            CHROME_PAD_PANEL,
            CHROME_RADIUS_SURFACE,
            CHROME_TEXT_METADATA,
          )}
        >
          <Globe className={CHROME_ICON_MD} />
          <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>No Chrome instances on {agentLabel}</p>
          <p>
            Create an isolated Managed Chrome instance or pair a local Chrome browser via the
            Nession extension.
          </p>
          <Button type="button" size="sm" data-testid="chrome-app-create-btn" onClick={onOpenCreate}>
            <Plus className={CHROME_ICON_SM} />
            Create Managed Chrome
          </Button>
        </div>
      ) : (
        <ul className={cn('flex flex-col', CHROME_GAP_2)}>
          {chrome.instances.map((inst) => (
            <li key={inst.chrome_id}>
              <button
                type="button"
                data-testid={`chrome-app-instance-${inst.chrome_id}`}
                onClick={() => chrome.selectInstance(inst, 'tabs')}
                className={cn(
                  'flex w-full items-center justify-between border border-border bg-card text-left transition-colors hover:bg-accent/50',
                  CHROME_ROW_TOUCH,
                  CHROME_GAP_3,
                  CHROME_PAD_ROW,
                  CHROME_RADIUS_SURFACE,
                )}
              >
                <div className="min-w-0 flex-1">
                  <div className={cn('flex items-center', CHROME_GAP_2)}>
                    <p className={cn('truncate text-foreground', CHROME_TEXT_PRIMARY)}>{inst.display_name}</p>
                    <Badge variant="outline" className="capitalize">
                      {inst.ownership}
                    </Badge>
                  </div>
                  <p className={cn('truncate text-muted-foreground', CHROME_TEXT_METADATA)}>
                    {inst.mode} · {inst.persistence} · {inst.lifecycle} / {inst.connection}
                  </p>
                </div>
                <div className={cn('flex shrink-0 items-center', CHROME_GAP_1)}>
                  <Badge variant="secondary">{inst.shared_tabs.length} tabs</Badge>
                  <ChevronRight className={cn(CHROME_ICON_SM, 'text-muted-foreground')} />
                </div>
              </button>
            </li>
          ))}
        </ul>
      )}
    </WorkspaceBoundedScrollport>
  );
}

function useChromeAppDepthSync(
  effectiveDepth: 'instances' | 'tabs' | 'page',
  chrome: ChromeWorkspaceController,
  depth: WorkspaceAppViewProps['depth'],
  onOpenCreate: () => void,
) {
  const cbRef = useRef({
    setAppDepth: chrome.setAppDepth,
    refreshCapture: chrome.refreshCapture,
    openNewTab: chrome.openNewTab,
    refreshTabs: chrome.refreshTabs,
    refreshInstances: chrome.refreshInstances,
    onOpenCreate,
  });
  cbRef.current = {
    setAppDepth: chrome.setAppDepth,
    refreshCapture: chrome.refreshCapture,
    openNewTab: chrome.openNewTab,
    refreshTabs: chrome.refreshTabs,
    refreshInstances: chrome.refreshInstances,
    onOpenCreate,
  };

  const instId = chrome.selectedInstance?.chrome_id ?? null;
  const instName = chrome.selectedInstance?.display_name ?? '';
  const instOwnership = chrome.selectedInstance?.ownership ?? '';
  const instMode = chrome.selectedInstance?.mode ?? '';
  const tabId = chrome.selectedTab?.handle.tab_id ?? null;
  const tabTitle = chrome.selectedTab?.title || chrome.selectedTab?.url || 'Tab';

  useEffect(() => {
    if (effectiveDepth === 'page' && instId && tabId) {
      depth.setPush({
        title: tabTitle,
        subtitle: instName,
        backLabel: instName,
        ancestors: [
          { id: 'tabs', title: instName },
          { id: 'instances', title: 'Chrome' },
        ],
        onLeave: () => cbRef.current.setAppDepth('tabs'),
        onJumpToAncestor: (id) => {
          if (id === 'instances') { cbRef.current.setAppDepth('instances'); }
          else if (id === 'tabs') { cbRef.current.setAppDepth('tabs'); }
        },
      });
      depth.setActions?.([{ id: 'chrome-refresh-capture', label: 'Refresh capture', icon: 'refresh', priority: true, onActivate: () => void cbRef.current.refreshCapture() }]);
      return;
    }

    if (effectiveDepth === 'tabs' && instId) {
      depth.setPush({
        title: instName,
        subtitle: `${instOwnership} · ${instMode}`,
        backLabel: 'Chrome',
        ancestors: [{ id: 'instances', title: 'Chrome' }],
        onLeave: () => cbRef.current.setAppDepth('instances'),
        onJumpToAncestor: (id) => { if (id === 'instances') { cbRef.current.setAppDepth('instances'); } },
      });
      depth.setActions?.([
        { id: 'chrome-new-tab', label: 'New tab', icon: 'create', priority: true, onActivate: () => void cbRef.current.openNewTab() },
        { id: 'chrome-refresh-tabs', label: 'Refresh tabs', icon: 'refresh', onActivate: () => void cbRef.current.refreshTabs() },
      ]);
      return;
    }

    depth.setPush(null);
    depth.setActions?.([
      { id: 'chrome-new-instance', label: 'New Chrome', icon: 'create', priority: true, onActivate: () => cbRef.current.onOpenCreate() },
      { id: 'chrome-refresh-instances', label: 'Refresh', icon: 'refresh', onActivate: () => void cbRef.current.refreshInstances() },
    ]);
  }, [effectiveDepth, instId, instName, instOwnership, instMode, tabId, tabTitle, depth]);
}

function ChromeAppPageView({ chrome }: { chrome: ChromeWorkspaceController }) {
  const { selectedInstance, selectedTab } = chrome;
  if (!selectedInstance || !selectedTab) {
    return null;
  }
  return (
    <div data-testid="chrome-app-page" className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      <ChromeToolbar
        tab={selectedTab}
        canControl={chrome.inputGuard.allowed}
        canOpenTab={selectedInstance.connection === 'connected' && selectedInstance.lifecycle === 'running'}
        inspectorOpen={chrome.selection.inspectorOpen}
        busy={chrome.actionBusy}
        onBack={() => void chrome.goBack()}
        onForward={() => void chrome.goForward()}
        onReload={() => void chrome.reloadPage()}
        onNavigate={(url) => void chrome.navigate(url)}
        onOpenTab={() => void chrome.openNewTab()}
        onRefreshCapture={() => void chrome.refreshCapture()}
        onToggleInspector={() => chrome.setInspectorOpen(!chrome.selection.inspectorOpen)}
      />
      <ChromeRemoteViewport
        tab={selectedTab}
        frame={chrome.frame}
        streamStatus={chrome.streamStatus}
        effectiveLease={chrome.effectiveLease}
        hasHumanControl={chrome.hasHumanControl}
        leaseConflict={chrome.leaseConflict}
        holderId={chrome.holderId}
        inputGuard={chrome.inputGuard}
        failure={chrome.failure}
        busy={chrome.actionBusy}
        onTakeControl={(takeover) => void chrome.takeControl(takeover)}
        onReleaseControl={() => void chrome.releaseControl()}
        onRefreshCapture={() => void chrome.refreshCapture()}
        onClickCoordinate={(coord) => void chrome.clickCoordinate(coord)}
        onTypeText={(text, submit) => void chrome.typeText(text, submit)}
        onPressKey={(key, modifiers) => void chrome.pressKey(key, modifiers)}
        onScrollViewport={(dx, dy, x, y) => void chrome.scrollViewport(dx, dy, x, y)}
      />
      {chrome.selection.inspectorOpen ? (
        <ChromeSemanticInspector
          snapshot={chrome.snapshot}
          canInteract={chrome.inputGuard.allowed}
          busy={chrome.actionBusy}
          onRefresh={() => void chrome.refreshSnapshot()}
          onClose={() => chrome.setInspectorOpen(false)}
          onClickElement={(target) => void chrome.clickTarget(target)}
        />
      ) : null}
    </div>
  );
}

export function ChromeAppWorkspace({ ctx, depth, client, holderId }: ChromeAppWorkspaceProps) {
  const [createOpen, setCreateOpen] = useState(false);
  const currentSelection = useAtomValue(chromeSelectionAtom);

  const chrome = useChromeWorkspace({
    defaultAgent: ctx.agent,
    agents: ctx.agents,
    isPageVisible: currentSelection.appDepth === 'page',
    client,
    holderId,
  });

  const effectiveDepth =
    chrome.selection.appDepth === 'page' && chrome.selectedInstance && chrome.selectedTab
      ? 'page'
      : chrome.selection.appDepth !== 'instances' && chrome.selectedInstance
        ? 'tabs'
        : 'instances';

  const agentLabel =
    chrome.activeAgent?.display_name || chrome.activeAgent?.hostname || chrome.activeAgentId || 'current Agent';

  const openCreateDialog = useCallback(() => setCreateOpen(true), []);
  useChromeAppDepthSync(effectiveDepth, chrome, depth, openCreateDialog);

  if (effectiveDepth === 'page') {
    return <ChromeAppPageView chrome={chrome} />;
  }
  if (effectiveDepth === 'tabs') {
    return <ChromeAppTabsView chrome={chrome} />;
  }
  return (
    <>
      <ChromeAppInstancesView chrome={chrome} agentLabel={agentLabel} onOpenCreate={() => setCreateOpen(true)} />
      <ChromeCreateDialog open={createOpen} onOpenChange={setCreateOpen} agentLabel={agentLabel} availability={chrome.availability} busy={chrome.actionBusy} onCreate={chrome.createManagedInstance} />
    </>
  );
}
