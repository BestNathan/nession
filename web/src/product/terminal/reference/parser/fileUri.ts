import { decodeFileUri as decodeStandaloneFileUri } from '@nession/file-linkify';
import type { PathCandidateHints } from '../types';

/**
 * Adapter mapping `@nession/file-linkify`'s `decodeFileUri` into
 * `PathCandidateHints` (#5828).
 */
export function decodeFileUri(
  rawUri: string,
  sourceKind: 'file-uri' | 'osc8-file' = 'file-uri',
): PathCandidateHints | null {
  const decoded = decodeStandaloneFileUri(rawUri, sourceKind);
  if (!decoded) {
    return null;
  }
  return {
    rawPath: decoded.rawPath,
    normalizedPath: decoded.normalizedPath,
    ...(decoded.location?.line !== undefined ? { line: decoded.location.line } : {}),
    ...(decoded.location?.column !== undefined ? { column: decoded.location.column } : {}),
    ...(decoded.location?.endLine !== undefined ? { endLine: decoded.location.endLine } : {}),
    ...(decoded.location?.endColumn !== undefined ? { endColumn: decoded.location.endColumn } : {}),
    isAbsolute: decoded.isAbsolute,
    isHomePath: decoded.isHomePath,
    pathKind: 'absolute_posix',
    isDirectoryHint: decoded.isDirectoryHint,
    confidence: decoded.confidence,
    sourceKind: decoded.sourceKind,
  };
}
