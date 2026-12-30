import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { PathCandidateHints, PathConfidence, ReferenceCandidate } from '../types';
import {
  BARE_DOMAIN_TLDS,
  EXTENSION_ALLOWLIST,
  isBoxDrawingCode,
  isCjkOrFullwidthCode,
  isCjkPunctuationCode,
  isLeftBoundaryChar,
  isWhitespaceCode,
  KNOWN_DOTFILES,
  MAX_COMMON_SCAN_CHARS,
  PROSE_SLASH_PAIRS,
  RUNTIME_OBJECT_PAIRS,
  RUNTIME_OBJECT_ROOTS,
  spanOf,
  WELL_KNOWN_BARE_FILES,
} from './constants';
import { parseLinkSuffix } from './linkSuffixParser';
import { normalizeTerminalFilePath } from './pathNormalize';

const MAX_QUOTED_PATH_CHARS = 512;
const SEMVER_RE = /^v?\d+(?:\.\d+)+(?:-[A-Za-z0-9.+-]+)?$/;
const IPV4_RE = /^\d{1,3}(?:\.\d{1,3}){3}$/;
const PURE_NUMERIC_SLASH_RE = /^[\d/.-]+$/;
const URL_SCHEME_PREFIX_RE = /^(?:https?|file|ftp|mailto|javascript|data|vbscript|ws|wss):\/\//i;
const PAREN_OR_BRACKET_SUFFIX_RE = /^(?:\(\d{1,7}(?:,\s?\d{1,7}(?:-\d{1,7},\s?\d{1,7})?)?\)|\[\d{1,7},\s?\d{1,7}\])/;
const ASCII_EXT_RE = /\.[A-Za-z][A-Za-z0-9_+-]*$/;

function isPathStartChar(ch: string): boolean {
  const code = ch.charCodeAt(0);
  if (isWhitespaceCode(code) || isBoxDrawingCode(code) || isCjkPunctuationCode(code)) {
    return false;
  }
  if (code >= 0x41 && code <= 0x5a) { return true; }
  if (code >= 0x61 && code <= 0x7a) { return true; }
  if (code >= 0x30 && code <= 0x39) { return true; }
  if (ch === '/' || ch === '.' || ch === '~' || ch === '@' || ch === '+' || ch === '_' || ch === '-' || ch === '[' || ch === '(') {
    return true;
  }
  return isCjkOrFullwidthCode(code);
}

function isUnquotedStopChar(ch: string): boolean {
  const code = ch.charCodeAt(0);
  if (isWhitespaceCode(code) || isBoxDrawingCode(code) || isCjkPunctuationCode(code)) {
    return true;
  }
  return (
    ch === ':' ||
    ch === ';' ||
    ch === ',' ||
    ch === '=' ||
    ch === '?' ||
    ch === '!' ||
    ch === '"' ||
    ch === "'" ||
    ch === '`' ||
    ch === '<' ||
    ch === '>' ||
    ch === '|' ||
    ch === '*' ||
    ch === '{' ||
    ch === '}' ||
    ch === '#'
  );
}

function isRouteDelimiterAt(
  text: string,
  index: number,
  start: number,
  closeCh: string,
): boolean {
  const openCh = text[index]!;
  if (index !== start && text[index - 1] !== '/') {
    return false;
  }
  const limit = Math.min(text.length, index + 128);
  for (let i = index + 1; i < limit; i += 1) {
    const ch = text[i]!;
    if (ch === closeCh) {
      if (i <= index + 1) {
        return false;
      }
      const after = text[i + 1];
      return after === '/' || (after !== undefined && after !== '(' && after !== '[' && !isUnquotedStopChar(after));
    }
    const code = ch.charCodeAt(0);
    if (isWhitespaceCode(code) || ch === openCh || ch === '/' || isBoxDrawingCode(code)) {
      return false;
    }
  }
  return false;
}

