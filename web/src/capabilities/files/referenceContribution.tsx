import type {
  PathCandidateHints,
  ReferenceContext,
  ReferenceDiscovery,
  ReferenceMatch,
  ReferenceOccurrence,
  ReferenceScope,
  TerminalReferenceContribution,
  VerificationResult,
} from '@/product/terminal/reference';
import type { FileEntry, FileOps } from './types';
import {
  resolveHomeRelativeReference,
  resolveTerminalFileReference,
  type TerminalFileResolution,
} from './model/terminalFileReference';
import {
  FilesReferenceView,
  type FilesMatchData,
  type FilesResolvedData,
} from './components/FilesReferenceView';

export type { FilesResolvedData };

const PREVIEW_BYTE_LIMIT = 2048;
const DIR_CACHE_TTL_MS = 10_000;
const DIR_NEG_CACHE_TTL_MS = 5_000;
const CWD_CACHE_TTL_MS = 2_000;
const MAX_DIR_CACHE_ENTRIES = 256;

interface CachedDirEntry {
  readonly ok: boolean;
  readonly value?: { entries: FileEntry[] };
  readonly error?: unknown;
  readonly expiresAt: number;
}

interface CachedValue<T> {
  readonly value: T;
  readonly expiresAt: number;
}

function isNotFoundError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error);
  return /not_found|no such file|does not exist/i.test(message);
}

class FilesVerificationCache {
  private scopeKey = '';
  private contextRevision = -1;
  private readonly dirCache = new Map<string, CachedDirEntry>();
  private readonly dirInflight = new Map<string, Promise<{ entries: FileEntry[] }>>();
  private readonly cwdCache = new Map<string, CachedValue<{ path: string }>>();
  private readonly cwdInflight = new Map<string, Promise<{ path: string }>>();
  private fsRoot: string | undefined;

  private ensureScope(scope: ReferenceScope): void {
    const key = [
      scope.sessionId,
      scope.instanceId,
      scope.agentId,
      scope.sourceId ?? '',
      scope.sandboxId ?? '',
      scope.repoKey ?? '',
    ].join('|');
    if (key !== this.scopeKey || scope.contextRevision !== this.contextRevision) {
      this.clear();
      this.scopeKey = key;
      this.contextRevision = scope.contextRevision;
    }
  }

  clear(): void {
    this.dirCache.clear();
    this.dirInflight.clear();
    this.cwdCache.clear();
    this.cwdInflight.clear();
    this.fsRoot = undefined;
  }

  getFsRoot(scope: ReferenceScope): string | undefined {
    this.ensureScope(scope);
    return this.fsRoot;
  }

  wrap(fileOps: FileOps, scope: ReferenceScope): FileOps {
    this.ensureScope(scope);
    return {
      ...fileOps,
      listDir: (dir: string) => this.cachedListDir(fileOps, dir),
      getCwd: (sessionId: string) => this.cachedGetCwd(fileOps, sessionId),
    };
  }

  private pruneDirCache(): void {
    if (this.dirCache.size <= MAX_DIR_CACHE_ENTRIES) {
      return;
    }
    const oldest = this.dirCache.keys().next().value;
    if (oldest !== undefined) {
      this.dirCache.delete(oldest);
    }
  }

  private captureFsRoot(dir: string, entries: readonly FileEntry[]): void {
    if (dir !== '' || this.fsRoot) {
      return;
    }
    for (const entry of entries) {
      if (entry.full_path.startsWith('/') && !entry.path.startsWith('/') && entry.path.length > 0) {
        const suffix = `/${entry.path}`;
        if (entry.full_path.endsWith(suffix)) {
          this.fsRoot = entry.full_path.slice(0, entry.full_path.length - suffix.length) || '/';
          return;
        }
      }
    }
  }

  private cachedListDir(fileOps: FileOps, dir: string): Promise<{ entries: FileEntry[] }> {
    const now = Date.now();
    const cached = this.dirCache.get(dir);
    if (cached && cached.expiresAt > now) {
      return cached.ok ? Promise.resolve(cached.value!) : Promise.reject(cached.error);
    }
    if (cached) {
      this.dirCache.delete(dir);
    }
    const existing = this.dirInflight.get(dir);
    if (existing) {
      return existing;
    }
    const promise = fileOps.listDir(dir).then(
      (result) => {
        this.dirInflight.delete(dir);
        this.captureFsRoot(dir, result.entries);
        this.dirCache.set(dir, {
          ok: true,
          value: result,
          expiresAt: Date.now() + DIR_CACHE_TTL_MS,
        });
        this.pruneDirCache();
        return result;
      },
      (error: unknown) => {
        this.dirInflight.delete(dir);
        if (isNotFoundError(error)) {
          this.dirCache.set(dir, {
            ok: false,
            error,
            expiresAt: Date.now() + DIR_NEG_CACHE_TTL_MS,
          });
          this.pruneDirCache();
        }
        throw error;
      },
    );
    this.dirInflight.set(dir, promise);
    return promise;
  }

