import { useState } from 'react';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { WorkspaceBoundedScrollport } from '@/components/ui/workspace-scrollport';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { useAgyAccounts, type AgyAccountsState } from '../hooks/useAgyAccounts';
import { useAgyWorkspace, type AgyWorkspaceState } from '../hooks/useAgyWorkspace';
import { AgyAccountsTab } from './AgyAccountsTab';
import {
  AgyArtifactsTab,
  AgyConversationsTab,
  AgyMessagesTab,
  AgyRawTab,
} from './AgyWorkspaceTabs';

type AgyTab = 'conversations' | 'messages' | 'raw' | 'artifacts' | 'accounts';

const TAB_LABELS: readonly { key: AgyTab; label: string }[] = [
  { key: 'conversations', label: 'Conversations' },
  { key: 'messages', label: 'Messages' },
  { key: 'raw', label: 'Raw Transcripts' },
  { key: 'artifacts', label: 'Artifacts' },
  { key: 'accounts', label: 'Accounts' },
];

function AccountsTabBadge({ accountsState }: { accountsState: AgyAccountsState }) {
  if (accountsState.status === 'ready' && accountsState.authoritativeCount !== null) {
    return (
      <Badge variant="outline" data-testid="agy-accounts-tab-count">
        {accountsState.authoritativeCount}
      </Badge>
    );
  }
  if (accountsState.status === 'loading') {
    return (
      <Badge variant="outline" data-testid="agy-accounts-tab-status" data-status="loading">
        …
      </Badge>
    );
  }
  if (accountsState.stale) {
    return (
      <Badge variant="outline" data-testid="agy-accounts-tab-status" data-status="stale">
        stale
      </Badge>
    );
  }
  if (accountsState.status === 'idle') {
    return null;
  }
  const destructive = accountsState.status === 'denied' || accountsState.status === 'error';
  return (
    <Badge
      variant={destructive ? 'destructive' : 'outline'}
      data-testid="agy-accounts-tab-status"
      data-status={accountsState.status}
    >
      —
    </Badge>
  );
}

function AgySessionTabsBody({
  tab,
  ws,
  onSelectConversation,
}: {
  tab: Exclude<AgyTab, 'accounts'>;
  ws: AgyWorkspaceState;
  onSelectConversation: (id: string) => void;
}) {
  const compat = ws.status?.compatibility;
  const runtime = ws.status?.runtime;
  const binding = ws.status?.binding;

  return (
    <>
      <div
        className={cn(
          'rounded-[var(--nession-radius-surface)] border border-border bg-muted/30 p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-2)]',
          chromeSansRole('caption'),
        )}
      >
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <Badge variant="secondary">
            {compat
              ? `${compat.availability}${compat.version ? ` ${compat.version}` : ''}`
              : 'probing…'}
          </Badge>
          {runtime && (
            <Badge variant="outline">
              {runtime.process_live ? `process live (${runtime.live_process_count})` : 'not running'}
            </Badge>
          )}
          {runtime && <Badge variant="outline">activity: {runtime.activity}</Badge>}
          {binding && <Badge variant="outline">binding: {binding.state}</Badge>}
        </div>
        {compat?.safe_error && <p className="text-destructive">{compat.safe_error}</p>}
        {ws.loadError && <p className="text-destructive">{ws.loadError}</p>}
        <p className="text-muted-foreground">
          Session-scoped read-only view. Authentication and interactive terminal usage stay native
          in your Session.
        </p>
      </div>

      {tab === 'conversations' && (
        <AgyConversationsTab
          conversations={ws.conversations}
          selectedConvId={ws.selectedConvId}
          onSelect={onSelectConversation}
        />
      )}
      {tab === 'messages' && (
        <AgyMessagesTab
          messages={ws.messages}
          selectedConvId={ws.selectedConvId}
          onReload={(id) => ws.reloadConversation(id)}
        />
      )}
      {tab === 'raw' && (
        <AgyRawTab
          transcripts={ws.transcripts}
          selectedResourceId={ws.selectedResourceId}
          rawPage={ws.rawPage}
          expandedChunks={ws.expandedChunks}
          onSelectResource={(id) => ws.setSelectedResourceId(id)}
          onReload={(id) => ws.reloadRawPage(id)}
          onLoadChunk={(ref) => ws.loadChunk(ref)}
        />
      )}
      {tab === 'artifacts' && (
        <AgyArtifactsTab
          artifacts={ws.artifacts}
          artifactPreview={ws.artifactPreview}
          onReadArtifact={(id) => ws.readArtifact(id)}
        />
      )}
    </>
  );
}

