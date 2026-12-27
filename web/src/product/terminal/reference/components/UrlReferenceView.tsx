import { Copy, ExternalLink } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import { isAllowedExternalUrl, type ReferenceViewProps } from '../types';

export interface UrlMatchData {
  readonly url: string;
  readonly protocol: 'http:' | 'https:';
  readonly hostname: string;
  readonly sourceKind: 'url' | 'osc8';
  readonly label: string;
}

function isUrlMatchData(value: unknown): value is UrlMatchData {
  return Boolean(
    value && typeof value === 'object' && 'url' in value && typeof (value as UrlMatchData).url === 'string',
  );
}

export function UrlReferenceView({ match, actions }: ReferenceViewProps<unknown>) {
  const payload = isUrlMatchData(match.data) ? match.data : null;
  const url = payload?.url ?? '';
  const allowed = isAllowedExternalUrl(url);
  const labelDiffers = payload?.sourceKind === 'osc8' && payload.label !== url;

  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-3)]" data-testid="reference-view-url">
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <span className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
          {payload?.sourceKind === 'osc8' ? 'Terminal hyperlink (OSC 8)' : 'External URL'} · {payload?.protocol.replace(':', '').toUpperCase() ?? 'LINK'}
        </span>
        <p className={cn('break-all text-foreground', chromeSansRole('primary'))}>
          {payload?.hostname || 'Invalid URL'}
        </p>
        <p className={cn('break-all rounded-[var(--nession-radius-control)] border border-border bg-muted px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-foreground', chromeMonoRole('secondary'))}>
          {url || 'Unavailable'}
        </p>
        {labelDiffers ? (
          <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
            Displayed label: <span className="text-foreground">{payload.label}</span>
          </p>
        ) : null}
        {!allowed ? (
          <p className={cn('text-destructive', chromeSansRole('metadata'))}>
            Blocked: only http and https destinations are allowed.
          </p>
        ) : null}
      </div>
      <div className="flex flex-wrap gap-[var(--nession-shell-space-2)]">
        <Button
          type="button"
          size="sm"
          disabled={!allowed}
          data-testid="reference-url-open"
          onClick={() => actions.openExternalUrl(url)}
        >
          <ExternalLink className="size-[length:var(--nession-icon-sm)]" />
          Open link
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={!url}
          onClick={() => {
            void actions.copy(url);
          }}
        >
          <Copy className="size-[length:var(--nession-icon-sm)]" />
          Copy URL
        </Button>
      </div>
    </div>
  );
}
