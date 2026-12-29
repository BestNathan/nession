import { useEffect, useRef, useState } from 'react';
import { RefreshCw, Terminal } from 'lucide-react';
import { ConversationTranscript } from '@/shared/ai-conversation';
import { Button } from '@/components/ui/button';
import { WorkspaceBottomActions } from '@/components/ui/workspace-actions-slot';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type {
  WorkspaceContext,
  WorkspaceDepthControl,
} from '@/app/workspace/workspaceContext';
import type { PermissionRequest } from '@/generated/protocol/coding-agent/agent-coding-agent-permissions/v1';
import { useNativeCodingAgentWorkspace } from '../hooks/useNativeCodingAgentWorkspace';
import {
  hasVisibleTerminalSurface,
  isOperationAvailable,
  permissionActionBlockedReason,
} from '../model/capabilities';
import type { NativeNotice } from '../model/streamReducer';
import { NativeComposer } from './NativeComposer';
import { NativeHistoryPanel } from './NativeHistoryPanel';
import { NativeIdentityStrip } from './NativeIdentityStrip';
import { NativePermissionCard } from './NativePermissionCard';

const ICON_SM = 'size-[length:var(--nession-icon-sm)] shrink-0';
const ICON_GAP = 'mr-[var(--nession-shell-space-1)]';

export interface NativeCodingAgentWorkspaceProps {
  ctx: WorkspaceContext;
  /** App only: registers pushed depth for the single host AppPageHeader Back. */
  depth?: WorkspaceDepthControl;
}

function useHistoryAppDepth(
  options: {
    isApp: boolean;
    historyOpen: boolean;
    providerLabel: string;
    setHistoryOpen: (open: boolean) => void;
    depth?: WorkspaceDepthControl;
  },
) {
  const { isApp, historyOpen, providerLabel, setHistoryOpen, depth } = options;
  useEffect(() => {
    if (!isApp || !depth) {
      return undefined;
    }
    if (historyOpen) {
      depth.setPush({
        title: 'Conversations',
        subtitle: providerLabel,
        backLabel: `Back to ${providerLabel}`,
        onLeave: () => setHistoryOpen(false),
      });
    } else {
      depth.setPush(null);
    }
    return () => {
      depth.setPush(null);
    };
  }, [isApp, depth, historyOpen, providerLabel, setHistoryOpen]);
}

function UnsupportedBanner({ onReturnToTerminal }: { onReturnToTerminal?: () => void }) {
  return (
    <div
      data-testid="coding-agent-workspace-unsupported"
      className="flex min-h-0 flex-1 flex-col items-center justify-center gap-[length:var(--nession-shell-space-3)] p-[length:var(--nession-shell-space-4)] text-center"
    >
      <p className={cn('text-foreground', chromeSansRole('primary'))}>
        Unified coding-agent workspace is unavailable on this Agent
      </p>
      <p className={cn('max-w-sm text-muted-foreground', chromeSansRole('secondary'))}>
        Use the Terminal or provider-specific Workspace view for this Session.
      </p>
      {onReturnToTerminal ? (
        <Button type="button" variant="outline" size="sm" onClick={() => onReturnToTerminal()}>
          <Terminal aria-hidden className={cn(ICON_SM, ICON_GAP)} />
          Return to Terminal
        </Button>
      ) : null}
    </div>
  );
}

function NativeNoticeBanner({
  notice,
  onReload,
}: {
  notice: NativeNotice;
  onReload: () => void;
}) {
  return (
    <div
      role="status"
      data-testid="coding-agent-notice"
      data-notice-kind={notice.kind}
      className="flex shrink-0 flex-wrap items-center justify-between gap-[length:var(--nession-shell-space-2)] border-b border-border bg-muted/40 px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-1)]"
    >
      <span className={cn('min-w-0 flex-1 text-foreground', chromeSansRole('caption'))}>
        {notice.message}
      </span>
      <Button
        type="button"
        variant="outline"
        size="sm"
        data-testid="coding-agent-refresh"
        onClick={() => onReload()}
      >
        <RefreshCw aria-hidden className={cn(ICON_SM, ICON_GAP)} />
        Refresh
      </Button>
    </div>
  );
}

