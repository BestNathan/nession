import { GitBranch, Rows3 } from 'lucide-react';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';

export type SessionListView = 'flat' | 'relationship';

/**
 * The optional Session relationship switch (#4729).
 *
 * It belongs to the existing list, never to global navigation: the ordinary
 * view stays flat, and this only changes how the same rows are grouped. It is
 * controlled so each experience keeps the chosen mode for its own lifetime;
 * selection and search state live above it and therefore survive a switch.
 */
export function SessionListViewToggle({
  view,
  onChange,
  compact = false,
}: {
  view: SessionListView;
  onChange: (view: SessionListView) => void;
  /** Icon-only (narrow chrome); the accessible names are unchanged. */
  compact?: boolean;
}) {
  const buttonClass = cn(
    'flex items-center justify-center gap-[var(--nession-shell-space-1)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] transition-colors',
    chromeSansRole('metadata'),
  );
  return (
    <div
      role="group"
      aria-label="Session list grouping"
      data-testid="session-list-view-toggle"
      className="flex items-center overflow-hidden rounded-[var(--nession-radius-control)] border border-border bg-background"
    >
      <button
        type="button"
        aria-pressed={view === 'flat'}
        aria-label="Flat list"
        data-testid="session-list-view-flat"
        className={cn(
          buttonClass,
          view === 'flat' ? 'bg-muted text-foreground' : 'text-muted-foreground hover:text-foreground',
        )}
        onClick={() => onChange('flat')}
      >
        <Rows3 aria-hidden className="size-[length:var(--nession-icon-sm)]" />
        {compact ? null : 'Flat'}
      </button>
      <button
        type="button"
        aria-pressed={view === 'relationship'}
        aria-label="Relationship mode"
        data-testid="session-list-view-relationship"
        className={cn(
          buttonClass,
          view === 'relationship' ? 'bg-muted text-foreground' : 'text-muted-foreground hover:text-foreground',
        )}
        onClick={() => onChange('relationship')}
      >
        <GitBranch aria-hidden className="size-[length:var(--nession-icon-sm)]" />
        {compact ? null : 'Tree'}
      </button>
    </div>
  );
}
