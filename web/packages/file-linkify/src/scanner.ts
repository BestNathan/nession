import {
  BARE_DOMAIN_TLDS,
  DEFAULT_EXTENSIONS,
  GIT_BRANCH_PREFIXES,
  HTTP_ROUTE_PREFIXES,
  isBoxDrawingCode,
  isCjkOrFullwidthCode,
  isCjkPunctuationCode,
  isLeftBoundaryChar,
  isWhitespaceCode,
  KNOWN_DOTFILES,
  MAX_PATH_CHARS,
  MAX_QUOTED_PATH_CHARS,
  MAX_SCAN_CHARS,
  PROSE_SLASH_PAIRS,
  RUNTIME_OBJECT_PAIRS,
  RUNTIME_OBJECT_ROOTS,
  WELL_KNOWN_BARE_FILES,
} from './constants';
import { decodeFileUri } from './fileUri';
import { normalizePosixPath, normalizeWindowsPath } from './pathNormalize';
import { parseLocationSuffix, type ParsedLocationSuffix } from './suffixParser';
import type {
  FileLinkLocation,
  FileLinkMatch,
  FileLinkRule,
  FileLinkRuleContext,
  MatchConfidence,
  PathKind,
} from './types';

const SEMVER_RE = /^v?\d+(?:\.\d+)+(?:-[A-Za-z0-9.+-]+)?$/;
const IPV4_RE = /^\d{1,3}(?:\.\d{1,3}){3}$/;
const PURE_NUMERIC_SLASH_RE = /^[\d/.-]+$/;
const URL_SCHEME_PREFIX_RE = /^(?:https?|file|ftp|mailto|javascript|data|vbscript|ws|wss):\/\//i;
const PAREN_OR_BRACKET_SUFFIX_RE = /^(?:\(\d{1,7}(?:,\s?\d{1,7}(?:-\d{1,7},\s?\d{1,7})?)?\)|\[\d{1,7},\s?\d{1,7}\])/;
const ASCII_EXT_RE = /\.[A-Za-z][A-Za-z0-9_+-]*$/;
const WINDOWS_DRIVE_RE = /^[A-Za-z]:[\\/]/;
const HARD_STOP_URI_CHARS = new Set(['<', '>', '"', "'", '`']);
const TRAILING_URI_PUNCT = new Set(['.', ',', ';', ':', '!', '?', '*', '~', '`']);
const MAX_SPACE_FALLBACK_SEGMENTS = 4;

interface CandidateBuildInput {
  readonly raw: string;
  readonly rawPath: string;
  readonly start: number;
  readonly end: number;
  readonly suffix?: FileLinkLocation;
  readonly quoted?: boolean;
}

function isWindowsDriveAt(text: string, index: number): boolean {
  return index + 2 < text.length && WINDOWS_DRIVE_RE.test(text.slice(index, index + 3));
}