function scanQuotedPath(text: string, quoteIdx: number): {
  rawPath: string;
  start: number;
  end: number;
  closeQuoteIdx: number;
} | null {
  const quote = text[quoteIdx]!;
  const limit = Math.min(text.length, quoteIdx + MAX_QUOTED_PATH_CHARS);
  let closeIdx = -1;
  for (let i = quoteIdx + 1; i < limit; i += 1) {
    const code = text.charCodeAt(i);
    if (code === 0 || code === 0x0a || code === 0x0d) {
      return null;
    }
    if (text[i] === quote) {
      closeIdx = i;
      break;
    }
  }
  if (closeIdx <= quoteIdx + 1) {
    return null;
  }
  const inner = text.slice(quoteIdx + 1, closeIdx);
  if (inner.trim() !== inner || inner.length === 0) {
    return null;
  }
  if (URL_SCHEME_PREFIX_RE.test(inner)) {
    return null;
  }
  return { rawPath: inner, start: quoteIdx + 1, end: closeIdx, closeQuoteIdx: closeIdx };
}

function isCjkPrefixTerminator(ch: string, nextCh: string | undefined): boolean {
  const code = ch.charCodeAt(0);
  return (
    (code >= 0x41 && code <= 0x5a) ||
    (code >= 0x61 && code <= 0x7a) ||
    (code >= 0x30 && code <= 0x39) ||
    ch === '~' ||
    (ch === '.' && nextCh === '/')
  );
}

function stepRouteDelimiter(params: {
  ch: string;
  text: string;
  index: number;
  start: number;
  depth: { paren: number; bracket: number };
}): 'continue' | 'break' | 'none' {
  const { ch, text, index, start, depth } = params;
  if (ch === '(' || ch === '[') {
    const closeCh = ch === '(' ? ')' : ']';
    if (PAREN_OR_BRACKET_SUFFIX_RE.test(text.slice(index, Math.min(text.length, index + 40)))) {
      return 'break';
    }
    if (!isRouteDelimiterAt(text, index, start, closeCh)) {
      return 'break';
    }
    if (ch === '(') { depth.paren += 1; } else { depth.bracket += 1; }
    return 'continue';
  }
  if (ch === ')') {
    if (depth.paren === 0) { return 'break'; }
    depth.paren -= 1;
    return 'continue';
  }
  if (ch === ']') {
    if (depth.bracket === 0) { return 'break'; }
    depth.bracket -= 1;
    return 'continue';
  }
  return 'none';
}

function scanUnquotedPathBody(text: string, start: number): number {
  let i = start;
  const depth = { paren: 0, bracket: 0 };
  const startsWithCjk = isCjkOrFullwidthCode(text.charCodeAt(start));
  let sawSlash = false;

  while (i < text.length) {
    const ch = text[i]!;
    if (isUnquotedStopChar(ch)) { break; }
    if (ch === '/') { sawSlash = true; }
    if (startsWithCjk && !sawSlash && i > start && isCjkPrefixTerminator(ch, text[i + 1])) {
      break;
    }
    const delimAction = stepRouteDelimiter({ ch, text, index: i, start, depth });
    if (delimAction === 'break') { break; }
    if (delimAction === 'continue') {
      i += 1;
      continue;
    }
    if (
      isCjkOrFullwidthCode(ch.charCodeAt(0)) &&
      i > start &&
      ASCII_EXT_RE.test(text.slice(start, i))
    ) {
      break;
    }
    i += 1;
  }

  while (i > start && (text[i - 1] === '.' || text[i - 1] === '~')) {
    i -= 1;
  }
  return i;
}

function stripInnerSuffix(rawPath: string): {
  pathPart: string;
  suffixLine?: number;
  suffixCol?: number;
  suffixEndLine?: number;
  suffixEndCol?: number;
} {
  const colonIdx = rawPath.indexOf(':');
  if (colonIdx > 0) {
    const suffix = parseLinkSuffix(rawPath, colonIdx);
    if (suffix && colonIdx + suffix.length === rawPath.length) {
      return {
        pathPart: rawPath.slice(0, colonIdx),
        suffixLine: suffix.line,
        suffixCol: suffix.column,
        suffixEndLine: suffix.endLine,
        suffixEndCol: suffix.endColumn,
      };
    }
  }
  const hashIdx = rawPath.indexOf('#');
  if (hashIdx > 0) {
    const suffix = parseLinkSuffix(rawPath, hashIdx);
    if (suffix && hashIdx + suffix.length === rawPath.length) {
      return {
        pathPart: rawPath.slice(0, hashIdx),
        suffixLine: suffix.line,
        suffixCol: suffix.column,
        suffixEndLine: suffix.endLine,
        suffixEndCol: suffix.endColumn,
      };
    }
  }
  return { pathPart: rawPath };
}

