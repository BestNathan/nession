import { Check, ChevronUp, Folder, Loader2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { breadcrumbsOf, childPath, parentOf } from '@/product/project/model/directoryPath';
import {
  DIRECTORY_BROWSE_LIMIT,
  type BrowseState,
} from '@/product/project/hooks/useDirectoryDiscovery';
import type { FileEntry } from '@/generated/protocol/core/server-agent-directory-list/v1';

function BrowseResults({
  index,
  stacked,
  state,
  onLoad,
}: {
  index: number;
  stacked: boolean;
  state: BrowseState;
  onLoad: (path: string) => void;
}) {
  if (state.loading) {
    return (
      <p
        className={cn(
          'flex items-center gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-muted-foreground',
          chromeSansRole('caption'),
        )}
      >
        <Loader2 className="size-[var(--nession-shell-space-3)] animate-spin" aria-hidden />
        Listing directories…
      </p>
    );
  }
  if (state.error) {
    return (
      <p
        data-testid={`project-location-browse-error-${index}`}
        className={cn(
          'px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-destructive',
          chromeSansRole('caption'),
        )}
      >
        {state.error}
      </p>
    );
  }
  if (state.entries.length === 0) {
    return (
      <p
        className={cn(
          'px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-muted-foreground',
          chromeSansRole('caption'),
        )}
      >
        No subdirectories.
      </p>
    );
  }
  return (
    <ul className="flex flex-col">
      {state.entries.map((entry: FileEntry, entryIndex: number) => (
        <li key={entry.full_path || entry.name}>
          <button
            type="button"
            data-testid={`project-location-browse-entry-${index}-${entryIndex}`}
            onClick={() => onLoad(childPath(state.path, entry))}
            className={cn(
              'flex w-full items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] px-[var(--nession-shell-space-2)] text-left hover:bg-accent/60',
              stacked
                ? 'min-h-[length:var(--nession-control-md)]'
                : 'min-h-[length:var(--nession-control-sm)]',
              chromeSansRole('body'),
            )}
          >
            <Folder
              className="size-[var(--nession-shell-space-4)] shrink-0 text-muted-foreground"
              aria-hidden
            />
            <span className="min-w-0 break-all">{entry.name}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}

/**
 * One explicit level-by-level browser, inline in the form body.
 *
 * It is not a nested dialog: the Web dialog keeps a single scroll owner and the
 * App page keeps one Back owner. Cancel leaves the declaration untouched; only
 * "Use this directory" writes the canonical path the Agent returned.
 */
export function DirectoryBrowserPanel({
  index,
  stacked,
  state,
  onLoad,
  onClose,
  onUse,
}: {
  index: number;
  stacked: boolean;
  state: BrowseState;
  onLoad: (path: string) => void;
  onClose: () => void;
  onUse: () => void;
}) {
  const parent = state.path ? parentOf(state.path) : null;
  const breadcrumbs = breadcrumbsOf(state.path);

  return (
    <div
      data-testid={`project-location-browser-${index}`}
      className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-border bg-muted/30 p-[var(--nession-shell-space-2)]"
    >
      <div className="flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-1)]">
        {parent ? (
          <Button
            type="button"
            variant="ghost"
            size="sm"
            data-testid={`project-location-browse-up-${index}`}
            onClick={() => onLoad(parent)}
            disabled={state.loading}
            className={stacked ? 'min-h-[length:var(--nession-control-md)]' : undefined}
          >
            <ChevronUp className="size-[var(--nession-shell-space-4)]" aria-hidden />
            Up
          </Button>
        ) : null}
        <nav
          aria-label="Directory path"
          className={cn(
            'flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-1)]',
            chromeSansRole('caption'),
          )}
        >
          {breadcrumbs.map((crumb, crumbIndex) => (
            <span
              key={`${crumb.path}-${crumbIndex}`}
              className="flex min-w-0 items-center gap-[var(--nession-shell-space-1)]"
            >
              {crumbIndex > 0 ? <span aria-hidden>/</span> : null}
              <button
                type="button"
                data-testid={`project-location-browse-crumb-${index}-${crumbIndex}`}
                onClick={() => onLoad(crumb.path)}
                disabled={state.loading}
                className="max-w-[calc(var(--nession-shell-space-4)*12)] truncate rounded-[var(--nession-radius-control)] px-[var(--nession-shell-space-1)] text-foreground underline-offset-2 hover:underline focus-visible:outline-2 focus-visible:outline-ring"
              >
                {crumb.label}
              </button>
            </span>
          ))}
        </nav>
      </div>

      <div className="max-h-[calc(var(--nession-row-md)*5)] min-w-0 overflow-y-auto">
        <BrowseResults index={index} stacked={stacked} state={state} onLoad={onLoad} />
        {state.truncated ? (
          <p
            data-testid={`project-location-browse-truncated-${index}`}
            className={cn(
              'px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-muted-foreground',
              chromeSansRole('caption'),
            )}
          >
            Listing stopped at {DIRECTORY_BROWSE_LIMIT} directories. Enter the path directly to
            reach a directory below this point.
          </p>
        ) : null}
      </div>

      <div className="flex items-center justify-end gap-[var(--nession-shell-space-2)]">
        <Button
          type="button"
          variant="ghost"
          size="sm"
          data-testid={`project-location-browse-cancel-${index}`}
          onClick={onClose}
          className={stacked ? 'min-h-[length:var(--nession-control-md)]' : undefined}
        >
          Cancel
        </Button>
        <Button
          type="button"
          variant="outline"
          size="sm"
          data-testid={`project-location-browse-use-${index}`}
          onClick={onUse}
          disabled={state.loading || Boolean(state.error) || !state.path}
          className={stacked ? 'min-h-[length:var(--nession-control-md)]' : undefined}
        >
          <Check className="size-[var(--nession-shell-space-4)]" aria-hidden />
          Use this directory
        </Button>
      </div>
    </div>
  );
}