  private cachedGetCwd(fileOps: FileOps, sessionId: string): Promise<{ path: string }> {
    const now = Date.now();
    const cached = this.cwdCache.get(sessionId);
    if (cached && cached.expiresAt > now) {
      return Promise.resolve(cached.value);
    }
    if (cached) {
      this.cwdCache.delete(sessionId);
    }
    const existing = this.cwdInflight.get(sessionId);
    if (existing) {
      return existing;
    }
    const promise = fileOps.getCwd(sessionId).then(
      (result) => {
        this.cwdInflight.delete(sessionId);
        this.cwdCache.set(sessionId, { value: result, expiresAt: Date.now() + CWD_CACHE_TTL_MS });
        return result;
      },
      (error: unknown) => {
        this.cwdInflight.delete(sessionId);
        throw error;
      },
    );
    this.cwdInflight.set(sessionId, promise);
    return promise;
  }
}

const verificationCache = new FilesVerificationCache();

/** Clear the per-scope Files verification cache (used by tests and scope resets). */
export function clearFilesVerificationCache(): void {
  verificationCache.clear();
}

function isFilesMatchData(value: unknown): value is FilesMatchData {
  return Boolean(value && typeof value === 'object' && 'normalizedPath' in value);
}

function fileOpsFrom(context: ReferenceContext): FileOps | null {
  const candidate = context.services?.fileOps;
  if (candidate && typeof candidate === 'object' && 'listDir' in candidate && 'getCwd' in candidate) {
    return candidate as FileOps;
  }
  return null;
}

function optionalStringService(context: ReferenceContext, key: string): string | undefined {
  const value = context.services?.[key];
  return typeof value === 'string' && value.length > 0 ? value : undefined;
}

function displayNameOf(path: string): string {
  const slash = path.lastIndexOf('/');
  return slash >= 0 ? path.slice(slash + 1) : path;
}

function resolveWithServices(
  fileOps: FileOps,
  data: FilesMatchData,
  context: ReferenceContext,
  override: { line?: number; column?: number; fsRoot?: string } = {},
): Promise<TerminalFileResolution> {
  const workspaceRoot = optionalStringService(context, 'workspaceRoot');
  const worktreeRoot = optionalStringService(context, 'worktreeRoot');
  const homeDir = optionalStringService(context, 'homeDir');
  const line = override.line ?? data.line;
  const column = override.column ?? data.column;

  if (data.isHomePath) {
    return resolveHomeRelativeReference(fileOps, data.normalizedPath.slice(2), {
      sessionId: context.scope.sessionId,
      line,
      column,
      homeDir,
      fsRoot: override.fsRoot,
      isDirectoryHint: data.isDirectoryHint,
      allowDirectory: true,
    });
  }
  return resolveTerminalFileReference(fileOps, context.scope.sessionId, {
    path: data.normalizedPath,
    line,
    column,
    diffPrefix: data.diffPrefix,
    workspaceRoot,
    worktreeRoot,
    homeDir,
    fsRoot: override.fsRoot,
    isDirectoryHint: data.isDirectoryHint,
    allowDirectory: true,
  });
}

function verifiedIdentityOf(
  scope: ReferenceScope,
  data: FilesMatchData,
  target: Extract<TerminalFileResolution, { ok: true }>['target'],
): string {
  const scopePrefix = scope.sourceId ?? scope.agentId;
  // Keep file identity shape compatible with claude-code peer merging for absolute/home files.
  if (target.entryKind === 'file' && (data.isAbsolute || data.isHomePath)) {
    return `${scopePrefix}:${data.normalizedPath}`;
  }
  return `${scopePrefix}:${target.entryKind}:${target.path}`;
}

function buildFilesMatchData(hints: PathCandidateHints): FilesMatchData {
  return {
    rawPath: hints.rawPath,
    normalizedPath: hints.normalizedPath,
    ...(hints.line !== undefined ? { line: hints.line } : {}),
    ...(hints.column !== undefined ? { column: hints.column } : {}),
    isAbsolute: hints.isAbsolute,
    isHomePath: hints.isHomePath,
    ...(hints.isDirectoryHint !== undefined ? { isDirectoryHint: hints.isDirectoryHint } : {}),
    ...(hints.diffPrefix ? { diffPrefix: hints.diffPrefix } : {}),
  };
}

function isImmediatePath(hints: PathCandidateHints): boolean {
  return (
    hints.confidence === 'explicit' ||
    hints.sourceKind === 'file-uri' ||
    hints.sourceKind === 'osc8-file'
  );
}

/**
 * Files capability contribution to Terminal Reference discovery (#4877/#5793/#5828).
 *
 * - Only explicit `file://` URIs and OSC 8 `file://` hyperlinks publish immediately.
 * - All other path candidates — including absolute POSIX/Windows paths such as
 *   `/api/v1/sessions`, `/v2/manifests`, `/mcp`, `/ws` — enter as
 *   `verification: 'pending'` and publish ONLY after cached existence verification
 *   confirms a real file or directory.
 */
