import { useMemo } from 'react';
import type { AgyConversationsResponse } from '@/generated/protocol/agy/conversations/v1';
import type { AgyMessagesResponse } from '@/generated/protocol/agy/messages/v1';
import type { AgyTranscriptsResponse } from '@/generated/protocol/agy/transcripts/v1';
import type { AgyTranscriptRecordsResponse } from '@/generated/protocol/agy/transcript-records/v1';
import type { AgyArtifactsResponse } from '@/generated/protocol/agy/artifacts/v1';
import type { AgyArtifactReadResponse } from '@/generated/protocol/agy/artifact-read/v1';
import { ConversationMessage, UnknownActivity } from '@/shared/ai-conversation';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { mapAgyMessagesToConversationItems } from '../conversation/adapter';

export function AgyConversationsTab({
  conversations,
  selectedConvId,
  onSelect,
}: {
  conversations: AgyConversationsResponse | null;
  selectedConvId: string | null;
  onSelect: (id: string) => void;
}) {
  if (!conversations?.items.length) {
    return (
      <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
        {conversations?.state === 'unavailable'
          ? 'AGY CLI is unavailable or unobservable in this Session.'
          : 'No native AGY conversations discovered for this Session.'}
      </p>
    );
  }
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
      {conversations.items.map((item) => (
        <div
          key={item.conversation_id}
          className="rounded-[var(--nession-radius-surface)] border border-border p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-2)]"
        >
          <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
            <span className={cn('truncate', chromeSansRole('metadata'))}>
              {item.title || '(untitled)'}
            </span>
            <div className="flex items-center gap-[var(--nession-shell-space-2)]">
              {item.native_status && <Badge variant="outline">{item.native_status}</Badge>}
              {!item.id_complete && <Badge variant="destructive">truncated id</Badge>}
            </div>
          </div>
          <div className={cn('text-muted-foreground break-all', chromeMonoRole('code'))}>
            {item.conversation_id}
          </div>
          <div>
            <Button
              type="button"
              size="sm"
              variant={selectedConvId === item.conversation_id ? 'secondary' : 'outline'}
              disabled={!item.id_complete}
              onClick={() => onSelect(item.conversation_id)}
            >
              {selectedConvId === item.conversation_id ? 'Selected' : 'Inspect'}
            </Button>
          </div>
        </div>
      ))}
    </div>
  );
}

export function AgyMessagesTab({
  messages,
  selectedConvId,
  onReload,
}: {
  messages: AgyMessagesResponse | null;
  selectedConvId: string | null;
  onReload: (conversationId: string) => void;
}) {
  const items = useMemo(
    () => (messages?.items ? mapAgyMessagesToConversationItems(messages.items) : []),
    [messages],
  );

  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
      {messages?.reload_required && selectedConvId && (
        <div
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] flex items-center justify-between gap-[var(--nession-shell-space-2)]',
            chromeSansRole('caption'),
          )}
        >
          <span>Transcript changed (stale cursor). Reload a coherent snapshot.</span>
          <Button type="button" size="sm" variant="secondary" onClick={() => onReload(selectedConvId)}>
            Reload
          </Button>
        </div>
      )}
      {messages?.source_transcript && (
        <div className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          Source: <code>{messages.source_transcript.kind}</code> · completeness:{' '}
          <code>{messages.completeness}</code>
        </div>
      )}
      {items.length > 0 ? (
        <div className="flex flex-col gap-[var(--nession-shell-space-3)]">
          {items.map((item) =>
            item.kind === 'message' ? (
              <ConversationMessage key={item.id} item={item} label="Antigravity CLI" />
            ) : item.kind === 'unknown' ? (
              <UnknownActivity key={item.id} />
            ) : null,
          )}
        </div>
      ) : (
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
          No semantic messages available for the selected conversation.
        </p>
      )}
    </div>
  );
}