function PermissionsTray({
  pending,
  resolved,
  canRespond,
  blockedReason,
  inFlightIds,
  hasInteractiveTerminal,
  canCancel,
  touch,
  focusedPermissionRef,
  onRespond,
  onReturnToTerminal,
  onCancel,
  onReconcile,
  onRefresh,
}: {
  pending: readonly PermissionRequest[];
  resolved: readonly PermissionRequest[];
  canRespond: boolean;
  blockedReason: string | null;
  inFlightIds: readonly string[];
  hasInteractiveTerminal: boolean;
  canCancel: boolean;
  touch: boolean;
  focusedPermissionRef: string | null;
  onRespond: (ref: string, choiceId: string) => void;
  onReturnToTerminal?: () => void;
  onCancel?: () => void;
  onReconcile?: (ref: string) => void;
  onRefresh?: () => void;
}) {
  if (pending.length === 0 && resolved.length === 0) {
    return null;
  }
  return (
    <div
      data-testid="coding-agent-permissions-tray"
      data-workspace-fixed-role="context"
      className="flex shrink-0 flex-col gap-[length:var(--nession-shell-space-2)] border-t border-border px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-2)]"
    >
      {pending.map((permission) => (
        <NativePermissionCard
          key={permission.permission_ref}
          permission={permission}
          canRespond={canRespond}
          blockedReason={blockedReason}
          inFlight={inFlightIds.includes(permission.permission_ref)}
          hasInteractiveTerminal={hasInteractiveTerminal}
          canCancel={canCancel}
          touch={touch}
          focused={focusedPermissionRef === permission.permission_ref}
          onRespond={onRespond}
          onReturnToTerminal={onReturnToTerminal}
          onCancel={onCancel}
          onReconcile={onReconcile}
          onRefresh={onRefresh}
        />
      ))}
      {resolved.slice(-2).map((permission) => (
        <NativePermissionCard
          key={permission.permission_ref}
          permission={permission}
          canRespond={false}
          blockedReason={null}
          inFlight={false}
          touch={touch}
          onRespond={() => {}}
        />
      ))}
    </div>
  );
}

function deriveWorkspaceActions(
  ws: ReturnType<typeof useNativeCodingAgentWorkspace>,
  ctx: WorkspaceContext,
) {
  const status = ws.state.statusEntry;
  const caps = status?.capabilities ?? [];
  return {
    permissionBlockedReason: permissionActionBlockedReason(ws.state.connectionOnline, status),
    canResume: isOperationAvailable(caps, 'enter_resume'),
    canCancel: isOperationAvailable(caps, 'cancel'),
    canExit:
      ws.state.connectionOnline &&
      status?.control_mode === 'native_managed' &&
      isOperationAvailable(caps, 'exit'),
    hasInteractiveTerminal: hasVisibleTerminalSurface(status),
    terminalHandoff: hasVisibleTerminalSurface(status) ? ctx.onReturnToTerminal : undefined,
    activeConvId: ws.state.activeConversationRef?.provider_conversation_id ?? null,
    runtimeGeneration: status?.runtime_ref?.runtime_generation ?? null,
    isAgyProvider: status?.provider_id === 'agy',
  };
}