function isPathStartChar(text: string, index: number): boolean {
  const ch = text[index]!;
  const code = ch.charCodeAt(0);
  if (isWhitespaceCode(code) || isBoxDrawingCode(code) || isCjkPunctuationCode(code)) {
    return false;
  }
  if (code >= 0x41 && code <= 0x5a) {
    return true;
  }
  if (code >= 0x61 && code <= 0x7a) {
    return true;
  }
  if (code >= 0x30 && code <= 0x39) {
    return true;
  }
  if (
    ch === '/' ||
    ch === '.' ||
    ch === '~' ||
    ch === '@' ||
    ch === '+' ||
    ch === '_' ||
    ch === '-' ||
    ch === '[' ||
    ch === '('
  ) {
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

function isWindowsStopChar(ch: string): boolean {
  const code = ch.charCodeAt(0);
  if (isWhitespaceCode(code) || isBoxDrawingCode(code) || isCjkPunctuationCode(code)) {
    return true;
  }
  return (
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
      return (
        after === '/' ||
        (after !== undefined && after !== '(' && after !== '[' && !isUnquotedStopChar(after))
      );
    }
    const code = ch.charCodeAt(0);
    if (isWhitespaceCode(code) || ch === openCh || ch === '/' || isBoxDrawingCode(code)) {
      return false;
    }
  }
  return false;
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

function stepRouteDelimiter(
  ch: string,
  text: string,
  index: number,
  meta: { start: number; paren: number; bracket: number },
): 'continue' | 'break' | 'none' {
  if (ch === '(' || ch === '[') {
    const closeCh = ch === '(' ? ')' : ']';
    if (PAREN_OR_BRACKET_SUFFIX_RE.test(text.slice(index, Math.min(text.length, index + 40)))) {
      return 'break';
    }
    if (!isRouteDelimiterAt(text, index, meta.start, closeCh)) {
      return 'break';
    }
    if (ch === '(') {
      meta.paren += 1;
    } else {
      meta.bracket += 1;
    }
    return 'continue';
  }
  if (ch === ')') {
    if (meta.paren === 0) {
      return 'break';
    }
    meta.paren -= 1;
    return 'continue';
  }
  if (ch === ']') {
    if (meta.bracket === 0) {
      return 'break';
    }
    meta.bracket -= 1;
    return 'continue';
  }
  return 'none';
}

function scanWindowsBody(text: string, start: number): number {
  let i = start + 2;
  while (i < text.length) {
    const ch = text[i]!;
    if (ch === ':' || isWindowsStopChar(ch)) {
      break;
    }
    if ((ch === '(' || ch === '[') && PAREN_OR_BRACKET_SUFFIX_RE.test(text.slice(i, Math.min(text.length, i + 40)))) {
      break;
    }
    if (isCjkOrFullwidthCode(ch.charCodeAt(0)) && i > start + 2 && ASCII_EXT_RE.test(text.slice(start, i))) {
      break;
    }
    i += 1;
  }
  while (i > start + 3 && text[i - 1] === '.') {
    i -= 1;
  }
  return i;
}

function scanUnquotedBody(text: string, start: number): number {
  if (isWindowsDriveAt(text, start)) {
    return scanWindowsBody(text, start);
  }

  let i = start;
  const meta = { start, paren: 0, bracket: 0 };
  const startsWithCjk = isCjkOrFullwidthCode(text.charCodeAt(start));
  let sawSlash = false;

  while (i < text.length) {
    const ch = text[i]!;
    if (isUnquotedStopChar(ch)) {
      break;
    }
    if (ch === '/') {
      sawSlash = true;
    }
    if (startsWithCjk && !sawSlash && i > start && isCjkPrefixTerminator(ch, text[i + 1])) {
      break;
    }
    const delimAction = stepRouteDelimiter(ch, text, i, meta);
    if (delimAction === 'break') {
      break;
    }
    if (delimAction === 'continue') {
      i += 1;
      continue;
    }
    if (isCjkOrFullwidthCode(ch.charCodeAt(0)) && i > start && ASCII_EXT_RE.test(text.slice(start, i))) {
      break;
    }
    i += 1;
  }

  while (i > start && (text[i - 1] === '.' || text[i - 1] === '~')) {
    i -= 1;
  }
  return i;
}

function scanQuotedRange(
  text: string,
  quoteIdx: number,
): { rawPath: string; start: number; end: number; closeQuoteIdx: number } | null {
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
  if (inner.trim() !== inner || inner.length === 0 || URL_SCHEME_PREFIX_RE.test(inner)) {
    return null;
  }
  return { rawPath: inner, start: quoteIdx + 1, end: closeIdx, closeQuoteIdx: closeIdx };
}

function stripInnerSuffix(rawPath: string): { pathPart: string; suffix?: FileLinkLocation } {
  const colonIdx = rawPath.indexOf(':');
  // Preserve Windows drive colon at index 1 (`C:\...`).
  const searchColon = WINDOWS_DRIVE_RE.test(rawPath) ? rawPath.indexOf(':', 2) : colonIdx;
  if (searchColon > 0) {
    const parsed = parseLocationSuffix(rawPath, searchColon);
    if (parsed && searchColon + parsed.length === rawPath.length) {
      return {
        pathPart: rawPath.slice(0, searchColon),
        suffix: compactLocation(parsed),
      };
    }
  }
  const hashIdx = rawPath.indexOf('#');
  if (hashIdx > 0) {
    const parsed = parseLocationSuffix(rawPath, hashIdx);
    if (parsed && hashIdx + parsed.length === rawPath.length) {
      return {
        pathPart: rawPath.slice(0, hashIdx),
        suffix: compactLocation(parsed),
      };
    }
  }
  return { pathPart: rawPath };
}

function compactLocation(loc: FileLinkLocation | undefined): FileLinkLocation | undefined {
  if (!loc) {
    return undefined;
  }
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

function classifyBareToken(
  rawPath: string,
  hasLocationSuffix: boolean,
  extensions: ReadonlySet<string>,
): MatchConfidence | null {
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
    if (RUNTIME_OBJECT_ROOTS.has(rootLower) && !extensions.has(extLower)) {
      return null;
    }
    return extensions.has(extLower) || /^[a-z0-9]{1,8}$/.test(extLower) ? 'high' : null;
  }
  if (RUNTIME_OBJECT_ROOTS.has(rootLower)) {
    return null;
  }
  if (BARE_DOMAIN_TLDS.has(extLower)) {
    return null;
  }
  return extensions.has(extLower) ? 'ambiguous' : null;
}

function classifySlashPath(rawPath: string, hasLocationSuffix: boolean): MatchConfidence | null {
  if (PURE_NUMERIC_SLASH_RE.test(rawPath)) {
    return null;
  }
  const anchored =
    rawPath.startsWith('/') ||
    rawPath.startsWith('./') ||
    rawPath.startsWith('../') ||
    rawPath.startsWith('~/');
  const trimmed = rawPath.replace(/\/+$/, '');
  if (!trimmed || (!anchored && !hasLocationSuffix && PROSE_SLASH_PAIRS.has(trimmed.toLowerCase()))) {
    return null;
  }
  return /[A-Za-z0-9\u3400-\u9fff]/.test(trimmed) ? 'high' : null;
}

function classifyPathToken(
  rawPath: string,
  hasLocationSuffix: boolean,
  extensions: ReadonlySet<string>,
): MatchConfidence | null {
  if (!rawPath || rawPath.length > MAX_PATH_CHARS) {
    return null;
  }
  if (URL_SCHEME_PREFIX_RE.test(rawPath) || rawPath.startsWith('//')) {
    return null;
  }
  if (rawPath.startsWith('..') && !rawPath.startsWith('../') && !rawPath.startsWith('..\\')) {
    return null;
  }
  if (SEMVER_RE.test(rawPath) || IPV4_RE.test(rawPath)) {
    return null;
  }
  if (WINDOWS_DRIVE_RE.test(rawPath)) {
    return 'high';
  }
  return rawPath.includes('/')
    ? classifySlashPath(rawPath, hasLocationSuffix)
    : classifyBareToken(rawPath, hasLocationSuffix, extensions);
}

function detectPathKind(rawPath: string, isWin: boolean): PathKind {
  if (isWin) {
    return 'absolute_win';
  }
  if (rawPath.startsWith('/')) {
    return 'absolute_posix';
  }
  if (rawPath.startsWith('~/')) {
    return 'home_relative';
  }
  if (rawPath.startsWith('./') || rawPath.startsWith('../')) {
    return 'dot_relative';
  }
  if (rawPath.startsWith('a/') || rawPath.startsWith('b/')) {
    return 'git_diff';
  }
  if (rawPath.includes('/')) {
    return 'bare_relative';
  }
  return 'bare_filename';
}

function isRouteOrBranchLike(normalizedPath: string, pathKind: PathKind): boolean {
  const lower = normalizedPath.toLowerCase();
  if (pathKind === 'absolute_posix') {
    for (const prefix of HTTP_ROUTE_PREFIXES) {
      if (lower === prefix || lower.startsWith(prefix)) {
        return true;
      }
    }
  }
  if (pathKind === 'bare_relative') {
    for (const prefix of GIT_BRANCH_PREFIXES) {
      if (lower.startsWith(prefix)) {
        return true;
      }
    }
  }
  return false;
}

function hasAllowlistedExtension(path: string, extensions: ReadonlySet<string>): boolean {
  const slash = path.lastIndexOf('/');
  const base = slash >= 0 ? path.slice(slash + 1) : path;
  const dot = base.lastIndexOf('.');
  if (dot <= 0 || dot >= base.length - 1) {
    return false;
  }
  return extensions.has(base.slice(dot + 1).toLowerCase());
}

function isValidQuotedPath(rawPath: string, extensions: ReadonlySet<string>): boolean {
  if (rawPath.includes('/') || WINDOWS_DRIVE_RE.test(rawPath) || WELL_KNOWN_BARE_FILES.has(rawPath)) {
    return true;
  }
  return hasAllowlistedExtension(rawPath, extensions);
}

function normalizeCandidatePath(rawPath: string, isWin: boolean, isHomePath: boolean): string {
  if (isWin) {
    return normalizeWindowsPath(rawPath);
  }
  return isHomePath
    ? `~/${normalizePosixPath(rawPath.slice(2))}`
    : normalizePosixPath(rawPath);
}

function buildFileLinkMatch(
  input: CandidateBuildInput,
  extensions: ReadonlySet<string>,
): FileLinkMatch | null {
  const { raw, rawPath, start, end, suffix, quoted } = input;
  if (quoted && !isValidQuotedPath(rawPath, extensions)) {
    return null;
  }
  const isWin = WINDOWS_DRIVE_RE.test(rawPath);
  const confidence = classifyPathToken(rawPath, suffix?.line !== undefined, extensions);
  if (!confidence) {
    return null;
  }
  const isHomePath = !isWin && rawPath.startsWith('~/');
  const isAbsolute = isWin || rawPath.startsWith('/');
  const isDirectoryHint = isWin
    ? rawPath.endsWith('\\') || rawPath.endsWith('/')
    : rawPath.length > 1 && rawPath.endsWith('/');
  const normalizedPath = normalizeCandidatePath(rawPath, isWin, isHomePath);
  if (!normalizedPath || normalizedPath === '/' || normalizedPath === '~/') {
    return null;
  }
  const pathKind = detectPathKind(rawPath, isWin);
  const diffPrefix = pathKind === 'git_diff' ? (rawPath[0] as 'a' | 'b') : undefined;
  const location = compactLocation(suffix);

  return {
    raw,
    rawPath,
    normalizedPath,
    start,
    end,
    pathKind,
    isAbsolute,
    isHomePath,
    isDirectoryHint,
    confidence,
    sourceKind: 'path',
    ...(diffPrefix ? { diffPrefix } : {}),
    verificationGated: true,
    ...(location ? { location } : {}),
  };
}

function trimUriTail(raw: string): string {
  let end = raw.length;
  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]!;
    const code = ch.charCodeAt(0);
    if (isWhitespaceCode(code) || isBoxDrawingCode(code) || isCjkOrFullwidthCode(code) || HARD_STOP_URI_CHARS.has(ch)) {
      end = i;
      break;
    }
  }
  let value = raw.slice(0, end);
  while (value.length > 0 && TRAILING_URI_PUNCT.has(value[value.length - 1]!)) {
    value = value.slice(0, -1);
  }
  return value;
}

