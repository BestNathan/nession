import { Copy, Crosshair, FileText, Folder, FolderOpen } from 'lucide-react';
import type { DirectoryPreviewEntry, EntryKind, ResolutionSource } from '@nession/file-linkify';
import { Button } from '@/components/ui/button';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import type { PathCandidateHints, ReferenceHostActions, ReferenceOccurrence, ReferenceViewProps } from '@/product/terminal/reference';

export interface FilesMatchData {
  readonly rawPath: string;
  readonly normalizedPath: string;
  readonly entryKind?: EntryKind;
  readonly isDirectoryHint?: boolean;
  readonly line?: number;
  readonly column?: number;
  readonly isAbsolute: boolean;
  readonly isHomePath: boolean;
  readonly diffPrefix?: 'a' | 'b';
  readonly resolvedPath?: string;
  readonly fullPath?: string;
  readonly resolutionSource?: ResolutionSource;
  readonly childCount?: number;
  readonly previewEntries?: readonly DirectoryPreviewEntry[];
}

export interface FilesResolvedData {
  readonly status: 'ready' | 'unavailable';
  readonly entryKind?: EntryKind;
  readonly reason?: string;
  readonly resolvedPath?: string;
  readonly fullPath?: string;
  readonly name?: string;
  readonly size?: number;
  readonly line?: number;
  readonly column?: number;
  readonly snippet?: string;
  readonly childCount?: number;
  readonly previewEntries?: readonly DirectoryPreviewEntry[];
  readonly resolutionSource?: ResolutionSource;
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

function sourceContextLabel(
  payload: FilesMatchData | null,
  resolutionSource: ResolutionSource | undefined,
): string {
  if (resolutionSource === 'home' || payload?.isHomePath) { return 'Home path'; }
  if (resolutionSource === 'absolute' || payload?.isAbsolute) { return 'Absolute path'; }
  if (resolutionSource === 'worktree') { return 'Worktree root'; }
  if (resolutionSource === 'workspace') { return 'Workspace root'; }
  if (resolutionSource === 'git-diff') { return 'Git diff'; }
  if (resolutionSource === 'package') { return 'Package relative'; }
  return 'Relative to CWD';
}

function formatLocation(line: number | undefined, column: number | undefined): string {
  if (line === undefined) { return ''; }
  return column !== undefined ? ` · Line ${line}, Col ${column}` : ` · Line ${line}`;
}

function EntryIcon({ kind }: { kind: EntryKind }) {
  return kind === 'directory' ? (
    <Folder aria-hidden="true" className="size-[length:var(--nession-icon-sm)] shrink-0 text-muted-foreground" />
  ) : (
    <FileText aria-hidden="true" className="size-[length:var(--nession-icon-sm)] shrink-0 text-muted-foreground" />
  );
}

function DirectoryPreview({
  childCount,
  entries,
}: {
  childCount: number | undefined;
  entries: readonly DirectoryPreviewEntry[] | undefined;
}) {
  const list = entries ?? [];
  const countLabel =
    childCount === undefined
      ? 'Directory'
      : childCount === 1
        ? '1 item'
        : `${childCount} items`;

  return (
    <div
      data-testid="reference-files-dir-preview"
      className="flex flex-col gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-control)] border border-border bg-muted p-[var(--nession-shell-space-2)]"
    >
      <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
        {countLabel}
      </p>
      {list.length > 0 ? (
        <ul className="flex flex-col gap-[var(--nession-shell-space-1)]">
          {list.map((entry) => (
            <li key={`${entry.isDir ? 'd' : 'f'}:${entry.name}`} className="flex items-center gap-[var(--nession-shell-space-1)]">
              <EntryIcon kind={entry.isDir ? 'directory' : 'file'} />
              <span className={cn('truncate text-foreground', chromeMonoRole('secondary'))}>
                {entry.name}
              </span>
            </li>
          ))}
        </ul>
      ) : (
        <p className={cn('text-muted-foreground', chromeMonoRole('secondary'))}>
          (empty directory)
        </p>
      )}
    </div>
  );
}

function FilesReferenceActions({
  entryKind,
  canOpen,
  resolvedPath,
  displayPath,
  line,
  column,
  occurrence,
  actions,
}: {
  entryKind: EntryKind;
  canOpen: boolean;
  resolvedPath: string | undefined;
  displayPath: string;
  line: number | undefined;
  column: number | undefined;
  occurrence: ReferenceOccurrence | undefined;
  actions: ReferenceHostActions;
}) {
  return (
    <div className="flex flex-wrap gap-[var(--nession-shell-space-2)]">
      <Button
        type="button"
        size="sm"
        disabled={!canOpen}
        data-testid="reference-files-open"
        onClick={() => {
          if (resolvedPath === undefined) { return; }
          actions.openWorkspace({
            capabilityId: 'files',
            resourceId: resolvedPath,
            entryKind,
            resolved: true,
            ...(line !== undefined ? { line } : {}),
            ...(column !== undefined ? { column } : {}),
          });
        }}
      >
        <FolderOpen className="size-[length:var(--nession-icon-sm)]" />
        {entryKind === 'directory' ? 'Open folder' : 'Open file'}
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
  );
}

function resolveEntryKind(payload: FilesMatchData | null, resolved: FilesResolvedData | null): EntryKind {
  return resolved?.entryKind ?? payload?.entryKind ?? (payload?.isDirectoryHint ? 'directory' : 'file');
}

function resolveDisplayLocation(
  entryKind: EntryKind,
  payload: FilesMatchData | null,
  occurrence: ReferenceOccurrence | undefined,
): { line: number | undefined; column: number | undefined } {
  if (entryKind !== 'file') {
    return { line: undefined, column: undefined };
  }
  const occHints = occurrence?.hints as Partial<PathCandidateHints> | undefined;
  return {
    line: occHints?.line ?? payload?.line,
    column: occHints?.column ?? payload?.column,
  };
}

function deriveFilesViewModel(props: ReferenceViewProps<unknown>) {
  const payload = isFilesMatchData(props.match.data) ? props.match.data : null;
  const resolved = isFilesResolvedData(props.data) ? props.data : null;
  const entryKind = resolveEntryKind(payload, resolved);
  const { line, column } = resolveDisplayLocation(entryKind, payload, props.occurrence);
  const displayPath = resolved?.resolvedPath ?? payload?.resolvedPath ?? payload?.normalizedPath ?? '';
  const kindLabel = entryKind === 'directory' ? 'Directory' : 'File';
  const name = resolved?.name ?? displayNameOf(displayPath);
  return {
    resolved,
    entryKind,
    line,
    column,
    displayPath,
    name: name || kindLabel,
    canOpen: resolved?.status === 'ready' && resolved.resolvedPath !== undefined && !props.loading,
    failure: props.error ?? (resolved?.status === 'unavailable' ? resolved.reason : null),
    contextLabel: `${kindLabel} · ${sourceContextLabel(payload, resolved?.resolutionSource ?? payload?.resolutionSource)}`,
    childCount: resolved?.childCount ?? payload?.childCount,
    previewEntries: resolved?.previewEntries ?? payload?.previewEntries,
  };
}

export function FilesReferenceView(props: ReferenceViewProps<unknown>) {
  const vm = deriveFilesViewModel(props);
  return (
    <div
      className="flex flex-col gap-[var(--nession-shell-space-3)]"
      data-testid="reference-view-files"
      data-entry-kind={vm.entryKind}
    >
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <div className="flex items-center justify-between gap-[var(--nession-shell-space-2)]">
          <div className="flex min-w-0 items-center gap-[var(--nession-shell-space-1)]">
            <EntryIcon kind={vm.entryKind} />
            <span className={cn('truncate text-foreground', chromeSansRole('primary'))}>
              {vm.name}
            </span>
          </div>
          <span className={cn('shrink-0 text-muted-foreground', chromeSansRole('metadata'))}>
            {vm.contextLabel}
          </span>
        </div>
        <p className={cn('break-all text-muted-foreground', chromeMonoRole('secondary'))}>
          {vm.displayPath || '/'}
          {formatLocation(vm.line, vm.column)}
        </p>
      </div>

      {vm.failure ? (
        <p
          role="alert"
          data-testid="reference-files-error"
          className={cn(
            'rounded-[var(--nession-radius-control)] border border-border bg-muted px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-foreground',
            chromeSansRole('secondary'),
          )}
        >
          {vm.failure || 'File is unavailable in this source.'}
        </p>
      ) : null}

      {vm.entryKind === 'directory' && vm.resolved?.status === 'ready' ? (
        <DirectoryPreview childCount={vm.childCount} entries={vm.previewEntries} />
      ) : vm.resolved?.status === 'ready' && vm.resolved.snippet !== undefined ? (
        <pre
          data-testid="reference-files-snippet"
          className={cn(
            'overflow-auto rounded-[var(--nession-radius-control)] border border-border bg-muted p-[var(--nession-shell-space-2)] whitespace-pre-wrap break-all text-foreground',
            chromeMonoRole('secondary'),
          )}
        >
          {vm.resolved.snippet || '(empty file)'}
        </pre>
      ) : null}

      <FilesReferenceActions
        entryKind={vm.entryKind}
        canOpen={vm.canOpen}
        resolvedPath={vm.resolved?.resolvedPath}
        displayPath={vm.displayPath}
        line={vm.line}
        column={vm.column}
        occurrence={props.occurrence}
        actions={props.actions}
      />
    </div>
  );
}
