import { defaultFileLinkifier, type FileLinkMatch } from '@nession/file-linkify';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { PathCandidateHints, ReferenceCandidate } from '../types';
import { MAX_COMMON_SCAN_CHARS, spanOf } from './constants';

function toPathCandidate(line: ObservedLogicalLine, match: FileLinkMatch): ReferenceCandidate {
  const hints: PathCandidateHints = {
    rawPath: match.rawPath,
    normalizedPath: match.normalizedPath,
    ...(match.location?.line !== undefined ? { line: match.location.line } : {}),
    ...(match.location?.column !== undefined ? { column: match.location.column } : {}),
    ...(match.location?.endLine !== undefined ? { endLine: match.location.endLine } : {}),
    ...(match.location?.endColumn !== undefined ? { endColumn: match.location.endColumn } : {}),
    isAbsolute: match.isAbsolute,
    isHomePath: match.isHomePath,
    pathKind: match.pathKind,
    isDirectoryHint: match.isDirectoryHint,
    confidence: match.confidence,
    ...(match.diffPrefix ? { diffPrefix: match.diffPrefix } : {}),
    sourceKind: match.sourceKind,
  };
  return {
    kind: 'path',
    raw: line.text.slice(match.start, match.end),
    span: spanOf(line, match.start, match.end),
    hints,
  };
}

/**
 * Tier 3/4 detector delegating to the standalone `@nession/file-linkify`
 * package (#5828). Excludes `file-uri` matches because `detectPlainFileUris`
 * emits them in Tier 2 with explicit priority.
 */
export function detectLocalPathCandidates(line: ObservedLogicalLine): ReferenceCandidate[] {
  const text = line.text.length > MAX_COMMON_SCAN_CHARS
    ? line.text.slice(0, MAX_COMMON_SCAN_CHARS)
    : line.text;
  const matches = defaultFileLinkifier.match(text);
  const candidates: ReferenceCandidate[] = [];
  for (const match of matches) {
    if (match.sourceKind === 'file-uri') {
      continue;
    }
    candidates.push(toPathCandidate(line, match));
  }
  return candidates;
}