function usePermissionFocus({
  focusResourceId,
  pendingCount,
  setHistoryOpen,
  onFocusConsumed,
  rootRef,
}: {
  focusResourceId: string | undefined;
  pendingCount: number;
  setHistoryOpen: (open: boolean) => void;
  onFocusConsumed: (() => void) | undefined;
  rootRef: React.RefObject<HTMLDivElement | null>;
}) {
  const [focusedPermissionRef, setFocusedPermissionRef] = useState<string | null>(null);
  useEffect(() => {
    if (!focusResourceId) {
      return;
    }
    setHistoryOpen(false);
    setFocusedPermissionRef(focusResourceId);
    const escaped =
      typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
        ? CSS.escape(focusResourceId)
        : focusResourceId.replace(/"/g, '\\"');
    const card = rootRef.current?.querySelector<HTMLElement>(`[data-permission-ref="${escaped}"]`);
    if (card) {
      card.scrollIntoView?.({ block: 'nearest' });
      card.focus();
      onFocusConsumed?.();
    }
  }, [focusResourceId, pendingCount, setHistoryOpen, onFocusConsumed, rootRef]);
  return focusedPermissionRef;
}

function NativeActiveSurface({
  ws,
  actions,
  isApp,
  focusedPermissionRef,
  composerElement,
}: {
  ws: ReturnType<typeof useNativeCodingAgentWorkspace>;
  actions: ReturnType<typeof deriveWorkspaceActions>;
  isApp: boolean;
  focusedPermissionRef: string | null;
  composerElement: React.ReactNode;
}) {
  return (
    <>
      <NativeIdentityStrip
        providerLabel={ws.providerLabel}
        sessionName={ws.sessionName!}
        conversationId={actions.activeConvId}
        runtimeGeneration={actions.runtimeGeneration}
        statusEntry={ws.state.statusEntry}
        online={ws.state.connectionOnline}
        viewMode={ws.state.viewMode}
        canExit={actions.canExit}
        onExitRuntime={() => void ws.exitRuntime()}
        onOpenHistory={() => void ws.openHistoryList()}
        onReturnToBound={ws.returnToBoundConversation}
      />
      {ws.state.notice ? (
        <NativeNoticeBanner notice={ws.state.notice} onReload={ws.reload} />
      ) : null}
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <ConversationTranscript
          snapshot={ws.snapshot}
          providerLabel={ws.providerLabel}
          onLoadOlder={ws.loadOlder}
          onReload={ws.reload}
        />
      </div>
      <PermissionsTray
        pending={ws.pendingPermissions}
        resolved={ws.resolvedPermissions}
        canRespond={actions.permissionBlockedReason === null}
        blockedReason={actions.permissionBlockedReason}
        inFlightIds={ws.state.inFlightPermissions}
        hasInteractiveTerminal={actions.hasInteractiveTerminal}
        canCancel={actions.canCancel}
        touch={isApp}
        focusedPermissionRef={focusedPermissionRef}
        onRespond={(ref, choiceId) => void ws.respondPermission(ref, choiceId)}
        onReturnToTerminal={actions.terminalHandoff}
        onCancel={() => void ws.cancelTurn()}
        onReconcile={(ref) => void ws.reconcilePermission(ref)}
        onRefresh={ws.reload}
      />
      {isApp ? <WorkspaceBottomActions>{composerElement}</WorkspaceBottomActions> : composerElement}
    </>
  );
}

export function NativeCodingAgentWorkspace({
  ctx,
  depth,
}: NativeCodingAgentWorkspaceProps) {
  const ws = useNativeCodingAgentWorkspace(ctx);
  const isApp = ctx.experience === 'app';
  const rootRef = useRef<HTMLDivElement>(null);
  const focusResourceId =
    ctx.focus?.capabilityId === 'coding-agent' ? ctx.focus.resourceId : undefined;
  const focusedPermissionRef = usePermissionFocus({
    focusResourceId,
    pendingCount: ws.pendingPermissions.length,
    setHistoryOpen: ws.setHistoryOpen,
    onFocusConsumed: ctx.onFocusConsumed,
    rootRef,
  });

  useHistoryAppDepth({
    isApp,
    historyOpen: ws.historyOpen,
    providerLabel: ws.providerLabel,
    setHistoryOpen: ws.setHistoryOpen,
    depth,
  });

  if (!ctx.session || !ws.agentId || !ws.sessionName) {
    return (
      <div
        data-testid="coding-agent-workspace"
        className="flex min-h-0 flex-1 items-center justify-center p-[length:var(--nession-shell-space-4)] text-center"
      >
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
          Select a Session to inspect its coding-agent conversation.
        </p>
      </div>
    );
  }

  if (!ws.supported) {
    return <UnsupportedBanner onReturnToTerminal={ctx.onReturnToTerminal} />;
  }

  const actions = deriveWorkspaceActions(ws, ctx);

  const composerElement = (
    <NativeComposer
      online={ws.state.connectionOnline}
      viewMode={ws.state.viewMode}
      statusEntry={ws.state.statusEntry}
      pendingCommand={ws.state.pendingCommand}
      hasPendingPermission={ws.pendingPermissions.length > 0}
      onSubmit={ws.submitPrompt}
      onCancel={ws.cancelTurn}
      onReconcileReceipt={ws.reconcilePendingReceipt}
      onEnterNew={ws.enterNew}
      onReturnToTerminal={actions.terminalHandoff}
      reserveWebCapsuleClearance={!isApp}
    />
  );

  return (
    <div
      ref={rootRef}
      data-testid="coding-agent-workspace"
      data-session-id={ctx.session.session_id}
      data-provider-id={ws.state.statusEntry?.provider_id ?? ''}
      data-control-transport={ws.state.statusEntry?.control_transport ?? ''}
      data-conversation-id={actions.activeConvId ?? ''}
      data-runtime-generation={actions.runtimeGeneration ?? ''}
      data-online={ws.state.connectionOnline ? 'true' : 'false'}
      data-view-mode={ws.state.viewMode}
      className="flex min-h-0 flex-1 flex-col overflow-hidden"
    >
      {ws.historyOpen ? (
        <NativeHistoryPanel
          conversations={ws.state.conversations}
          boundConversationKey={ws.boundConversationKey}
          activeConversationKey={ws.activeConversationKey}
          canResume={actions.canResume}
          isAgyProvider={actions.isAgyProvider}
          touch={isApp}
          onSelect={ws.selectConversation}
          onResume={(ref, transport) => void ws.enterResume(ref, transport)}
          onClose={isApp ? undefined : () => ws.setHistoryOpen(false)}
        />
      ) : (
        <NativeActiveSurface
          ws={ws}
          actions={actions}
          isApp={isApp}
          focusedPermissionRef={focusedPermissionRef}
          composerElement={composerElement}
        />
      )}
    </div>
  );
}