function extractFileUriMatches(text: string): FileLinkMatch[] {
  const lower = text.toLowerCase();
  const matches: FileLinkMatch[] = [];
  let cursor = 0;

  while (cursor < lower.length) {
    const idx = lower.indexOf('file://', cursor);
    if (idx < 0) {
      break;
    }
    if (!isLeftBoundaryChar(text[idx - 1])) {
      cursor = idx + 7;
      continue;
    }
    let end = idx + 7;
    while (end < text.length) {
      const ch = text[end]!;
      const code = ch.charCodeAt(0);
      if (isWhitespaceCode(code) || isBoxDrawingCode(code) || isCjkOrFullwidthCode(code) || HARD_STOP_URI_CHARS.has(ch)) {
        break;
      }
      end += 1;
    }
    const trimmed = trimUriTail(text.slice(idx, end));
    const decoded = decodeFileUri(trimmed, 'file-uri');
    if (decoded) {
      matches.push({
        raw: trimmed,
        rawPath: decoded.rawPath,
        normalizedPath: decoded.normalizedPath,
        start: idx,
        end: idx + trimmed.length,
        pathKind: 'absolute_posix',
        isAbsolute: true,
        isHomePath: false,
        isDirectoryHint: decoded.isDirectoryHint,
        confidence: 'explicit',
        sourceKind: 'file-uri',
        verificationGated: false,
        ...(decoded.location ? { location: decoded.location } : {}),
      });
    }
    cursor = Math.max(idx + 7, end);
  }
  return matches;
}

