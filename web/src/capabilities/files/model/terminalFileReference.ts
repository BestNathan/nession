import type { FileEntry, FileOps } from '../types';

export interface TerminalFileTarget {
  /** Source-canonical path: workspace-relative inside the source root, absolute outside it. */
  path: string;
  name: string;
  size: number;
  line?: number;
  column?: number;
}

export type TerminalFileResolution =
  | { ok: true; target: TerminalFileTarget }
  | { ok: false; reason: string };

/**
 * Normalize `.` and `..` segments without changing absolute vs relative meaning.
 * Leading `/` stays absolute on the active FileOps source; unresolvable leading
 * `..` segments stay intact so the join against Session CWD resolves them (#3187/#3414).
 */
export function normalizeTerminalSourcePath(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed === '') {
    return '';
  }
  const absolute = trimmed.startsWith('/');
  const segments = trimmed.split('/');
  const normalized: string[] = [];
  for (const segment of segments) {
    if (segment === '' || segment === '.') {
      continue;
    }
    if (segment === '..') {
      if (normalized.length > 0 && normalized[normalized.length - 1] !== '..') {
        normalized.pop();
      } else if (!absolute) {
        normalized.push('..');
      }
      continue;
    }
    normalized.push(segment);
  }
  if (absolute) {
    return '/' + normalized.join('/');
  }
  return normalized.join('/');
}

/**
 * Join a terminal-relative reference onto the Session's current source CWD.
 *
 * `''` is the source-relative root and `'/'` is the host filesystem's root;
 * they are different sources, not two spellings of one (#3414).
 */
export function joinTerminalFileReference(cwd: string, path: string): string {
  const reference = normalizeTerminalSourcePath(path);
  if (reference.startsWith('/')) {
    return reference;
  }
  const base = normalizeTerminalSourcePath(cwd);
  if (base === '') {
    return reference;
  }
  return normalizeTerminalSourcePath(`${base}/${reference}`);
}

/** Source directory containing `path` (`''` at a relative source root, `/` at filesystem root). */
export function sourceParentDirectory(path: string): string {
  const slash = path.lastIndexOf('/');
  if (slash < 0) {
    return '';
  }
  if (slash === 0) {
    return '/';
  }
  return path.slice(0, slash);
}

function missingReason(path: string): string {
  return `Could not open ${path} — the file may have been moved or deleted.`;
}

function isNotFound(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error);
  return /not_found|no such file|does not exist/i.test(message);
}

/**
 * Resolve one Terminal file reference against the active Session's bound FileOps source.
 *
 * Canonical owner shared by Files Reference View (#4877) and Files Workspace handoff (#3187/#3414).
 */
export async function resolveTerminalFileReference(
  fileOps: FileOps,
  sessionId: string,
  reference: { path: string; line?: number; column?: number; resolved?: boolean },
): Promise<TerminalFileResolution> {
  const normalized = normalizeTerminalSourcePath(reference.path);
  if (normalized === '' || normalized === '/' || normalized.endsWith('/')) {
    return { ok: false, reason: missingReason(reference.path) };
  }

  let candidate: string;
  try {
    if (normalized.startsWith('/') || reference.resolved === true) {
      candidate = normalized;
    } else {
      const { path: cwd } = await fileOps.getCwd(sessionId);
      candidate = joinTerminalFileReference(cwd, normalized);
    }
  } catch {
    return {
      ok: false,
      reason: 'Could not determine the Session’s working directory — Files may be unavailable.',
    };
  }

  const parent = sourceParentDirectory(candidate);
  let entries: FileEntry[];
  try {
    ({ entries } = await fileOps.listDir(parent));
  } catch (error) {
    if (isNotFound(error)) {
      return { ok: false, reason: missingReason(candidate) };
    }
    return {
      ok: false,
      reason: 'Could not read the file’s directory — the Files source may be unavailable.',
    };
  }

  const exact = entries.filter(
    (entry) => entry.path === candidate || entry.full_path === candidate,
  );
  let matches = exact;
  if (matches.length === 0 && candidate.startsWith('/')) {
    const name = candidate.slice(candidate.lastIndexOf('/') + 1);
    matches = entries.filter((entry) => entry.name === name);
  }
  if (matches.length === 0) {
    return { ok: false, reason: missingReason(candidate) };
  }
  if (matches.length > 1) {
    return {
      ok: false,
      reason: `Could not open ${candidate} — the reference is ambiguous in this source.`,
    };
  }
  const entry = matches[0]!;
  if (entry.is_dir) {
    return {
      ok: false,
      reason: `Could not open ${candidate} — it is a directory, not a file.`,
    };
  }
  return {
    ok: true,
    target: {
      path: entry.path,
      name: entry.name,
      size: entry.size,
      line: reference.line,
      column: reference.column,
    },
  };
}
