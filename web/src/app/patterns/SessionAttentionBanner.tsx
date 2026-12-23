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

/**
 * Non-blocking contextual strip rendered above the mounted Terminal when the
 * focused Session incarnation has open attention requests (#5658 SC-03, SC-04).
 *
 * Viewing or clicking `Acknowledge` marks read state only and never resolves
 * the request; resolution occurs strictly on authoritative source confirmation
 * or Session termination.
 */
export function SessionAttentionBanner({
  session,
  agent,
  experience = 'web',
}: {
  session: Session | null;
  agent: Agent | undefined;
  experience?: 'web' | 'app';
}) {
  const {
    openAttentionBySession,
    acknowledgedRefs,
    streamStale,
    acknowledgeRequest,
  } = useSessionAttention();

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
          const isAcked =
            req.status === 'acknowledged' ||
            acknowledgedRefs.has(`${req.instance_id}:${req.attention_ref}`);
          const reasonLabel =
            ATTENTION_REASON_LABELS[req.reason] ?? 'Attention required';
          const ageLabel = formatRelativeTime(
            new Date(req.created_at_ms).toISOString(),
          );
          return (
            <div
              key={`${req.instance_id}:${req.attention_ref}`}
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
              <Button
                type="button"
                variant="outline"
                size="sm"
                data-testid={`attention-ack-${req.attention_ref}`}
                disabled={isAcked}
                onClick={() => {
                  void acknowledgeRequest(req);
                }}
                className={cn(
                  'shrink-0',
                  isApp
                    ? 'min-h-[length:var(--nession-control-md)]'
                    : 'h-[length:var(--nession-control-sm)]',
                  chromeSansRole('metadata'),
                )}
              >
                {isAcked ? 'Acknowledged' : 'Acknowledge'}
              </Button>
            </div>
          );
        })}
      </div>
    </section>
  );
}
