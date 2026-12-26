import { useState } from 'react';
import { Globe, Plus, RefreshCw } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import type { WorkspaceViewProps } from '@/app/workspace/workspaceContext';
import type { ChromeClient } from '../ChromePlugin';
import { useChromeWorkspace, type ChromeWorkspaceController } from '../hooks/useChromeWorkspace';
import { isExternalInstance } from '../model';
import { ChromeAuthPanel } from './ChromeAuthPanel';
import { ChromeCreateDialog } from './ChromeCreateDialog';
import { ChromeInstanceBar } from './ChromeInstanceBar';
import { ChromeRemoteViewport } from './ChromeRemoteViewport';
import { ChromeSemanticInspector } from './ChromeSemanticInspector';
import { ChromeTabStrip } from './ChromeTabStrip';
import { ChromeToolbar } from './ChromeToolbar';
import {
  CHROME_EMPTY_STATE,
  CHROME_GAP_1,
  CHROME_GAP_2,
  CHROME_ICON_MD,
  CHROME_ICON_SM,
  CHROME_TEXT_METADATA,
  CHROME_TEXT_PRIMARY,
} from './chromeStyles';

export interface ChromeWebWorkspaceProps extends WorkspaceViewProps {
  client?: ChromeClient;
  holderId?: string;
}

function ChromeWebEmptyOrOffline({
  chrome,
  agentLabel,
  onOpenCreate,
}: {
  chrome: ChromeWorkspaceController;
  agentLabel: string;
  onOpenCreate: () => void;
}) {
  if (!chrome.activeAgentOnline) {
    return (
      <div data-testid="chrome-agent-offline-state" className={CHROME_EMPTY_STATE}>
        <Globe className={cn(CHROME_ICON_MD, 'text-muted-foreground')} />
        <div className={cn('flex flex-col', CHROME_GAP_1)}>
          <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>Agent unreachable</p>
          <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>
            {agentLabel} is currently offline. Nession preserved your selection and will not
            silently fall back to another Agent.
          </p>
        </div>
        <Button type="button" variant="outline" size="sm" onClick={() => void chrome.refreshInstances()}>
          <RefreshCw className={CHROME_ICON_SM} />
          Retry
        </Button>
      </div>
    );
  }

  if (!chrome.activeAgentSupportsList) {
    return (
      <div data-testid="chrome-unsupported-state" className={CHROME_EMPTY_STATE}>
        <Globe className={cn(CHROME_ICON_MD, 'text-muted-foreground')} />
        <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>
          Chrome is not supported on {agentLabel}
        </p>
        <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>
          This Agent does not advertise Chrome runtime support. Switch to an authorized Agent with
          Chrome enabled to continue.
        </p>
      </div>
    );
  }

  if (chrome.instances.length === 0) {
    return (
      <div data-testid="chrome-empty-instances-state" className={CHROME_EMPTY_STATE}>
        <Globe className={cn(CHROME_ICON_MD, 'text-muted-foreground')} />
        <div className={cn('flex flex-col', CHROME_GAP_1)}>
          <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>No Chrome instances on {agentLabel}</p>
          <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>
            Launch an isolated Managed Chrome instance on this Agent, or pair your local Chrome
            browser using the Nession Chrome extension.
          </p>
        </div>
        <div className={cn('flex flex-wrap items-center justify-center', CHROME_GAP_2)}>
          <Button type="button" size="sm" data-testid="chrome-empty-create-btn" onClick={onOpenCreate}>
            <Plus className={CHROME_ICON_SM} />
            Create Managed Chrome
          </Button>
          <Button type="button" variant="outline" size="sm" onClick={() => void chrome.refreshInstances()}>
            <RefreshCw className={CHROME_ICON_SM} />
            Refresh
          </Button>
        </div>
      </div>
    );
  }

  if (chrome.selectedInstance) {
    const inst = chrome.selectedInstance;
    return (
      <div data-testid="chrome-instance-offline-state" className={CHROME_EMPTY_STATE}>
        <Globe className={cn(CHROME_ICON_MD, 'text-muted-foreground')} />
        <div className={cn('flex flex-col', CHROME_GAP_1)}>
          <p className={cn('text-foreground', CHROME_TEXT_PRIMARY)}>
            {inst.display_name} is {inst.lifecycle} ({inst.connection})
          </p>
          <p className={cn('text-muted-foreground', CHROME_TEXT_METADATA)}>
            {isExternalInstance(inst)
              ? 'Reconnect from your local Nession Chrome extension popup to resume sharing tabs.'
              : 'Start this managed Chrome instance to browse and share tabs.'}
          </p>
        </div>
        <div className={cn('flex items-center', CHROME_GAP_2)}>
          {!isExternalInstance(inst) && inst.supported_operations.includes('start') ? (
            <Button type="button" size="sm" onClick={() => void chrome.startInstance(inst)}>
              Start Chrome
            </Button>
          ) : null}
          <Button type="button" variant="outline" size="sm" onClick={() => void chrome.refreshInstances()}>
            <RefreshCw className={CHROME_ICON_SM} />
            Refresh
          </Button>
        </div>
      </div>
    );
  }

  return null;
}

