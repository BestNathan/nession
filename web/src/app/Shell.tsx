import { useCallback } from 'react';
import { Loader2, X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip';
import { ShellDialogs } from '@/app/ShellDialogs';
import { WorkspaceRegion } from '@/app/WorkspaceRegion';
import { useShellState } from '@/app/useShellState';
import { currentExperienceMode, resolveExperienceMode } from '@/app/experienceMode';
import { SessionDetailsDialog } from '@/app/patterns/SessionDetailsDialog';
import { useSessionDetails } from '@/app/useSessionDetails';
import { useProjectShell } from '@/app/useProjectShell';
import { useAgentShell } from '@/app/useAgentShell';
import { getToken } from '@/app/auth';
import { LiveSessionAttentionProvider } from '@/product/session/hooks/useSessionAttention';
import { deriveServerSocketUrl } from '@/shared/lib/serverSocketUrl';
import type { ConnectionState } from '@/platform/socket';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';

export interface ShellProps {
  connectionStatus: ConnectionState;
  onRetry?: () => void;
}


function ShellNotices({
  error,
  onDismiss,
  connectionStatus,
  onRetry,
}: {
  error: string | null;
  onDismiss: () => void;
  connectionStatus: ConnectionState;
  onRetry?: () => void;
}) {
  return (
    <>
      {error ? (
        <div
          data-testid="shell-error"
          className={cn('flex shrink-0 items-center gap-[var(--nession-shell-space-2)] bg-destructive/10 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-destructive', chromeSansRole('body'))}
        >
          <span className="min-w-0 flex-1">{error}</span>
          <Tooltip>
            <TooltipTrigger
              render={
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="size-[length:var(--nession-control-sm)]"
                  aria-label="Dismiss error"
                  onClick={() => onDismiss()}
                />
              }
            >
              <X className="size-[length:var(--nession-icon-sm)]" />
            </TooltipTrigger>
            <TooltipContent side="bottom">Dismiss</TooltipContent>
          </Tooltip>
        </div>
      ) : null}
      {connectionStatus === 'disconnected' && onRetry ? (
        <div role="status" className="flex shrink-0 items-center justify-center gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-1)] text-muted-foreground">
          <span className={chromeSansRole('secondary')}>Connection unavailable</span>
          <Button type="button" size="sm" variant="ghost" onClick={onRetry}>Retry</Button>
        </div>
      ) : null}
    </>
  );
}

function resolveShellServerUrl(): string {
  return (
    localStorage.getItem('nession_server_url') ||
    deriveServerSocketUrl(window.location.protocol, window.location.host)
  );
}

export function Shell({ connectionStatus, onRetry }: ShellProps) {
  const state = useShellState();
  const { data } = state;
  const experienceOverride = currentExperienceMode();
  const experience = resolveExperienceMode(state.isWide, experienceOverride);
  const sessionDetails = useSessionDetails({
    agents: data.agents,
    staleAgentIds: data.staleAgents,
    clientSessionId: state.clientSessionId,
  });
  const handleSessionCreated = useCallback(
    (sessionId?: string) => {
      data.handleSessionCreated();
      state.selectCreatedSession(sessionId);
    },
    [data, state],
  );
  const { projectShell, projectDialogs } = useProjectShell(state, handleSessionCreated, experience);
  const agentShell = useAgentShell(state);
  const serverUrl = resolveShellServerUrl();

  return (
    <LiveSessionAttentionProvider
      serverScope={state.serverScope}
      connectionStatus={connectionStatus}
      serverUrl={serverUrl}
      authToken={getToken()}
    >
      <div
        data-testid="shell"
        data-sf-design="polish"
        className="shell flex h-dvh flex-col bg-background"
      >
        <ShellNotices
          error={data.error}
          onDismiss={() => data.clearError()}
          connectionStatus={connectionStatus}
          onRetry={onRetry}
        />
        {state.isRestoringDeepLink ? (
          <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-[var(--nession-shell-space-3)]">
            <Loader2 className="size-[length:var(--nession-control-md)] animate-spin text-muted-foreground" />
            <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>Restoring terminal session…</p>
          </div>
        ) : (
          <WorkspaceRegion
            connectionStatus={connectionStatus}
            agents={data.agents}
            filteredSessions={data.filteredSessions}
            sessions={data.sessions}
            serverScope={state.serverScope}
            totalSessionCount={data.sessions.length}
            staleAgents={data.staleAgents}
            selectedId={state.selectedId}
            clientSessionId={state.clientSessionId}
            loadingSessions={data.loadingSessions}
            searchQuery={data.searchQuery}
            setSearchQuery={data.setSearchQuery}
            statusFilter={data.statusFilter}
            setStatusFilter={data.setStatusFilter}
            sortField={data.sortField}
            sortDirection={data.sortDirection}
            toggleSort={data.toggleSort}
            isSearchActive={data.isSearchActive}
            selectedSession={state.selectedSession}
            selectedAgent={state.selectedAgent}
            domain={state.domain}
            surface={state.surface}
            tool={state.tool}
            fileOps={state.fileOps}
            onCreate={() => data.setShowCreateModal(true)}
            onRefresh={() => { void data.refreshSessions(); }}
            refreshingSessions={data.refreshingSessions}
            refreshingAgents={data.refreshingAgents}
            onRefreshAgents={() => { void data.refreshAgents(); }}
            onSelect={state.handleSelect}
            onOpenWorktreeSession={state.handleOpenWorktreeSession}
            onConfigure={state.openAttachSettings}
            onKill={(s) => data.setSessionToKill(s)}
            onViewSessionDetails={(session) => sessionDetails.show(session, false)}
            onEditSessionDetails={(session) => sessionDetails.show(session, true)}
            onSurfaceChange={state.setSurface}
            onToolChange={state.setTool}
            isWide={state.isWide}
            experienceOverride={experienceOverride}
            showList={state.showList}
            showDetail={state.showDetail}
            onBackToSessions={state.openList}
            onCloseDrawer={state.openDetail}
            projectShell={projectShell}
            agentShell={agentShell}
          />
        )}
      </div>
      <SessionDetailsDialog
        session={sessionDetails.target?.session ?? null}
        state={sessionDetails.domain}
        editing={sessionDetails.target?.editing ?? false}
        onClose={sessionDetails.close}
      />
      <ShellDialogs
        experience={experience}
        showCreateModal={data.showCreateModal}
        setShowCreateModal={data.setShowCreateModal}
        agents={data.agents}
        handleSessionCreated={handleSessionCreated}
        sessionToKill={data.sessionToKill}
        setSessionToKill={data.setSessionToKill}
        onKilled={state.onKilled}
        attachDialogSession={state.attachDialogSession}
        attachDialogIntent={state.attachDialogIntent}
        onAttachConfirm={state.confirmAttach}
        onConfigureConfirm={state.saveAttachSettings}
        onAttachClose={state.cancelAttach}
      />
      {projectDialogs}
    </LiveSessionAttentionProvider>
  );
}
