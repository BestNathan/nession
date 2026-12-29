import type { RefObject } from 'react';
import { ChevronRight, CircleAlert } from 'lucide-react';
import { cn } from '@/shared/lib/utils';
import { formatRelativeTime } from '@/shared/lib/format';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { useSessionMetadata } from '@/product/session/hooks/useSessionMetadata';
import { metadataDisplayTitle } from '@/product/session/model/sessionMetadata';
import {
  ATTENTION_REASON_LABELS,
  SESSION_STATUS_FACET_OPTIONS,
  type NeedsAttentionQueueItem,
} from '@/product/session/model/sessionAttention';
import type { Session } from '@/types';

function AttentionQueueRow({
  item,
  selected,
  experience,
  onSelect,
  onSelectAttention,
}: {
  item: NeedsAttentionQueueItem;
  selected: boolean;
  experience: 'web' | 'app';
  onSelect: (session: Session) => void;
  onSelectAttention?: (item: NeedsAttentionQueueItem) => void;
}) {
  const entry = useSessionMetadata(item.session.session_id);
  const displayTitle = metadataDisplayTitle(
    entry.metadata,
    item.session.session_name,
  );
  const executionLabel =
    SESSION_STATUS_FACET_OPTIONS.find((opt) => opt.value === item.status.execution)
      ?.label ?? 'Unknown';
  const reasonLabel =
    item.primaryRequest.title ||
    ATTENTION_REASON_LABELS[item.primaryRequest.reason] ||
    'Attention required';
  const offlineSuffix =
    item.status.connectivity === 'offline' ? ' · Offline' : '';
  const ageLabel = formatRelativeTime(
    new Date(item.oldestCreatedAtMs).toISOString(),
  );
  const isApp = experience === 'app';

  return (
    <button
      type="button"
      data-testid="attention-session-row"
      data-attention-session-id={item.session.session_id}
      data-urgent={item.urgent ? 'true' : 'false'}
      data-acknowledged={item.allAcknowledged ? 'true' : 'false'}
      aria-current={selected ? 'true' : undefined}
      onClick={() => (onSelectAttention ? onSelectAttention(item) : onSelect(item.session))}
      className={cn(
        'flex w-full min-w-0 items-start gap-[var(--nession-shell-space-2)] rounded-[var(--nession-shell-session-row-radius)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-left transition-colors',
        isApp
          ? 'min-h-[length:var(--nession-control-md)] py-[var(--nession-shell-space-2)]'
          : 'min-h-[length:var(--nession-control-sm)]',
        selected
          ? 'bg-sidebar-accent text-sidebar-accent-foreground'
          : 'hover:bg-sidebar-accent/60',
      )}
    >
      <span
        aria-hidden="true"
        className="mt-[var(--nession-shell-space-1)] inline-flex size-[length:var(--nession-icon-sm)] shrink-0 items-center justify-center text-warning"
      >
        <CircleAlert className="size-[length:var(--nession-icon-sm)]" />
      </span>
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="flex min-w-0 items-center justify-between gap-[var(--nession-shell-space-1)]">
          <span
            data-testid="attention-session-title"
            className={cn('min-w-0 truncate', chromeSansRole('body'))}
          >
            {displayTitle}
          </span>
          <span
            className={cn(
              'shrink-0 tabular-nums text-muted-foreground',
              chromeSansRole('caption'),
            )}
          >
            {ageLabel}
          </span>
        </span>
        <span
          className={cn(
            'truncate text-muted-foreground',
            chromeSansRole('metadata'),
          )}
        >
          {item.status.providerLabel} · {item.agentLabel} · {executionLabel}
          {offlineSuffix}
        </span>
        <span
          data-testid="attention-session-reason"
          className={cn(
            'truncate',
            item.allAcknowledged ? 'text-muted-foreground' : 'text-warning',
            chromeSansRole('metadata'),
          )}
        >
          {item.urgent ? 'Urgent · ' : ''}
          {reasonLabel}
          {item.requestCount > 1 ? ` · ${item.requestCount} requests` : ''}
        </span>
      </span>
    </button>
  );
}

/**
 * Persistent `Needs attention` queue rendered above the ordinary Session list
 * on both Web and App (#5658 SC-01, SC-02, SC-03, SC-04).
 */
export function NeedsAttentionSection({
  visible,
  items,
  selectedId,
  collapsed,
  onToggleCollapsed,
  stale,
  experience,
  toggleRef,
  onSelect,
  onSelectAttention,
}: {
  visible: boolean;
  items: readonly NeedsAttentionQueueItem[];
  selectedId: string | null;
  collapsed: boolean;
  onToggleCollapsed: () => void;
  stale: boolean;
  experience: 'web' | 'app';
  toggleRef?: RefObject<HTMLButtonElement | null>;
  onSelect: (session: Session) => void;
  onSelectAttention?: (item: NeedsAttentionQueueItem) => void;
}) {
  if (!visible) {
    return null;
  }
  const isApp = experience === 'app';
  const totalRequests = items.reduce((sum, item) => sum + item.requestCount, 0);

  return (
    <section
      data-testid="needs-attention-section"
      aria-label="Needs attention"
      className="flex shrink-0 flex-col border-b pb-[var(--nession-shell-space-1)]"
    >
      <button
        type="button"
        ref={toggleRef}
        data-testid="needs-attention-toggle"
        aria-expanded={!collapsed}
        onClick={() => onToggleCollapsed()}
        className={cn(
          'flex w-full items-center gap-[var(--nession-shell-space-1)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-left text-muted-foreground hover:text-foreground',
          isApp
            ? 'min-h-[length:var(--nession-control-md)]'
            : 'min-h-[length:var(--nession-control-sm)]',
          chromeSansRole('secondary'),
        )}
      >
        <ChevronRight
          aria-hidden="true"
          className={cn(
            'size-[length:var(--nession-icon-sm)] shrink-0 transition-transform',
            !collapsed && 'rotate-90',
          )}
        />
        <span className="min-w-0 flex-1 truncate">Needs attention</span>
        <span
          data-testid="needs-attention-count"
          data-session-count={items.length}
          data-request-count={totalRequests}
          className={cn(
            'shrink-0 tabular-nums',
            items.length > 0 ? 'text-warning' : 'text-muted-foreground',
          )}
        >
          {items.length}
        </span>
      </button>

      {stale && items.length > 0 ? (
        <p
          data-testid="needs-attention-stale"
          role="status"
          className={cn(
            'px-[var(--nession-shell-space-3)] pb-[var(--nession-shell-space-1)] text-warning',
            chromeSansRole('caption'),
          )}
        >
          Connection degraded — showing last known requests
        </p>
      ) : null}

      {!collapsed ? (
        <div
          data-testid="needs-attention-list"
          className="flex max-h-[var(--nession-shell-agents-panel-max-height)] flex-col gap-[var(--nession-shell-space-1)] overflow-y-auto px-[var(--nession-shell-space-1)]"
        >
          {items.length === 0 ? (
            <p
              data-testid="needs-attention-empty"
              className={cn(
                'px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-muted-foreground',
                chromeSansRole('metadata'),
              )}
            >
              No requests need attention
            </p>
          ) : (
            items.map((item) => (
              <AttentionQueueRow
                key={item.session.session_id}
                item={item}
                selected={selectedId === item.session.session_id}
                experience={experience}
                onSelect={onSelect}
                onSelectAttention={onSelectAttention}
              />
            ))
          )}
        </div>
      ) : null}
    </section>
  );
}