function classifyBareToken(
  rawPath: string,
  hasLocationSuffix: boolean,
): PathConfidence | null {
  if (WELL_KNOWN_BARE_FILES.has(rawPath)) {
    return 'high';
  }
  if (rawPath.startsWith('.') && !KNOWN_DOTFILES.has(rawPath)) {
    return null;
  }
  const dot = rawPath.lastIndexOf('.');
  if (dot <= 0 || dot >= rawPath.length - 1) {
    return null;
  }
  const lower = rawPath.toLowerCase();
  if (RUNTIME_OBJECT_PAIRS.has(lower)) {
    return null;
  }
  const firstDot = rawPath.indexOf('.');
  const rootLower = rawPath.slice(0, firstDot).toLowerCase();
  const extLower = rawPath.slice(dot + 1).toLowerCase();

  if (hasLocationSuffix) {
    if (RUNTIME_OBJECT_ROOTS.has(rootLower) && !EXTENSION_ALLOWLIST.has(extLower)) {
      return null;
    }
    return EXTENSION_ALLOWLIST.has(extLower) || /^[a-z0-9]{1,8}$/.test(extLower) ? 'high' : null;
  }
  if (RUNTIME_OBJECT_ROOTS.has(rootLower)) {
    return null;
  }
  if (BARE_DOMAIN_TLDS.has(extLower)) {
    return null;
  }
  if (!EXTENSION_ALLOWLIST.has(extLower)) {
    return null;
  }
  return 'ambiguous';
}

function classifyPath(
  rawPath: string,
  hasLocationSuffix: boolean,
): PathConfidence | null {
  if (!rawPath || rawPath.length > 1024) {
    return null;
  }
  if (URL_SCHEME_PREFIX_RE.test(rawPath) || rawPath.startsWith('//')) {
    return null;
  }
  if (rawPath.startsWith('..') && !rawPath.startsWith('../')) {
    return null;
  }
  if (SEMVER_RE.test(rawPath) || IPV4_RE.test(rawPath)) {
    return null;
  }
  if (rawPath.includes('/')) {
    if (rawPath.endsWith('/')) {
      return null;
    }
    if (PURE_NUMERIC_SLASH_RE.test(rawPath)) {
      return null;
    }
    const anchored =
      rawPath.startsWith('/') ||
      rawPath.startsWith('./') ||
      rawPath.startsWith('../') ||
      rawPath.startsWith('~/');
    if (!anchored && !hasLocationSuffix && PROSE_SLASH_PAIRS.has(rawPath.toLowerCase())) {
      return null;
    }
    if (!/[A-Za-z0-9\u3400-\u9fff]/.test(rawPath)) {
      return null;
    }
    return 'high';
  }
  return classifyBareToken(rawPath, hasLocationSuffix);
}

function isInvalidQuotedPath(rawPath: string, quoted: boolean | undefined): boolean {
  if (!quoted) { return false; }
  return !rawPath.includes('/') && !rawPath.includes('.') && !WELL_KNOWN_BARE_FILES.has(rawPath);
}

function compactSuffixHints(suffix: {
  line?: number;
  column?: number;
  endLine?: number;
  endColumn?: number;
} | undefined): Partial<Pick<PathCandidateHints, 'line' | 'column' | 'endLine' | 'endColumn'>> {
  if (!suffix) { return {}; }
  return {
    ...(suffix.line !== undefined ? { line: suffix.line } : {}),
    ...(suffix.column !== undefined ? { column: suffix.column } : {}),
    ...(suffix.endLine !== undefined ? { endLine: suffix.endLine } : {}),
    ...(suffix.endColumn !== undefined ? { endColumn: suffix.endColumn } : {}),
  };
}

