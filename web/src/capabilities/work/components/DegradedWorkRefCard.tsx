import { AlertTriangle, ExternalLink, RefreshCw, Unlink } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Badge } from '@/components/ui/badge';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { formatWorkRef, formatWorkRefShortLabel, type WorkRef } from '../model/workRef';
import { WORK_EXTERNAL_LINK_CLASS, WORK_ICON_SM } from './workStyles';

export interface DegradedWorkRefCardProps {
  workRef: WorkRef;
  reasonCode: string;
  reasonMessage: string;
  externalUrl?: string | null;
  bindingId?: string;
  relationState?: string;
  onRetry?: () => void;
  onUnbind?: () => void;
}

/**
 * Pure-reference degraded placeholder (SC-06).
 * Shows canonical WorkRef, structured reason, Retry, external link, and Unbind
 * without stale cached title or body content.
 */
export function DegradedWorkRefCard({
  workRef,
  reasonCode,
  reasonMessage,
  externalUrl,
  relationState,
  onRetry,
  onUnbind,
}: DegradedWorkRefCardProps) {
  return (
    <div
      data-testid="degraded-ref-placeholder"
      data-work-ref={formatWorkRef(workRef)}
      className="rounded-[var(--nession-radius-control)] border border-dashed border-border bg-muted/40 p-[var(--nession-shell-space-4)]"
    >
      <div className="flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
            <AlertTriangle className={cn(WORK_ICON_SM, 'text-destructive')} aria-hidden />
            <span className={cn('truncate text-foreground', chromeSansRole('primary'))}>
              {formatWorkRefShortLabel(workRef)}
            </span>
            <Badge variant="outline">{reasonCode}</Badge>
            {relationState ? <Badge variant="secondary">{relationState}</Badge> : null}
          </div>
          <p className={cn('break-all text-muted-foreground', chromeSansRole('metadata'))}>
            {formatWorkRef(workRef)}
          </p>
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            {reasonMessage}
          </p>
          <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
            Binding is preserved without showing stale cached content.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          {onRetry ? (
            <Button type="button" variant="outline" size="sm" onClick={() => onRetry()}>
              <RefreshCw className={WORK_ICON_SM} aria-hidden />
              Retry
            </Button>
          ) : null}
          {externalUrl ? (
            <a
              href={externalUrl}
              target="_blank"
              rel="noreferrer noopener"
              className={cn(WORK_EXTERNAL_LINK_CLASS, chromeSansRole('caption'))}
            >
              <ExternalLink className={WORK_ICON_SM} aria-hidden />
              Open externally
            </a>
          ) : null}
          {onUnbind ? (
            <Button type="button" variant="ghost" size="sm" onClick={() => onUnbind()}>
              <Unlink className={WORK_ICON_SM} aria-hidden />
              Unbind
            </Button>
          ) : null}
        </div>
      </div>
    </div>
  );
}
