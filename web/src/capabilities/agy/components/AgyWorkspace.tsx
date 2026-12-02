import { useState } from 'react';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { useAgyWorkspace } from '../hooks/useAgyWorkspace';
import {
  AgyArtifactsTab,
  AgyConversationsTab,
  AgyMessagesTab,
  AgyRawTab,
} from './AgyWorkspaceTabs';

type AgyTab = 'conversations' | 'messages' | 'raw' | 'artifacts';

const TAB_LABELS: readonly { key: AgyTab; label: string }[] = [
  { key: 'conversations', label: 'Conversations' },
  { key: 'messages', label: 'Messages' },
  { key: 'raw', label: 'Raw Transcripts' },
  { key: 'artifacts', label: 'Artifacts' },
];

/**
 * Capability-local Workspace view for native Antigravity CLI (`agy`) (#4873 P3).
 *
 * Owns only its content inside the host `WorkspacePanel` (never renders an App
 * header/Back or competing shell chrome). Zero login, OAuth, credential status,
 * or Profile management controls.
 */
export function AgyWorkspace({ ctx }: { ctx: WorkspaceContext }) {
  const agentId = ctx.agent?.agent_id ?? ctx.session?.agent_id;
  const sessionId = ctx.session?.session_id;
  const [tab, setTab] = useState<AgyTab>('conversations');
  const ws = useAgyWorkspace(agentId, sessionId);

  if (!agentId || !sessionId) {
    return (
      <div className={cn('p-[var(--nession-shell-space-4)] text-muted-foreground', chromeSansRole('secondary'))}>
        Select a Session to inspect its native Antigravity CLI (agy) context.
      </div>
    );
  }

  const compat = ws.status?.compatibility;
  const runtime = ws.status?.runtime;
  const binding = ws.status?.binding;

  return (
    <div className="flex flex-1 min-h-0 flex-col bg-background text-foreground">
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)] border-b border-border px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-2)]">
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
              onClick={() => setTab(key)}
            >
              {label}
            </Button>
          ))}
        </div>
        <Button type="button" size="sm" variant="outline" onClick={() => ws.reloadOverview()}>
          Refresh
        </Button>
      </div>

      <div className="flex flex-col gap-[var(--nession-shell-space-3)] p-[var(--nession-shell-space-4)]">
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
            Session-scoped read-only view. Authentication and interactive terminal usage stay native in your Session.
          </p>
        </div>

        {tab === 'conversations' && (
          <AgyConversationsTab
            conversations={ws.conversations}
            selectedConvId={ws.selectedConvId}
            onSelect={(id) => {
              ws.setSelectedConvId(id);
              setTab('messages');
            }}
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
      </div>
    </div>
  );
}
