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

const POSIX_HOME_ROOT_RE = /^(\/(?:Users|home)\/[^/]+|\/root)(?:\/|$)/;

function inferPosixHomeRoot(absolutePath: string | undefined): string | null {
  if (!absolutePath || !absolutePath.startsWith('/')) {
    return null;
  }
  const match = POSIX_HOME_ROOT_RE.exec(absolutePath);
  return match ? match[1]! : null;
}

function isStrictlyInsideWorkspace(cwd: string, workspaceRoot: string): boolean {
  const c = normalizeTerminalSourcePath(cwd);
  const ws = normalizeTerminalSourcePath(workspaceRoot);
  if (!c || !ws || c === '/' || ws === '/' || c === ws) {
    return false;
  }
  if (c.startsWith('/') && ws.startsWith('/')) {
    return c.startsWith(`${ws}/`);
  }
  return false;
}

async function lookupCandidate(
  fileOps: FileOps,
  candidate: string,
  line?: number,
  column?: number,
): Promise<{ result: TerminalFileResolution; retryableMissing: boolean }> {
  const parent = sourceParentDirectory(candidate);
  let entries: FileEntry[];
  try {
    ({ entries } = await fileOps.listDir(parent));
  } catch (error) {
    if (isNotFound(error)) {
      return { result: { ok: false, reason: missingReason(candidate) }, retryableMissing: true };
    }
    return {
      result: {
        ok: false,
        reason: 'Could not read the file’s directory — the Files source may be unavailable.',
      },
      retryableMissing: false,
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
    return { result: { ok: false, reason: missingReason(candidate) }, retryableMissing: true };
  }
  if (matches.length > 1) {
    return {
      result: {
        ok: false,
        reason: `Could not open ${candidate} — the reference is ambiguous in this source.`,
      },
      retryableMissing: false,
    };
  }
  const entry = matches[0]!;
  if (entry.is_dir) {
    return {
      result: {
        ok: false,
        reason: `Could not open ${candidate} — it is a directory, not a file.`,
      },
      retryableMissing: false,
    };
  }
  return {
    result: {
      ok: true,
      target: {
        path: entry.path,
        name: entry.name,
        size: entry.size,
        line,
        column,
      },
    },
    retryableMissing: false,
  };
}

/**
 * Resolve a `~/...` path against the Session's bound FileOps source (#5793).
 *
 * Uses an explicit `homeDir` when supplied; otherwise tries the source-relative
 * path first (home-rooted Agent default) and falls back once to an inferred
 * POSIX home root when the bound source is workspace- or filesystem-rooted.
 */
export async function resolveHomeRelativeReference(
  fileOps: FileOps,
  homeRelative: string,
  options: {
    sessionId?: string;
    line?: number;
    column?: number;
    homeDir?: string;
  } = {},
): Promise<TerminalFileResolution> {
  const clean = homeRelative.replace(/^\/+/, '');
  if (!clean || clean.endsWith('/')) {
    return { ok: false, reason: `Could not open ~/${clean} — the file may have been moved or deleted.` };
  }
  const { sessionId, line, column, homeDir } = options;
  if (homeDir && homeDir.startsWith('/')) {
    const absTarget = normalizeTerminalSourcePath(`${homeDir.replace(/\/+$/, '')}/${clean}`);
    const resolved = await lookupCandidate(fileOps, absTarget, line, column);
    return resolved.result;
  }

  const direct = await lookupCandidate(fileOps, clean, line, column);
  if (direct.result.ok) {
    const foundParent = await fileOps.listDir(sourceParentDirectory(clean)).catch(() => null);
    const matched = foundParent?.entries.find(
      (entry) => entry.path === clean || entry.full_path === clean,
    );
    const inferred = inferPosixHomeRoot(matched?.full_path);
    const expectedAbs = inferred ? `${inferred}/${clean}` : null;
    if (!inferred || !expectedAbs || matched?.full_path === expectedAbs) {
      return direct.result;
    }
    const homeAttempt = await lookupCandidate(fileOps, expectedAbs, line, column);
    return homeAttempt.result.ok ? homeAttempt.result : direct.result;
  }

  if (!direct.retryableMissing) {
    return direct.result;
  }

  // Infer POSIX home directory from Session CWD or source root listing.
  let inferredHome: string | null = null;
  if (sessionId) {
    const cwd = await fileOps.getCwd(sessionId).then((r) => r.path).catch(() => '');
    inferredHome = inferPosixHomeRoot(cwd);
  }
  if (!inferredHome) {
    const rootListing = await fileOps.listDir('').catch(() => null);
    inferredHome = inferPosixHomeRoot(rootListing?.entries[0]?.full_path);
  }
  if (inferredHome) {
    const absTarget = normalizeTerminalSourcePath(`${inferredHome}/${clean}`);
    const retry = await lookupCandidate(fileOps, absTarget, line, column);
    if (retry.result.ok) {
      return retry.result;
    }
  }
  return { ok: false, reason: `Could not open ~/${clean} — the file may have been moved or deleted.` };
}

async function tryFallbackResolution(
  fileOps: FileOps,
  cwd: string,
  normalized: string,
  reference: {
    line?: number;
    column?: number;
    diffPrefix?: 'a' | 'b';
    workspaceRoot?: string;
  },
): Promise<TerminalFileResolution | null> {
  const hasDiffPrefix =
    reference.diffPrefix !== undefined ||
    normalized.startsWith('a/') ||
    normalized.startsWith('b/');
  const stripped = hasDiffPrefix ? normalizeTerminalSourcePath(normalized.slice(2)) : '';
  const validStripped = Boolean(stripped && stripped !== '/' && !stripped.endsWith('/'));

  if (validStripped) {
    const diffCandidate = joinTerminalFileReference(cwd, stripped);
    const diffRetry = await lookupCandidate(fileOps, diffCandidate, reference.line, reference.column);
    if (diffRetry.result.ok || !diffRetry.retryableMissing) {
      return diffRetry.result;
    }
  }

  if (!reference.workspaceRoot || !isStrictlyInsideWorkspace(cwd, reference.workspaceRoot)) {
    return null;
  }
  const wsCandidate = joinTerminalFileReference(reference.workspaceRoot, normalized);
  const wsRetry = await lookupCandidate(fileOps, wsCandidate, reference.line, reference.column);
  if (wsRetry.result.ok || !wsRetry.retryableMissing) {
    return wsRetry.result;
  }
  if (!validStripped) {
    return null;
  }
  const wsDiffCandidate = joinTerminalFileReference(reference.workspaceRoot, stripped);
  const wsDiffRetry = await lookupCandidate(fileOps, wsDiffCandidate, reference.line, reference.column);
  return wsDiffRetry.result.ok ? wsDiffRetry.result : null;
}

/**
 * Resolve one Terminal file reference against the active Session's bound FileOps source.
 *
 * Canonical owner shared by Files Reference View (#4877/#5793) and Files
 * Workspace handoff (#3187/#3414).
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
  },
): Promise<TerminalFileResolution> {
  const normalized = normalizeTerminalSourcePath(reference.path);
  if (normalized === '' || normalized === '/' || normalized.endsWith('/')) {
    return { ok: false, reason: missingReason(reference.path) };
  }

  let cwd = '';
  let candidate: string;
  const isAbsoluteOrResolved = normalized.startsWith('/') || reference.resolved === true;
  try {
    if (isAbsoluteOrResolved) {
      candidate = normalized;
    } else {
      ({ path: cwd } = await fileOps.getCwd(sessionId));
      candidate = joinTerminalFileReference(cwd, normalized);
    }
  } catch {
    return {
      ok: false,
      reason: 'Could not determine the Session’s working directory — Files may be unavailable.',
    };
  }

  const primary = await lookupCandidate(fileOps, candidate, reference.line, reference.column);
  if (primary.result.ok || !primary.retryableMissing || isAbsoluteOrResolved) {
    return primary.result;
  }

  const fallback = await tryFallbackResolution(fileOps, cwd, normalized, reference);
  return fallback ?? primary.result;
}
