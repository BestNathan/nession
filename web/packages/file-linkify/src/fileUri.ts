import type { FileLinkLocation, MatchSourceKind } from './types';
import { normalizePosixPath } from './pathNormalize';

const MAX_LINE_COL = 9_999_999;

export interface DecodedFileUri {
  readonly rawPath: string;
  readonly normalizedPath: string;
  readonly isAbsolute: true;
  readonly isHomePath: false;
  readonly isDirectoryHint: boolean;
  readonly confidence: 'explicit';
  readonly sourceKind: Extract<MatchSourceKind, 'file-uri' | 'osc8-file'>;
  readonly location?: FileLinkLocation;
}

function parsePositiveInt(raw: string | undefined): number | undefined {
  if (!raw) {
    return undefined;
  }
  const value = Number.parseInt(raw, 10);
  if (!Number.isFinite(value) || value < 1 || value > MAX_LINE_COL) {
    return undefined;
  }
  return value;
}

function parseHashLocation(hash: string): FileLinkLocation {
  if (!hash) {
    return {};
  }
  const anchor = /^#L(\d{1,7})(?:C(\d{1,7}))?(?:-L(\d{1,7})(?:C(\d{1,7}))?)?$/i.exec(hash);
  if (anchor) {
    return {
      line: parsePositiveInt(anchor[1]),
      column: parsePositiveInt(anchor[2]),
      endLine: parsePositiveInt(anchor[3]),
      endColumn: parsePositiveInt(anchor[4]),
    };
  }
  const simple = /^#(\d{1,7})$/.exec(hash);
  if (simple) {
    return { line: parsePositiveInt(simple[1]) };
  }
  return {};
}

function hasControlOrNul(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i);
    if (code === 0 || code < 0x20 || code === 0x7f) {
      return true;
    }
  }
  return false;
}

function compactLocation(loc: FileLinkLocation): FileLinkLocation | undefined {
  if (
    loc.line === undefined &&
    loc.column === undefined &&
    loc.endLine === undefined &&
    loc.endColumn === undefined
  ) {
    return undefined;
  }
  return {
    ...(loc.line !== undefined ? { line: loc.line } : {}),
    ...(loc.column !== undefined ? { column: loc.column } : {}),
    ...(loc.endLine !== undefined ? { endLine: loc.endLine } : {}),
    ...(loc.endColumn !== undefined ? { endColumn: loc.endColumn } : {}),
  };
}

/**
 * Safely decode an RFC 8089 `file://[host]/abs/path` URI. Rejects malformed
 * percent-encoding, NUL bytes, control chars, relative paths, and non-`file:`
 * schemes. Supports trailing-slash directories (`isDirectoryHint: true`).
 */
export function decodeFileUri(
  rawUri: string,
  sourceKind: Extract<MatchSourceKind, 'file-uri' | 'osc8-file'> = 'file-uri',
): DecodedFileUri | null {
  if (!/^file:\/\//i.test(rawUri)) {
    return null;
  }
  let parsed: URL;
  try {
    parsed = new URL(rawUri);
  } catch {
    return null;
  }
  if (parsed.protocol !== 'file:' || /%00/i.test(rawUri)) {
    return null;
  }
  let decodedPath: string;
  try {
    decodedPath = decodeURIComponent(parsed.pathname);
  } catch {
    return null;
  }
  if (!decodedPath.startsWith('/') || hasControlOrNul(decodedPath)) {
    return null;
  }

  let location = parseHashLocation(parsed.hash);
  if (location.line === undefined) {
    const colonSuffix = /:(\d{1,7})(?::(\d{1,7}))?$/.exec(decodedPath);
    if (colonSuffix && colonSuffix.index > 1) {
      decodedPath = decodedPath.slice(0, colonSuffix.index);
      location = {
        line: parsePositiveInt(colonSuffix[1]),
        column: parsePositiveInt(colonSuffix[2]),
      };
    }
  }

  const isDirectoryHint = decodedPath.length > 1 && decodedPath.endsWith('/');
  const normalizedPath = normalizePosixPath(decodedPath);
  if (!normalizedPath || normalizedPath === '/') {
    return null;
  }
  const compactLoc = compactLocation(location);

  return {
    rawPath: decodedPath,
    normalizedPath,
    isAbsolute: true,
    isHomePath: false,
    isDirectoryHint,
    confidence: 'explicit',
    sourceKind,
    ...(compactLoc ? { location: compactLoc } : {}),
  };
}
