import { useCallback, useState } from 'react';
import { CircleAlert } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { formatRelativeTime } from '@/shared/lib/format';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { useSessionAttention } from '@/product/session/hooks/sessionAttentionState';
import {
  ATTENTION_REASON_LABELS,
  sortAttentionRequestsForSession,
} from '@/product/session/model/sessionAttention';
import type { Agent, Session } from '@/types';

type OpenAttentionRequest = NonNullable<
  ReturnType<typeof sortAttentionRequestsForSession>[number]
>;

function AttentionRequestRow({
  req,
  isAcked,
  isDismissing,
  isApp,
  onOpenPermission,
  onAcknowledge,
  onDismiss,
}: {
  req: OpenAttentionRequest;
  isAcked: boolean;
  isDismissing: boolean;
  isApp: boolean;
  onOpenPermission?: (request: OpenAttentionRequest) => void;
  onAcknowledge: (request: OpenAttentionRequest) => void;
  onDismiss: (request: OpenAttentionRequest) => void;
}) {
  const reasonLabel = ATTENTION_REASON_LABELS[req.reason] ?? 'Attention required';
  const ageLabel = formatRelativeTime(new Date(req.created_at_ms).toISOString());
  const buttonHeight = isApp
    ? 'min-h-[length:var(--nession-control-md)]'
    : 'h-[length:var(--nession-control-sm)]';

  return (
    <div
      data-testid="session-attention-request"
      data-attention-ref={req.attention_ref}
      className="flex items-start justify-between gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border bg-background px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)]"
    >
      <div className="flex min-w-0 flex-1 flex-col">
        <span className={cn('truncate', chromeSansRole('secondary'))}>
          {req.severity === 'urgent' ? 'Urgent · ' : ''}
          {req.title || reasonLabel}
        </span>
        <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
          {reasonLabel} · {ageLabel} ·{' '}
          {isAcked ? 'Acknowledged · still pending' : 'Pending'}
        </span>
        {req.summary ? (
          <p className={cn('mt-[var(--nession-shell-space-1)] text-muted-foreground', chromeSansRole('metadata'))}>
            {req.summary}
          </p>
        ) : null}
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-[var(--nession-shell-space-1)]">
        {onOpenPermission && req.reason === 'approval' ? (
          <Button
            type="button"
            variant="default"
            size="sm"
            data-testid={`attention-review-${req.attention_ref}`}
            onClick={() => onOpenPermission(req)}
            className={cn('shrink-0', buttonHeight, chromeSansRole('metadata'))}
          >
            Review
          </Button>
        ) : null}
        <Button
          type="button"
          variant="outline"
          size="sm"
          data-testid={`attention-ack-${req.attention_ref}`}
          disabled={isAcked}
          onClick={() => onAcknowledge(req)}
          className={cn('shrink-0', buttonHeight, chromeSansRole('metadata'))}
        >
          {isAcked ? 'Acknowledged' : 'Acknowledge'}
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          data-testid={`attention-dismiss-${req.attention_ref}`}
          disabled={isDismissing}
          onClick={() => onDismiss(req)}
          className={cn(
            'shrink-0 text-muted-foreground hover:text-foreground',
            buttonHeight,
            chromeSansRole('metadata'),
          )}
        >
          {isDismissing ? 'Dismissing…' : 'Dismiss'}
        </Button>
      </div>
    </div>
  );
}

/**
 * Non-blocking contextual strip rendered above the mounted Terminal when the
 * focused Session incarnation has open attention requests (#5658 SC-03, SC-04, #5830).
 *
 * Viewing or clicking `Acknowledge` marks read state only and never resolves
 * the request. Clicking `Dismiss` issues a fenced `dismiss` action
 * (`resolution_reason = "user_dismissed"`) that removes the request once
 * confirmed by the Server, distinct from authoritative source confirmation.
 */
export function SessionAttentionBanner({
  session,
  agent,
  experience = 'web',
  onOpenPermission,
}: {
  session: Session | null;
  agent: Agent | undefined;
  experience?: 'web' | 'app';
  onOpenPermission?: (request: OpenAttentionRequest) => void;
}) {
  const {
    openAttentionBySession,
    acknowledgedRefs,
    streamStale,
    acknowledgeRequest,
    dismissRequest,
  } = useSessionAttention();
  const [dismissingKeys, setDismissingKeys] = useState<Set<string>>(() => new Set());

  const handleDismiss = useCallback(
    async (target: OpenAttentionRequest) => {
      const refKey = `${target.instance_id}:${target.attention_ref}`;
      setDismissingKeys((prev) => {
        const next = new Set(prev);
        next.add(refKey);
        return next;
      });
      try {
        await dismissRequest(target);
      } finally {
        setDismissingKeys((prev) => {
          if (!prev.has(refKey)) {
            return prev;
          }
          const next = new Set(prev);
          next.delete(refKey);
          return next;
        });
      }
    },
    [dismissRequest],
  );

  if (!session) {
    return null;
  }

  const rawRequests = openAttentionBySession.get(session.session_id) ?? [];
  const openRequests = sortAttentionRequestsForSession(
    rawRequests.filter(
      (req) =>
        (req.status === 'pending' || req.status === 'acknowledged') &&
        (!session.instance_id || req.instance_id === session.instance_id),
    ),
  );

  if (openRequests.length === 0) {
    return null;
  }

  const sourceUnavailable = streamStale || agent?.status !== 'online';
  const isApp = experience === 'app';

  return (
    <section
      data-testid="session-attention-context"
      aria-label="Open attention requests"
      className="flex shrink-0 flex-col gap-[var(--nession-shell-space-2)] border-b bg-muted/40 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]"
    >
      <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex min-w-0 items-center gap-[var(--nession-shell-space-1)]">
          <CircleAlert
            aria-hidden="true"
            className="size-[length:var(--nession-icon-sm)] shrink-0 text-warning"
          />
          <span className={cn('truncate', chromeSansRole('secondary'))}>
            Needs attention ({openRequests.length})
          </span>
        </div>
        {sourceUnavailable ? (
          <span
            data-testid="session-attention-source-unavailable"
            className={cn('shrink-0 text-warning', chromeSansRole('caption'))}
          >
            Source unavailable. Request retained.
          </span>
        ) : null}
      </div>

      <div className="flex max-h-[var(--nession-shell-agents-panel-max-height)] flex-col gap-[var(--nession-shell-space-1)] overflow-y-auto">
        {openRequests.map((req) => {
          const refKey = `${req.instance_id}:${req.attention_ref}`;
          return (
            <AttentionRequestRow
              key={refKey}
              req={req}
              isAcked={
                req.status === 'acknowledged' || acknowledgedRefs.has(refKey)
              }
              isDismissing={dismissingKeys.has(refKey)}
              isApp={isApp}
              onOpenPermission={onOpenPermission}
              onAcknowledge={(target) => {
                void acknowledgeRequest(target);
              }}
              onDismiss={(target) => {
                void handleDismiss(target);
              }}
            />
          );
        })}
      </div>
    </section>
  );
}