function isSpaceFallbackStopToken(token: string): boolean {
  return (
    token.startsWith('/') ||
    token.startsWith('./') ||
    token.startsWith('../') ||
    token.startsWith('~/') ||
    token.startsWith('a/') ||
    token.startsWith('b/') ||
    token.startsWith('-') ||
    WINDOWS_DRIVE_RE.test(token) ||
    WELL_KNOWN_BARE_FILES.has(token)
  );
}

function isEligibleSpaceAnchor(initial: string): boolean {
  const isAnchored =
    initial.startsWith('/') ||
    initial.startsWith('~/') ||
    initial.startsWith('./') ||
    initial.startsWith('../') ||
    WINDOWS_DRIVE_RE.test(initial);
  if (!isAnchored) {
    return false;
  }
  const normInitial = normalizePosixPath(initial);
  return !(normInitial.startsWith('/') && isRouteOrBranchLike(normInitial, 'absolute_posix'));
}

function trySpaceFallback(
  text: string,
  start: number,
  initialEnd: number,
  extensions: ReadonlySet<string>,
): FileLinkMatch | null {
  if (!isEligibleSpaceAnchor(text.slice(start, initialEnd))) {
    return null;
  }
  let cursor = initialEnd;
  let bestMatch: FileLinkMatch | null = null;

  for (let seg = 0; seg < MAX_SPACE_FALLBACK_SEGMENTS && text[cursor] === ' '; seg += 1) {
    const nextStart = cursor + 1;
    if (nextStart >= text.length || !isPathStartChar(text, nextStart)) {
      break;
    }
    const nextEnd = scanUnquotedBody(text, nextStart);
    const nextToken = text.slice(nextStart, nextEnd);
    if (nextEnd <= nextStart || isSpaceFallbackStopToken(nextToken)) {
      break;
    }
    const candidatePath = text.slice(start, nextEnd);
    const suffix = parseLocationSuffix(text, nextEnd);
    const spanEnd = suffix ? nextEnd + suffix.length : nextEnd;
    const isComplete =
      candidatePath.endsWith('/') ||
      candidatePath.endsWith('\\') ||
      hasAllowlistedExtension(candidatePath.replace(/\\/g, '/'), extensions) ||
      suffix !== null;
    if (isComplete) {
      const built = buildFileLinkMatch(
        { raw: text.slice(start, spanEnd), rawPath: candidatePath, start, end: spanEnd, suffix: suffix ?? undefined },
        extensions,
      );
      if (built) {
        bestMatch = built;
      }
    } else if (nextToken.includes('/') || nextToken.includes('\\')) {
      break;
    }
    cursor = nextEnd;
  }
  return bestMatch;
}