export const filesReferenceContribution: TerminalReferenceContribution = {
  capabilityId: 'files',
  label: 'Files',
  description: 'Inspect and open files or directories',
  participates(context: ReferenceContext): boolean {
    return fileOpsFrom(context) !== null;
  },
  match(candidate, context): readonly ReferenceDiscovery[] {
    if (candidate.kind !== 'path') {
      return [];
    }
    const hints = candidate.hints as PathCandidateHints;
    const immediate = isImmediatePath(hints);
    const provisional = !hints.isAbsolute && !hints.isHomePath;
    const identity = !provisional
      ? `${context.scope.sourceId ?? context.scope.agentId}:${hints.normalizedPath}`
      : undefined;
    const data = buildFilesMatchData(hints);
    const targetKind = hints.isDirectoryHint ? 'directory' : 'file';
    return [{
      capabilityId: 'files',
      source: 'candidate',
      target: {
        kind: targetKind,
        ...(identity ? { identity } : {}),
        label: hints.rawPath,
        provisional,
        data,
      },
      span: candidate.span,
      viewId: 'files:preview',
      title: displayNameOf(hints.normalizedPath),
      summary: hints.normalizedPath,
      data,
      verification: immediate ? 'confirmed' : 'pending',
    }];
  },
  async verify(
    discovery: ReferenceDiscovery,
    context: ReferenceContext,
    signal: AbortSignal,
  ): Promise<VerificationResult> {
    const fileOps = fileOpsFrom(context);
    const data = isFilesMatchData(discovery.data) ? discovery.data : null;
    if (!fileOps || !data) {
      return { status: 'unknown' };
    }
    const cachedOps = verificationCache.wrap(fileOps, context.scope);
    const resolution = await resolveWithServices(cachedOps, data, context, {
      fsRoot: verificationCache.getFsRoot(context.scope),
    });
    if (signal.aborted) {
      return { status: 'unknown' };
    }
    if (!resolution.ok) {
      if (/working directory|source may be unavailable/i.test(resolution.reason)) {
        return { status: 'unknown' };
      }
      return { status: 'rejected' };
    }
    const t = resolution.target;
    const enrichedData: FilesMatchData = {
      ...data,
      entryKind: t.entryKind,
      resolvedPath: t.path,
      fullPath: t.fullPath,
      resolutionSource: t.resolutionSource,
      ...(t.childCount !== undefined ? { childCount: t.childCount } : {}),
      ...(t.previewEntries !== undefined ? { previewEntries: t.previewEntries } : {}),
    };
    const identity = verifiedIdentityOf(context.scope, data, t);
    const kindLabel = t.entryKind === 'directory' ? 'Directory' : 'File';
    return {
      status: 'confirmed',
      target: {
        kind: t.entryKind,
        identity,
        label: data.rawPath,
        provisional: false,
        data: enrichedData,
      },
      title: t.name,
      summary: `${kindLabel} · ${t.path}`,
      data: enrichedData,
    };
  },
  views: [{
    id: 'files:preview',
    label: 'Files',
    description: 'Preview file or directory and open in Files',
    async resolve(
      match: ReferenceMatch,
      context: ReferenceContext,
      signal: AbortSignal,
      occurrence?: ReferenceOccurrence,
    ): Promise<FilesResolvedData> {
      const fileOps = fileOpsFrom(context);
      const data = isFilesMatchData(match.data) ? match.data : null;
      if (!fileOps || !data) {
        return { status: 'unavailable', reason: 'No authorized Files source is available for this Session.' };
      }
      const occHints = occurrence?.hints as Partial<PathCandidateHints> | undefined;
      const line = occHints?.line ?? data.line;
      const column = occHints?.column ?? data.column;
      // Directories reuse the cached listDir to avoid extra RPCs when warm.
      const opsForResolve = data.entryKind === 'directory'
        ? verificationCache.wrap(fileOps, context.scope)
        : fileOps;
      const resolution = await resolveWithServices(opsForResolve, data, context, {
        line,
        column,
        fsRoot: verificationCache.getFsRoot(context.scope),
      });
      if (signal.aborted) {
        return { status: 'unavailable', reason: 'Cancelled.' };
      }
      if (!resolution.ok) {
        return { status: 'unavailable', reason: resolution.reason };
      }
      const t = resolution.target;
      if (t.entryKind === 'directory') {
        return {
          status: 'ready',
          entryKind: 'directory',
          resolvedPath: t.path,
          fullPath: t.fullPath,
          name: t.name,
          size: 0,
          childCount: t.childCount,
          previewEntries: t.previewEntries,
          resolutionSource: t.resolutionSource,
        };
      }
      let snippet = '';
      try {
        const read = await fileOps.readFile(t.path, { offset: 0, limit: PREVIEW_BYTE_LIMIT });
        if (!signal.aborted) {
          snippet = fileOps.base64Decode(read.content);
        }
      } catch {
        snippet = '';
      }
      return {
        status: 'ready',
        entryKind: 'file',
        resolvedPath: t.path,
        fullPath: t.fullPath,
        name: t.name,
        size: t.size,
        line: t.line,
        column: t.column,
        snippet,
        resolutionSource: t.resolutionSource,
      };
    },
    render: FilesReferenceView,
  }],
};