/**
 * Capability-local Workspace view for native Antigravity CLI (`agy`) (#4873 P3, #5393).
 *
 * Owns only its content inside the host `WorkspacePanel` (never renders an App
 * header/Back or competing shell chrome). Accounts are Agent-scoped and work
 * without a running AGY process or active Session; native OAuth stays user-owned.
 */
export function AgyWorkspace({ ctx }: { ctx: WorkspaceContext }) {
  const agentId = ctx.agent?.agent_id ?? ctx.session?.agent_id;
  const sessionId = ctx.session?.session_id;
  const agentLabel = ctx.agent?.display_name ?? ctx.agent?.hostname ?? agentId ?? 'Unknown Agent';
  const [tab, setTab] = useState<AgyTab>(sessionId ? 'conversations' : 'accounts');
  const ws = useAgyWorkspace(agentId, sessionId);
  const accountsState = useAgyAccounts(agentId, ctx.agent?.status);

  if (!agentId) {
    return (
      <div
        className={cn(
          'p-[var(--nession-shell-space-4)] text-muted-foreground',
          chromeSansRole('secondary'),
        )}
      >
        Select an Agent or Session to inspect its native Antigravity CLI (agy) context.
      </div>
    );
  }

  const handleSelectTab = (next: AgyTab) => {
    setTab(next);
    if (next === 'accounts') {
      void accountsState.refresh();
    }
  };

  const handleRefresh = () => {
    if (tab === 'accounts') {
      void accountsState.refresh();
    } else {
      ws.reloadOverview();
      void accountsState.refresh();
    }
  };

  const bodyContent =
    tab === 'accounts' ? (
      <AgyAccountsTab
        agentLabel={agentLabel}
        hasSession={Boolean(sessionId)}
        accountsState={accountsState}
      />
    ) : !sessionId ? (
      <div className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
        Select a Session to inspect Session-scoped native Antigravity CLI (agy) conversations,
        transcripts, and artifacts.
      </div>
    ) : (
      <AgySessionTabsBody
        tab={tab}
        ws={ws}
        onSelectConversation={(id) => {
          ws.setSelectedConvId(id);
          setTab('messages');
        }}
      />
    );

  return (
    <div
      data-testid="agy-workspace"
      className="flex flex-1 min-h-0 flex-col bg-background text-foreground"
    >
      <div className="shrink-0 flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)] border-b border-border px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-2)]">
        <div
          className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]"
          role="tablist"
          aria-label="AGY sections"
        >
          {TAB_LABELS.map(({ key, label }) => (
            <Button
              key={key}
              type="button"
              size="sm"
              variant={tab === key ? 'secondary' : 'ghost'}
              role="tab"
              aria-selected={tab === key}
              data-testid={`agy-tab-${key}`}
              onClick={() => handleSelectTab(key)}
            >
              <span>{label}</span>
              {key === 'accounts' && <AccountsTabBadge accountsState={accountsState} />}
            </Button>
          ))}
        </div>
        <Button
          type="button"
          size="sm"
          variant="outline"
          data-testid="agy-workspace-refresh"
          onClick={() => handleRefresh()}
        >
          Refresh
        </Button>
      </div>

      {ctx.experience === 'web' ? (
        <WorkspaceBoundedScrollport className="flex flex-col gap-[var(--nession-shell-space-3)] p-[var(--nession-shell-space-4)]">
          {bodyContent}
        </WorkspaceBoundedScrollport>
      ) : (
        <div className="flex flex-col gap-[var(--nession-shell-space-3)] p-[var(--nession-shell-space-4)]">
          {bodyContent}
        </div>
      )}
    </div>
  );
}
