import { ChevronRight, FileText, Folder } from 'lucide-react';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { ReferenceMatch, TerminalReference } from '../types';
import type { TerminalReferenceRegistry } from '../registry';

export interface ReferencePickerProps {
  reference: TerminalReference;
  matches: readonly ReferenceMatch[];
  registry: TerminalReferenceRegistry;
  onSelectMatch: (matchId: string) => void;
}

function entryKindBadge(kind: string): string | null {
  if (kind === 'directory') {
    return 'Directory';
  }
  if (kind === 'file') {
    return 'File';
  }
  return null;
}

/**
 * Nession-owned capability Picker (#4877 SC-04, #5828 SC-06).
 *
 * Lists ALL eligible matching capabilities with zero domain precedence and
 * never auto-skips even when only a single capability matches. Displays
 * distinct File vs Directory icon and badge when applicable.
 */
export function ReferencePicker({
  reference,
  matches,
  registry,
  onSelectMatch,
}: ReferencePickerProps) {
  const kind = reference.target.kind;
  const badge = entryKindBadge(kind);

  return (
    <div
      data-testid="terminal-reference-picker"
      data-entry-kind={kind}
      className="flex flex-col gap-[var(--nession-shell-space-2)]"
    >
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <div
          className={cn(
            'flex items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-border bg-muted px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-foreground',
          )}
        >
          {kind === 'directory' ? (
            <Folder
              aria-hidden="true"
              className="size-[length:var(--nession-icon-sm)] shrink-0 text-muted-foreground"
            />
          ) : kind === 'file' ? (
            <FileText
              aria-hidden="true"
              className="size-[length:var(--nession-icon-sm)] shrink-0 text-muted-foreground"
            />
          ) : null}
          <p className={cn('min-w-0 flex-1 break-all text-foreground', chromeMonoRole('secondary'))}>
            {reference.target.label}
          </p>
          {badge ? (
            <span
              data-testid="terminal-reference-entry-badge"
              className={cn('shrink-0 text-muted-foreground', chromeSansRole('metadata'))}
            >
              {badge}
            </span>
          ) : null}
        </div>
        <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
          {matches.length} {matches.length === 1 ? 'matching capability' : 'matching capabilities'}
        </p>
      </div>
      <div role="list" className="flex flex-col gap-[var(--nession-shell-space-1)]">
        {matches.map((match) => {
          const contribution = registry.getContribution(match.capabilityId);
          const label = contribution?.label ?? match.capabilityId;
          const desc = match.summary ?? contribution?.description ?? match.title;
          return (
            <button
              key={match.id}
              type="button"
              role="listitem"
              data-testid={`terminal-reference-option-${match.capabilityId}`}
              className={cn(
                'flex w-full items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-left',
                'transition-colors hover:bg-accent focus-visible:outline-solid focus-visible:outline-[length:var(--nession-focus-ring-width)] focus-visible:outline-ring',
              )}
              onClick={() => onSelectMatch(match.id)}
            >
              <span className="flex min-w-0 flex-1 flex-col">
                <span className={cn('truncate text-foreground', chromeSansRole('primary'))}>
                  {label}
                </span>
                <span className={cn('truncate text-muted-foreground', chromeSansRole('metadata'))}>
                  {desc}
                </span>
              </span>
              <ChevronRight className="size-[length:var(--nession-icon-sm)] shrink-0 text-muted-foreground" />
            </button>
          );
        })}
      </div>
    </div>
  );
}
