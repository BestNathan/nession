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
} from './model/terminalFileReference';
import {
  FilesReferenceView,
  type FilesMatchData,
  type FilesResolvedData,
} from './components/FilesReferenceView';

export type { FilesResolvedData };

const PREVIEW_BYTE_LIMIT = 2048;
const DIR_CACHE_TTL_MS = 10_000;
const CWD_CACHE_TTL_MS = 2_000;
const MAX_DIR_CACHE_ENTRIES = 128;

interface CachedValue<T> {
  readonly value: T;
  readonly expiresAt: number;
}

class FilesVerificationCache {
  private scopeKey = '';
  private contextRevision = -1;
  private readonly dirCache = new Map<string, CachedValue<{ entries: FileEntry[] }>>();
  private readonly dirInflight = new Map<string, Promise<{ entries: FileEntry[] }>>();
  private readonly cwdCache = new Map<string, CachedValue<{ path: string }>>();
  private readonly cwdInflight = new Map<string, Promise<{ path: string }>>();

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
  }

  wrap(fileOps: FileOps, scope: ReferenceScope): FileOps {
    this.ensureScope(scope);
    return {
      ...fileOps,
      listDir: (dir: string) => this.cachedListDir(fileOps, dir),
      getCwd: (sessionId: string) => this.cachedGetCwd(fileOps, sessionId),
    };
  }

  private cachedListDir(fileOps: FileOps, dir: string): Promise<{ entries: FileEntry[] }> {
    const now = Date.now();
    const cached = this.dirCache.get(dir);
    if (cached && cached.expiresAt > now) {
      return Promise.resolve(cached.value);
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
        this.dirCache.set(dir, { value: result, expiresAt: Date.now() + DIR_CACHE_TTL_MS });
        if (this.dirCache.size > MAX_DIR_CACHE_ENTRIES) {
          const oldest = this.dirCache.keys().next().value;
          if (oldest !== undefined) {
            this.dirCache.delete(oldest);
          }
        }
        return result;
      },
      (error: unknown) => {
        this.dirInflight.delete(dir);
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

/**
 * Files capability contribution to Terminal Reference discovery (#4877/#5793).
 *
 * - Explicit `file://` URIs, absolute/home paths, and suffixed references
 *   publish immediately so `#3414` honest errors and Claude Code peer merging
 *   remain intact.
 * - Ambiguous bare `name.ext` tokens and unverified relative paths enter as
 *   `verification: 'pending'` and publish ONLY after `verify()` confirms them
 *   through the cached parent-directory lookup.
 */
export const filesReferenceContribution: TerminalReferenceContribution = {
  capabilityId: 'files',
  label: 'Files',
  description: 'Inspect and open file at exact line',
  participates(context: ReferenceContext): boolean {
    return fileOpsFrom(context) !== null;
  },
  match(candidate, context): readonly ReferenceDiscovery[] {
    if (candidate.kind !== 'path') {
      return [];
    }
    const hints = candidate.hints as PathCandidateHints;
    const provisional = !hints.isAbsolute && !hints.isHomePath;
    const identity = !provisional
      ? `${context.scope.sourceId ?? context.scope.agentId}:${hints.normalizedPath}`
      : undefined;
    const data: FilesMatchData = {
      rawPath: hints.rawPath,
      normalizedPath: hints.normalizedPath,
      ...(hints.line !== undefined ? { line: hints.line } : {}),
      ...(hints.column !== undefined ? { column: hints.column } : {}),
      isAbsolute: hints.isAbsolute,
      isHomePath: hints.isHomePath,
      ...(hints.diffPrefix ? { diffPrefix: hints.diffPrefix } : {}),
    };
    const immediate =
      hints.confidence === 'explicit' ||
      hints.isAbsolute ||
      hints.isHomePath ||
      hints.line !== undefined;
    return [{
      capabilityId: 'files',
      source: 'candidate',
      target: {
        kind: 'file',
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
    const workspaceRoot = optionalStringService(context, 'workspaceRoot');
    const homeDir = optionalStringService(context, 'homeDir');
    const resolution = data.isHomePath
      ? await resolveHomeRelativeReference(cachedOps, data.normalizedPath.slice(2), {
          sessionId: context.scope.sessionId,
          line: data.line,
          column: data.column,
          homeDir,
        })
      : await resolveTerminalFileReference(cachedOps, context.scope.sessionId, {
          path: data.normalizedPath,
          line: data.line,
          column: data.column,
          diffPrefix: data.diffPrefix,
          workspaceRoot,
        });
    if (signal.aborted) {
      return { status: 'unknown' };
    }
    if (resolution.ok) {
      return {
        status: 'confirmed',
        data: { ...data, resolvedPath: resolution.target.path },
      };
    }
    if (/working directory|source may be unavailable/i.test(resolution.reason)) {
      return { status: 'unknown' };
    }
    return { status: 'rejected' };
  },
  views: [{
    id: 'files:preview',
    label: 'Files',
    description: 'Preview source file and open at exact line/column',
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
      const workspaceRoot = optionalStringService(context, 'workspaceRoot');
      const homeDir = optionalStringService(context, 'homeDir');
      const resolution = data.isHomePath
        ? await resolveHomeRelativeReference(fileOps, data.normalizedPath.slice(2), {
            sessionId: context.scope.sessionId,
            line,
            column,
            homeDir,
          })
        : await resolveTerminalFileReference(fileOps, context.scope.sessionId, {
            path: data.normalizedPath,
            line,
            column,
            diffPrefix: data.diffPrefix,
            workspaceRoot,
          });
      if (signal.aborted) {
        return { status: 'unavailable', reason: 'Cancelled.' };
      }
      if (!resolution.ok) {
        return { status: 'unavailable', reason: resolution.reason };
      }
      let snippet = '';
      try {
        const read = await fileOps.readFile(resolution.target.path, { offset: 0, limit: PREVIEW_BYTE_LIMIT });
        if (!signal.aborted) {
          snippet = fileOps.base64Decode(read.content);
        }
      } catch {
        snippet = '';
      }
      return {
        status: 'ready',
        resolvedPath: resolution.target.path,
        name: resolution.target.name,
        size: resolution.target.size,
        line: resolution.target.line,
        column: resolution.target.column,
        snippet,
      };
    },
    render: FilesReferenceView,
  }],
};