function ChromeWebBrowserBody({
  chrome,
  instanceRunning,
}: {
  chrome: ChromeWorkspaceController;
  instanceRunning: boolean;
}) {
  const isExt = chrome.selectedInstance ? isExternalInstance(chrome.selectedInstance) : false;
  return (
    <>
      {isExt ? (
        <div className="border-b border-border bg-background px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-2)]">
          <ChromeAuthPanel
            authStatus={chrome.authStatus}
            unsupported={chrome.authUnsupported}
            busy={chrome.authBusy}
            onDecide={(req, decision) => void chrome.decideAuth(req, decision)}
            onRevokeOrigin={(origin) => void chrome.revokeOrigin(origin)}
          />
        </div>
      ) : null}
      <ChromeTabStrip
        tabs={chrome.tabs}
        selectedTabId={chrome.selectedTab?.handle.tab_id ?? null}
        isExternal={isExt}
        canCloseTab={chrome.hasHumanControl}
        busy={chrome.actionBusy}
        onSelectTab={(tab) => chrome.selectTab(tab)}
        onCloseTab={(tab) => void chrome.closeTab(tab)}
        onOpenTab={() => void chrome.openNewTab()}
      />
      <ChromeToolbar
        tab={chrome.selectedTab}
        canControl={chrome.inputGuard.allowed}
        canOpenTab={instanceRunning}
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
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden lg:flex-row">
        <ChromeRemoteViewport
          tab={chrome.selectedTab}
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
    </>
  );
}

export function ChromeWebWorkspace({ ctx, client, holderId }: ChromeWebWorkspaceProps) {
  const [createOpen, setCreateOpen] = useState(false);

  const chrome = useChromeWorkspace({
    defaultAgent: ctx.agent,
    agents: ctx.agents,
    isPageVisible: true,
    client,
    holderId,
  });

  const agentLabel =
    chrome.activeAgent?.display_name ||
    chrome.activeAgent?.hostname ||
    chrome.activeAgentId ||
    'current Agent';

  const instanceRunning =
    chrome.selectedInstance !== null &&
    chrome.selectedInstance.connection === 'connected' &&
    chrome.selectedInstance.lifecycle === 'running' &&
    !chrome.instanceReplaced;

  const showActiveBrowser =
    chrome.activeAgentOnline &&
    chrome.activeAgentSupportsList &&
    chrome.instances.length > 0 &&
    instanceRunning;

  return (
    <div data-testid="chrome-workspace-web" className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      <ChromeInstanceBar
        activeAgentId={chrome.activeAgentId}
        chromeAgents={chrome.chromeAgents}
        instances={chrome.instances}
        selectedInstance={chrome.selectedInstance}
        instanceReplaced={chrome.instanceReplaced}
        busy={chrome.actionBusy}
        onSelectAgent={chrome.selectAgent}
        onSelectInstance={(inst) => chrome.selectInstance(inst)}
        onAcceptReplaced={chrome.acceptReplacedInstance}
        onRefresh={() => void chrome.refreshInstances()}
        onOpenCreate={() => setCreateOpen(true)}
        onStart={(inst) => void chrome.startInstance(inst)}
        onStop={(inst) => void chrome.stopInstance(inst)}
        onDelete={(inst, purge) => void chrome.deleteInstance(inst, purge)}
        onDisconnect={(inst) => void chrome.disconnectInstance(inst)}
      />
      {!showActiveBrowser ? (
        <ChromeWebEmptyOrOffline chrome={chrome} agentLabel={agentLabel} onOpenCreate={() => setCreateOpen(true)} />
      ) : (
        <ChromeWebBrowserBody chrome={chrome} instanceRunning={instanceRunning} />
      )}
      <ChromeCreateDialog
        open={createOpen}
        onOpenChange={setCreateOpen}
        agentLabel={agentLabel}
        availability={chrome.availability}
        busy={chrome.actionBusy}
        onCreate={chrome.createManagedInstance}
      />
    </div>
  );
}