function tryQuotedToken(
  text: string,
  index: number,
  extensions: ReadonlySet<string>,
): { match: FileLinkMatch | null; nextIndex: number } | null {
  const ch = text[index]!;
  if (ch !== '"' && ch !== "'" && ch !== '`') {
    return null;
  }
  const quoted = scanQuotedRange(text, index);
  if (!quoted) {
    return null;
  }
  const inner = stripInnerSuffix(quoted.rawPath);
  let suffix: FileLinkLocation | ParsedLocationSuffix | undefined = inner.suffix;
  let spanEnd = quoted.end;
  if (!suffix) {
    const outer = parseLocationSuffix(text, quoted.closeQuoteIdx + 1);
    if (outer) {
      suffix = outer;
      spanEnd = quoted.closeQuoteIdx + 1 + outer.length;
    }
  }
  const match = buildFileLinkMatch(
    {
      raw: text.slice(quoted.start, spanEnd),
      rawPath: inner.pathPart,
      start: quoted.start,
      end: spanEnd,
      suffix,
      quoted: true,
    },
    extensions,
  );
  return { match, nextIndex: Math.max(quoted.closeQuoteIdx + 1, spanEnd) };
}

function extractCompilerTraceMatches(text: string, extensions: ReadonlySet<string>): FileLinkMatch[] {
  const matches: FileLinkMatch[] = [];
  // Python traceback: File "/app/main.py", line 42
  const pyRe = /File\s+"([^"\r\n]{1,512})",\s+line\s+(\d{1,7})/g;
  let m: RegExpExecArray | null = pyRe.exec(text);
  while (m) {
    const rawPath = m[1]!;
    const lineNum = Number.parseInt(m[2]!, 10);
    const start = m.index + m[0].indexOf(rawPath);
    const end = start + rawPath.length;
    const built = buildFileLinkMatch(
      { raw: rawPath, rawPath, start, end, suffix: { line: lineNum }, quoted: true },
      extensions,
    );
    if (built) {
      matches.push(built);
    }
    m = pyRe.exec(text);
  }
  return matches;
}

