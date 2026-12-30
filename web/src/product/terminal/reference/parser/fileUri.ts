import type { PathCandidateHints } from '../types';
import { normalizeTerminalFilePath } from './pathNormalize';

const MAX_LINE_COL = 9_999_999;

function parsePositiveInt(raw: string | undefined): number | undefined {
  if (!raw) { return undefined; }
  const value = Number.parseInt(raw, 10);
  if (!Number.isFinite(value) || value < 1 || value > MAX_LINE_COL) {
    return undefined;
  }
  return value;
}

function parseHashLocation(hash: string): {
  line?: number;
  column?: number;
  endLine?: number;
  endColumn?: number;
} {
  if (!hash) { return {}; }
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

/**
 * Safely decode an RFC 8089 `file://[host]/abs/path` URI into canonical path
 * hints (#5793). Rejects malformed percent-encoding, NUL bytes, control chars,
 * relative paths, and non-`file:` schemes.
 */
export function decodeFileUri(
  rawUri: string,
  sourceKind: 'file-uri' | 'osc8-file' = 'file-uri',
): PathCandidateHints | null {
  if (!/^file:\/\//i.test(rawUri)) {
    return null;
  }
  let parsed: URL;
  try {
    parsed = new URL(rawUri);
  } catch {
    return null;
  }
  if (parsed.protocol !== 'file:') {
    return null;
  }
  if (/%00/i.test(rawUri)) {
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

  const normalizedPath = normalizeTerminalFilePath(decodedPath);
  if (!normalizedPath || normalizedPath === '/' || normalizedPath.endsWith('/')) {
    return null;
  }

  return {
    rawPath: decodedPath,
    normalizedPath,
    ...(location.line !== undefined ? { line: location.line } : {}),
    ...(location.column !== undefined ? { column: location.column } : {}),
    ...(location.endLine !== undefined ? { endLine: location.endLine } : {}),
    ...(location.endColumn !== undefined ? { endColumn: location.endColumn } : {}),
    isAbsolute: true,
    isHomePath: false,
    confidence: 'explicit',
    sourceKind,
  };
}