export function AgyRawTab({
  transcripts,
  selectedResourceId,
  rawPage,
  expandedChunks,
  onSelectResource,
  onReload,
  onLoadChunk,
}: {
  transcripts: AgyTranscriptsResponse | null;
  selectedResourceId: string | null;
  rawPage: AgyTranscriptRecordsResponse | null;
  expandedChunks: Record<string, string>;
  onSelectResource: (id: string) => void;
  onReload: (id: string) => void;
  onLoadChunk: (recordRef: string) => void;
}) {
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
      {transcripts && transcripts.items.length > 0 && (
        <div className="flex flex-wrap gap-[var(--nession-shell-space-2)]">
          {transcripts.items.map((tr) => (
            <Button
              key={tr.resource_id}
              type="button"
              size="sm"
              variant={selectedResourceId === tr.resource_id ? 'secondary' : 'outline'}
              onClick={() => onSelectResource(tr.resource_id)}
            >
              {tr.kind} ({String(tr.size_bytes)} B · {tr.completeness})
            </Button>
          ))}
        </div>
      )}
      {rawPage?.reload_required && selectedResourceId && (
        <div
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] flex items-center justify-between gap-[var(--nession-shell-space-2)]',
            chromeSansRole('caption'),
          )}
        >
          <span>Raw transcript cursor is stale.</span>
          <Button type="button" size="sm" variant="secondary" onClick={() => onReload(selectedResourceId)}>
            Reload
          </Button>
        </div>
      )}
      {rawPage?.records.map((rec) => (
        <div
          key={rec.record_ref}
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-border p-[var(--nession-shell-space-3)] flex flex-col gap-[var(--nession-shell-space-2)]',
            chromeSansRole('caption'),
          )}
        >
          <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
            <span className={cn('text-muted-foreground', chromeMonoRole('code'))}>
              offset {String(rec.offset)} · {String(rec.size_bytes)} B
            </span>
            <div className="flex gap-[var(--nession-shell-space-1)]">
              {rec.oversized && <Badge variant="secondary">oversized</Badge>}
              {rec.parse_diagnostic && <Badge variant="destructive">malformed</Badge>}
            </div>
          </div>
          {rec.raw && (
            <pre
              className={cn(
                'rounded-[var(--nession-radius-control)] bg-muted p-[var(--nession-shell-space-2)] whitespace-pre-wrap break-all',
                chromeMonoRole('code'),
              )}
            >
              {rec.raw}
            </pre>
          )}
          {rec.oversized &&
            (expandedChunks[rec.record_ref] ? (
              <pre
                className={cn(
                  'rounded-[var(--nession-radius-control)] bg-muted p-[var(--nession-shell-space-2)] whitespace-pre-wrap break-all',
                  chromeMonoRole('code'),
                )}
              >
                {expandedChunks[rec.record_ref]}
              </pre>
            ) : (
              <div>
                <Button type="button" size="sm" variant="outline" onClick={() => onLoadChunk(rec.record_ref)}>
                  Load bounded chunk
                </Button>
              </div>
            ))}
          {rec.parse_diagnostic && <p className="text-destructive">{rec.parse_diagnostic}</p>}
        </div>
      ))}
    </div>
  );
}

export function AgyArtifactsTab({
  artifacts,
  artifactPreview,
  onReadArtifact,
}: {
  artifacts: AgyArtifactsResponse | null;
  artifactPreview: AgyArtifactReadResponse | null;
  onReadArtifact: (artifactId: string) => void;
}) {
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
      {artifacts?.items.length ? (
        artifacts.items.map((art) => (
          <div
            key={art.artifact_id}
            className={cn(
              'rounded-[var(--nession-radius-surface)] border border-border p-[var(--nession-shell-space-3)] flex items-center justify-between gap-[var(--nession-shell-space-2)]',
              chromeSansRole('caption'),
            )}
          >
            <div className="min-w-0">
              <div className={cn('truncate', chromeSansRole('metadata'))}>{art.display_name}</div>
              <div className="text-muted-foreground">
                {art.content_kind} · {String(art.size_bytes)} B
              </div>
            </div>
            <Button type="button" size="sm" variant="outline" onClick={() => onReadArtifact(art.artifact_id)}>
              Preview
            </Button>
          </div>
        ))
      ) : (
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
          No bounded artifacts found for this conversation.
        </p>
      )}
      {artifactPreview?.text_chunk && (
        <pre
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-border bg-muted p-[var(--nession-shell-space-3)] whitespace-pre-wrap break-all',
            chromeMonoRole('code'),
          )}
        >
          {artifactPreview.text_chunk}
        </pre>
      )}
    </div>
  );
}