function scanGeneralPaths(text: string, extensions: ReadonlySet<string>): FileLinkMatch[] {
  const matches: FileLinkMatch[] = [];
  let i = 0;

  while (i < text.length) {
    if (!isLeftBoundaryChar(text[i - 1])) {
      i += 1;
      continue;
    }
    const quotedRes = tryQuotedToken(text, i, extensions);
    if (quotedRes) {
      if (quotedRes.match) {
        matches.push(quotedRes.match);
        i = quotedRes.nextIndex;
        continue;
      }
      i += 1;
      continue;
    }
    if (!isPathStartChar(text, i)) {
      i += 1;
      continue;
    }
    if (URL_SCHEME_PREFIX_RE.test(text.slice(i, Math.min(text.length, i + 16)))) {
      while (i < text.length && !isWhitespaceCode(text.charCodeAt(i))) {
        i += 1;
      }
      continue;
    }
    const pathEnd = scanUnquotedBody(text, i);
    if (pathEnd <= i) {
      i += 1;
      continue;
    }
    const rawPath = text.slice(i, pathEnd);
    const isClosingTag =
      rawPath.startsWith('/') &&
      !rawPath.slice(1).includes('/') &&
      text[i - 1] === '<' &&
      text[pathEnd] === '>';
    if (isClosingTag) {
      i = pathEnd + 1;
      continue;
    }
    const suffix = parseLocationSuffix(text, pathEnd);
    const spanEnd = suffix ? pathEnd + suffix.length : pathEnd;
    const direct = buildFileLinkMatch(
      { raw: text.slice(i, spanEnd), rawPath, start: i, end: spanEnd, suffix: suffix ?? undefined },
      extensions,
    );
    if (direct) {
      matches.push(direct);
    }
    const spaceMatch = trySpaceFallback(text, i, pathEnd, extensions);
    if (spaceMatch) {
      matches.push(spaceMatch);
    }
    i = direct ? spanEnd : pathEnd;
  }
  return matches;
}

