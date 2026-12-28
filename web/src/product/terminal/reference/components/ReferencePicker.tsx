import { ChevronRight } from 'lucide-react';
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

/**
 * Nession-owned capability Picker (#4877 SC-04).
 *
 * Lists ALL eligible matching capabilities with zero domain precedence and
 * never auto-skips even when only a single capability matches.
 */
export function ReferencePicker({
  reference,
  matches,
  registry,
  onSelectMatch,
}: ReferencePickerProps) {
  return (
    <div
      data-testid="terminal-reference-picker"
      className="flex flex-col gap-[var(--nession-shell-space-2)]"
    >
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <p
          className={cn(
            'break-all rounded-[var(--nession-radius-control)] border border-border bg-muted px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-foreground',
            chromeMonoRole('secondary'),
          )}
        >
          {reference.target.label}
        </p>
        <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
          {matches.length} {matches.length === 1 ? 'matching capability' : 'matching capabilities'}
        </p>
      </div>
      <div role="list" className="flex flex-col gap-[var(--nession-shell-space-1)]">
        {matches.map((match) => {
          const contribution = registry.getContribution(match.capabilityId);
          const label = contribution?.label ?? match.capabilityId;
          const desc = contribution?.description ?? match.summary ?? match.title;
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