function buildPathCandidate(params: {
  line: ObservedLogicalLine;
  rawPath: string;
  start: number;
  end: number;
  suffix?: {
    line?: number;
    column?: number;
    endLine?: number;
    endColumn?: number;
  };
  quoted?: boolean;
}): ReferenceCandidate | null {
  const { line, rawPath, start, end, suffix, quoted } = params;
  if (isInvalidQuotedPath(rawPath, quoted)) {
    return null;
  }
  const confidence = classifyPath(rawPath, suffix?.line !== undefined);
  if (!confidence) {
    return null;
  }
  const isHomePath = rawPath.startsWith('~/');
  const isAbsolute = rawPath.startsWith('/');
  const normalizedPath = isHomePath
    ? `~/${normalizeTerminalFilePath(rawPath.slice(2))}`
    : normalizeTerminalFilePath(rawPath);
  if (!normalizedPath || normalizedPath === '/' || normalizedPath === '~/' || normalizedPath.endsWith('/')) {
    return null;
  }
  const diffPrefix =
    !isAbsolute && !isHomePath && (rawPath.startsWith('a/') || rawPath.startsWith('b/'))
      ? (rawPath[0] as 'a' | 'b')
      : undefined;

  const hints: PathCandidateHints = {
    rawPath,
    normalizedPath,
    ...compactSuffixHints(suffix),
    isAbsolute,
    isHomePath,
    confidence,
    ...(diffPrefix ? { diffPrefix } : {}),
    sourceKind: 'path',
  };
  return {
    kind: 'path',
    raw: line.text.slice(start, end),
    span: spanOf(line, start, end),
    hints,
  };
}

function tryQuotedToken(
  line: ObservedLogicalLine,
  text: string,
  index: number,
): { candidate: ReferenceCandidate | null; nextIndex: number } | null {
  const ch = text[index]!;
  if (ch !== '"' && ch !== "'") {
    return null;
  }
  const quoted = scanQuotedPath(text, index);
  if (!quoted) {
    return null;
  }
  const inner = stripInnerSuffix(quoted.rawPath);
  let suffix:
    | {
        line?: number;
        column?: number;
        endLine?: number;
        endColumn?: number;
      }
    | undefined =
    inner.suffixLine !== undefined
      ? {
          line: inner.suffixLine,
          column: inner.suffixCol,
          endLine: inner.suffixEndLine,
          endColumn: inner.suffixEndCol,
        }
      : undefined;
  let spanEnd = quoted.end;
  if (!suffix) {
    const outer = parseLinkSuffix(text, quoted.closeQuoteIdx + 1);
    if (outer) {
      suffix = outer;
      spanEnd = quoted.closeQuoteIdx + 1 + outer.length;
    }
  }
  const candidate = buildPathCandidate({
    line,
    rawPath: inner.pathPart,
    start: quoted.start,
    end: spanEnd,
    suffix,
    quoted: true,
  });
  return { candidate, nextIndex: Math.max(quoted.closeQuoteIdx + 1, spanEnd) };
}

/**
 * Tier 3/4 detector: single-pass O(n) boundary-aware local file path scanner
 * with VS Code–grade suffix parsing, hard lexical rejections, and confidence
 * classification (`high` vs `ambiguous`).
 */
export function detectLocalPathCandidates(line: ObservedLogicalLine): ReferenceCandidate[] {
  const text = line.text.length > MAX_COMMON_SCAN_CHARS
    ? line.text.slice(0, MAX_COMMON_SCAN_CHARS)
    : line.text;
  const candidates: ReferenceCandidate[] = [];
  let i = 0;

  while (i < text.length) {
    if (!isLeftBoundaryChar(text[i - 1])) {
      i += 1;
      continue;
    }
    const quotedResult = tryQuotedToken(line, text, i);
    if (quotedResult) {
      if (quotedResult.candidate) {
        candidates.push(quotedResult.candidate);
        i = quotedResult.nextIndex;
        continue;
      }
      i += 1;
      continue;
    }
    if (!isPathStartChar(text[i]!)) {
      i += 1;
      continue;
    }
    if (URL_SCHEME_PREFIX_RE.test(text.slice(i, Math.min(text.length, i + 16)))) {
      while (i < text.length && !isWhitespaceCode(text.charCodeAt(i))) {
        i += 1;
      }
      continue;
    }
    const pathEnd = scanUnquotedPathBody(text, i);
    if (pathEnd <= i) {
      i += 1;
      continue;
    }
    const rawPath = text.slice(i, pathEnd);
    const suffix = parseLinkSuffix(text, pathEnd);
    const spanEnd = suffix ? pathEnd + suffix.length : pathEnd;
    const candidate = buildPathCandidate({
      line,
      rawPath,
      start: i,
      end: spanEnd,
      suffix: suffix ?? undefined,
    });
    if (candidate) {
      candidates.push(candidate);
      i = spanEnd;
    } else {
      i = pathEnd;
    }
  }
  return candidates;
}