function confidenceRank(c: MatchConfidence): number {
  if (c === 'explicit') {
    return 3;
  }
  if (c === 'high') {
    return 2;
  }
  return 1;
}

function arbitrateMatches(candidates: readonly { match: FileLinkMatch; priority: number }[]): FileLinkMatch[] {
  const ordered = [...candidates].sort((a, b) => {
    const priDiff = b.priority - a.priority;
    if (priDiff !== 0) {
      return priDiff;
    }
    const confDiff = confidenceRank(b.match.confidence) - confidenceRank(a.match.confidence);
    if (confDiff !== 0) {
      return confDiff;
    }
    const lenDiff = (b.match.end - b.match.start) - (a.match.end - a.match.start);
    if (lenDiff !== 0) {
      return lenDiff;
    }
    return a.match.start - b.match.start;
  });

  const accepted: FileLinkMatch[] = [];
  for (const item of ordered) {
    const overlaps = accepted.some((ex) => ex.start < item.match.end && item.match.start < ex.end);
    if (!overlaps) {
      accepted.push(item.match);
    }
  }
  accepted.sort((a, b) => a.start - b.start);
  return accepted;
}

/**
 * Pluggable, zero-dependency file & directory link recognizer mirroring
 * `linkify-it` (#5828).
 */
export class FileLinkifier {
  private readonly extensions: Set<string>;
  private readonly rules: FileLinkRule[] = [];
  private readonly maxScanChars: number;

  constructor(options: { extensions?: Iterable<string>; maxScanChars?: number } = {}) {
    this.extensions = new Set(options.extensions ?? DEFAULT_EXTENSIONS);
    this.maxScanChars = options.maxScanChars ?? MAX_SCAN_CHARS;
  }

  registerRule(rule: FileLinkRule): this {
    this.unregisterRule(rule.name);
    this.rules.push(rule);
    return this;
  }

  unregisterRule(name: string): this {
    const idx = this.rules.findIndex((r) => r.name === name);
    if (idx >= 0) {
      this.rules.splice(idx, 1);
    }
    return this;
  }

  addExtension(ext: string): this {
    const clean = ext.trim().replace(/^\./, '').toLowerCase();
    if (clean) {
      this.extensions.add(clean);
    }
    return this;
  }

  removeExtension(ext: string): this {
    const clean = ext.trim().replace(/^\./, '').toLowerCase();
    this.extensions.delete(clean);
    return this;
  }

  hasExtension(ext: string): boolean {
    const clean = ext.trim().replace(/^\./, '').toLowerCase();
    return this.extensions.has(clean);
  }

  match(rawText: string): FileLinkMatch[] {
    if (!rawText) {
      return [];
    }
    const text = rawText.length > this.maxScanChars ? rawText.slice(0, this.maxScanChars) : rawText;
    const ctx: FileLinkRuleContext = {
      extensions: this.extensions,
      maxScanChars: this.maxScanChars,
    };
    const pool: { match: FileLinkMatch; priority: number }[] = [];

    for (const m of extractFileUriMatches(text)) {
      pool.push({ match: m, priority: 300 });
    }
    for (const m of extractCompilerTraceMatches(text, this.extensions)) {
      pool.push({ match: m, priority: 200 });
    }
    for (const rule of this.rules) {
      const pri = rule.priority ?? 150;
      for (const m of rule.extract(text, ctx)) {
        pool.push({ match: m, priority: pri });
      }
    }
    for (const m of scanGeneralPaths(text, this.extensions)) {
      pool.push({ match: m, priority: 100 });
    }
    return arbitrateMatches(pool);
  }

  test(rawText: string): boolean {
    return this.match(rawText).length > 0;
  }
}

export function createFileLinkifier(
  options: { extensions?: Iterable<string>; maxScanChars?: number } = {},
): FileLinkifier {
  return new FileLinkifier(options);
}

export const defaultFileLinkifier = createFileLinkifier();

export function matchFileLinks(text: string): FileLinkMatch[] {
  return defaultFileLinkifier.match(text);
}
