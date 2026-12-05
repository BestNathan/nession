import { Folder } from 'lucide-react';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { FileEntry } from '@/generated/protocol/core/server-agent-directory-list/v1';

/** Immediate child directories matching the typed name prefix. */
export function DirectorySuggestions({
  id,
  index,
  agentLabel,
  stacked,
  suggestions,
  activeIndex,
  onSelect,
}: {
  id: string;
  index: number;
  agentLabel: string;
  stacked: boolean;
  suggestions: FileEntry[];
  activeIndex: number;
  onSelect: (entry: FileEntry) => void;
}) {
  return (
    <div
      id={id}
      role="listbox"
      aria-label={`Directories on ${agentLabel}`}
      className="absolute inset-x-0 top-full z-20 mt-[var(--nession-shell-space-1)] max-h-[calc(var(--nession-row-md)*6)] overflow-y-auto rounded-[var(--nession-radius-control)] border border-border bg-popover p-[var(--nession-shell-space-1)] shadow-[var(--nession-elevation-floating)]"
    >
      {suggestions.map((entry, suggestionIndex) => (
        <button
          key={entry.full_path || entry.name}
          type="button"
          role="option"
          aria-selected={suggestionIndex === activeIndex}
          data-testid={`project-location-suggestion-${index}-${suggestionIndex}`}
          className={cn(
            'flex w-full items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] px-[var(--nession-shell-space-2)] text-left',
            stacked
              ? 'min-h-[length:var(--nession-control-md)]'
              : 'min-h-[length:var(--nession-control-sm)]',
            suggestionIndex === activeIndex
              ? 'bg-accent text-accent-foreground'
              : 'hover:bg-accent/60',
            chromeSansRole('body'),
          )}
          onMouseDown={(event) => event.preventDefault()}
          onClick={() => onSelect(entry)}
        >
          <Folder
            className="size-[var(--nession-shell-space-4)] shrink-0 text-muted-foreground"
            aria-hidden
          />
          <span className="truncate">{entry.name}</span>
        </button>
      ))}
    </div>
  );
}
