import type {
  PathCandidateHints,
  ReferenceContext,
  ReferenceDiscovery,
  ReferenceMatch,
  ReferenceOccurrence,
  TerminalReferenceContribution,
} from '@/product/terminal/reference';
import type { FileEntry, FileOps } from './types';
import {
  resolveTerminalFileReference,
  sourceParentDirectory,
  type TerminalFileResolution,
} from './model/terminalFileReference';
import {
  FilesReferenceView,
  type FilesMatchData,
  type FilesResolvedData,
} from './components/FilesReferenceView';

export type { FilesResolvedData };

const PREVIEW_BYTE_LIMIT = 2048;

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

function displayNameOf(path: string): string {
  const slash = path.lastIndexOf('/');
  return slash >= 0 ? path.slice(slash + 1) : path;
}

/**
 * Resolve a `~/...` path against the Session's bound home-rooted FileOps source
 * using exact parent `listDir` verification (never basename search).
 */
async function resolveHomeRelativeReference(
  fileOps: FileOps,
  homeRelative: string,
  line?: number,
  column?: number,
): Promise<TerminalFileResolution> {
  const clean = homeRelative.replace(/^\/+/, '');
  if (!clean || clean.endsWith('/')) {
    return { ok: false, reason: `Could not open ~/${clean} — the file may have been moved or deleted.` };
  }
  const parent = sourceParentDirectory(clean);
  let entries: FileEntry[];
  try {
    ({ entries } = await fileOps.listDir(parent));
  } catch {
    return { ok: false, reason: `Could not open ~/${clean} — the file may have been moved or deleted.` };
  }
  const matches = entries.filter((entry) => entry.path === clean || entry.full_path === clean);
  if (matches.length === 0) {
    return { ok: false, reason: `Could not open ~/${clean} — the file may have been moved or deleted.` };
  }
  if (matches.length > 1) {
    return { ok: false, reason: `Could not open ~/${clean} — the reference is ambiguous in this source.` };
  }
  const entry = matches[0]!;
  if (entry.is_dir) {
    return { ok: false, reason: `Could not open ~/${clean} — it is a directory, not a file.` };
  }
  return {
    ok: true,
    target: { path: entry.path, name: entry.name, size: entry.size, line, column },
  };
}

/**
 * Files capability contribution to Terminal Reference discovery (#4877).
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
    };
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
      verification: 'confirmed',
    }];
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
      const resolution = data.isHomePath
        ? await resolveHomeRelativeReference(fileOps, data.normalizedPath.slice(2), line, column)
        : await resolveTerminalFileReference(fileOps, context.scope.sessionId, {
            path: data.normalizedPath,
            line,
            column,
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
