import {
  joinPosixPath,
  normalizePosixPath,
  parentPosixDir,
  resolveFileLink,
  type DirectoryPreviewEntry,
  type EntryKind,
  type FileSystemProbe,
  type ResolutionSource,
  type ResolveFileLinkResult,
} from '@nession/file-linkify';
import type { FileOps } from '../types';

export interface TerminalFileTarget {
  readonly entryKind: EntryKind;
  /** Source-canonical path: workspace-relative inside the source root, absolute outside it. */
  path: string;
  fullPath?: string;
  name: string;
  size: number;
  line?: number;
  column?: number;
  childCount?: number;
  previewEntries?: readonly DirectoryPreviewEntry[];
  resolutionSource?: ResolutionSource;
}

export type TerminalFileResolution =
  | { ok: true; target: TerminalFileTarget }
  | { ok: false; reason: string };

/**
 * Normalize `.` and `..` segments without changing absolute vs relative meaning.
 * Delegates to `@nession/file-linkify` (#5828).
 */
export function normalizeTerminalSourcePath(raw: string): string {
  return normalizePosixPath(raw);
}

/**
 * Join a terminal-relative reference onto the Session's current source CWD.
 * Preserves `''` vs `'/'` distinction (#3414) via `@nession/file-linkify`.
 */
export function joinTerminalFileReference(cwd: string, path: string): string {
  return joinPosixPath(cwd, path);
}

/** Source directory containing `path` (`''` at relative root, `/` at filesystem root). */
export function sourceParentDirectory(path: string): string {
  return parentPosixDir(path);
}

function toProbe(
  fileOps: FileOps,
  options: {
    fsRoot?: string;
    homeDir?: string;
    workspaceRoot?: string;
    worktreeRoot?: string;
  } = {},
): FileSystemProbe {
  return {
    listDir: (dir: string) => fileOps.listDir(dir),
    getCwd: (sessionId: string) => fileOps.getCwd(sessionId),
    ...(options.fsRoot ? { fsRoot: options.fsRoot } : {}),
    ...(options.homeDir ? { homeDir: options.homeDir } : {}),
    ...(options.workspaceRoot ? { workspaceRoot: options.workspaceRoot } : {}),
    ...(options.worktreeRoot ? { worktreeRoot: options.worktreeRoot } : {}),
  };
}

function mapResult(res: ResolveFileLinkResult): TerminalFileResolution {
  if (!res.ok) {
    return { ok: false, reason: res.reason };
  }
  const t = res.target;
  return {
    ok: true,
    target: {
      entryKind: t.entryKind,
      path: t.path,
      fullPath: t.fullPath,
      name: t.name,
      size: t.size,
      ...(t.line !== undefined ? { line: t.line } : {}),
      ...(t.column !== undefined ? { column: t.column } : {}),
      ...(t.childCount !== undefined ? { childCount: t.childCount } : {}),
      ...(t.previewEntries !== undefined ? { previewEntries: t.previewEntries } : {}),
      resolutionSource: t.resolutionSource,
    },
  };
}

/**
 * Resolve a `~/...` path against the Session's bound FileOps source (#5793/#5828).
 */
export async function resolveHomeRelativeReference(
  fileOps: FileOps,
  homeRelative: string,
  options: {
    sessionId?: string;
    line?: number;
    column?: number;
    homeDir?: string;
    fsRoot?: string;
    isDirectoryHint?: boolean;
    allowDirectory?: boolean;
  } = {},
): Promise<TerminalFileResolution> {
  const clean = homeRelative.replace(/^\/+/, '');
  const res = await resolveFileLink(toProbe(fileOps, { homeDir: options.homeDir, fsRoot: options.fsRoot }), {
    path: clean ? `~/${clean}` : '~/',
    sessionId: options.sessionId,
    line: options.line,
    column: options.column,
    homeDir: options.homeDir,
    fsRoot: options.fsRoot,
    isHomePath: true,
    isDirectoryHint: options.isDirectoryHint,
    allowDirectory: options.allowDirectory ?? true,
  });
  return mapResult(res);
}

/**
 * Resolve one Terminal file or directory reference against the active Session's
 * bound FileOps source via `@nession/file-linkify` (#3187/#3414/#5793/#5828).
 */
export async function resolveTerminalFileReference(
  fileOps: FileOps,
  sessionId: string,
  reference: {
    path: string;
    line?: number;
    column?: number;
    resolved?: boolean;
    diffPrefix?: 'a' | 'b';
    workspaceRoot?: string;
    worktreeRoot?: string;
    homeDir?: string;
    fsRoot?: string;
    isDirectoryHint?: boolean;
    allowDirectory?: boolean;
  },
): Promise<TerminalFileResolution> {
  const probe = toProbe(fileOps, {
    fsRoot: reference.fsRoot,
    homeDir: reference.homeDir,
    workspaceRoot: reference.workspaceRoot,
    worktreeRoot: reference.worktreeRoot,
  });
  const res = await resolveFileLink(probe, {
    path: reference.path,
    sessionId,
    line: reference.line,
    column: reference.column,
    resolved: reference.resolved,
    diffPrefix: reference.diffPrefix,
    workspaceRoot: reference.workspaceRoot,
    worktreeRoot: reference.worktreeRoot,
    homeDir: reference.homeDir,
    fsRoot: reference.fsRoot,
    isDirectoryHint: reference.isDirectoryHint,
    allowDirectory: reference.allowDirectory ?? true,
  });
  return mapResult(res);
}
