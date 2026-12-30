import { Copy, Crosshair, FolderOpen } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { PathCandidateHints, ReferenceViewProps } from '@/product/terminal/reference';

export interface FilesMatchData {
  readonly rawPath: string;
  readonly normalizedPath: string;
  readonly line?: number;
  readonly column?: number;
  readonly isAbsolute: boolean;
  readonly isHomePath: boolean;
  readonly diffPrefix?: 'a' | 'b';
  readonly resolvedPath?: string;
}

export interface FilesResolvedData {
  readonly status: 'ready' | 'unavailable';
  readonly reason?: string;
  readonly resolvedPath?: string;
  readonly name?: string;
  readonly size?: number;
  readonly line?: number;
  readonly column?: number;
  readonly snippet?: string;
}

function isFilesMatchData(value: unknown): value is FilesMatchData {
  return Boolean(value && typeof value === 'object' && 'normalizedPath' in value);
}

function isFilesResolvedData(value: unknown): value is FilesResolvedData {
  return Boolean(value && typeof value === 'object' && 'status' in value);
}

function displayNameOf(path: string): string {
  const slash = path.lastIndexOf('/');
  return slash >= 0 ? path.slice(slash + 1) : path;
}

function pathContextLabel(payload: FilesMatchData | null): string {
  if (payload?.isHomePath) { return 'Home path'; }
  if (payload?.isAbsolute) { return 'Absolute path'; }
  return 'Current CWD (best effort)';
}

function formatLocation(line: number | undefined, column: number | undefined): string {
  if (line === undefined) { return ''; }
  return column !== undefined ? ` · Line ${line}, Col ${column}` : ` · Line ${line}`;
}

export function FilesReferenceView({
  match,
  occurrence,
  loading,
  error,
  data,
  actions,
}: ReferenceViewProps<unknown>) {
  const payload = isFilesMatchData(match.data) ? match.data : null;
  const resolved = isFilesResolvedData(data) ? data : null;
  const occHints = occurrence?.hints as Partial<PathCandidateHints> | undefined;
  const line = occHints?.line ?? payload?.line;
  const column = occHints?.column ?? payload?.column;
  const displayPath = resolved?.resolvedPath ?? payload?.normalizedPath ?? '';
  const name = resolved?.name ?? displayNameOf(displayPath);
  const canOpen = resolved?.status === 'ready' && Boolean(resolved.resolvedPath) && !loading;
  const failure = error ?? (resolved?.status === 'unavailable' ? resolved.reason : null);

  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-3)]" data-testid="reference-view-files">
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
          <span className={cn('truncate text-foreground', chromeSansRole('primary'))}>
            {name || 'File'}
          </span>
          <span className={cn('shrink-0 text-muted-foreground', chromeSansRole('metadata'))}>
            {pathContextLabel(payload)}
          </span>
        </div>
        <p className={cn('break-all text-muted-foreground', chromeMonoRole('secondary'))}>
          {displayPath}
          {formatLocation(line, column)}
        </p>
      </div>

      {failure ? (
        <p
          role="alert"
          data-testid="reference-files-error"
          className={cn(
            'rounded-[var(--nession-radius-control)] border border-border bg-muted px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-foreground',
            chromeSansRole('secondary'),
          )}
        >
          {failure || 'File is unavailable in this source.'}
        </p>
      ) : null}

      {resolved?.status === 'ready' && resolved.snippet !== undefined ? (
        <pre
          data-testid="reference-files-snippet"
          className={cn(
            'overflow-auto rounded-[var(--nession-radius-control)] border border-border bg-muted p-[var(--nession-shell-space-2)] whitespace-pre-wrap break-all text-foreground',
            chromeMonoRole('secondary'),
          )}
        >
          {resolved.snippet || '(empty file)'}
        </pre>
      ) : null}

      <div className="flex flex-wrap gap-[var(--nession-shell-space-2)]">
        <Button
          type="button"
          size="sm"
          disabled={!canOpen}
          data-testid="reference-files-open"
          onClick={() => {
            if (!resolved?.resolvedPath) { return; }
            actions.openWorkspace({
              capabilityId: 'files',
              resourceId: resolved.resolvedPath,
              resolved: true,
              ...(line !== undefined ? { line } : {}),
              ...(column !== undefined ? { column } : {}),
            });
          }}
        >
          <FolderOpen className="size-[length:var(--nession-icon-sm)]" />
          Open in Files
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={!occurrence?.locatable}
          onClick={() => {
            actions.locateOccurrence(occurrence);
          }}
        >
          <Crosshair className="size-[length:var(--nession-icon-sm)]" />
          Locate
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={!displayPath}
          onClick={() => {
            void actions.copy(displayPath);
          }}
        >
          <Copy className="size-[length:var(--nession-icon-sm)]" />
          Copy path
        </Button>
      </div>
    </div>
  );
}
