import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import { normalizeTerminalFilePath } from '@/product/terminal/workspaceFileLinks';
import type {
  ContentSpan,
  Osc8CandidateHints,
  PathCandidateHints,
  ReferenceCandidate,
  UrlCandidateHints,
} from './types';

export const MAX_COMMON_SCAN_CHARS = 16 * 1024;

/**
 * Pure linear/bounded lexical URL pattern — rejects non-http(s) schemes such
 * as `javascript:`, `data:`, `file:`, and `vbscript:`.
 */
const URL_PATTERN = /\bhttps?:\/\/[^\s<>"'`)\]}]+/gi;

/**
 * Path token matching workspace paths, relative (`./`, `../`), absolute (`/`),
 * and home-rooted dotfiles (`~/.claude/settings.json`, `.claude/settings.json`,
 * `.mcp.json`, `CLAUDE.md`) with optional `:line[:column]`.
 */
const PATH_TOKEN_PATTERN =
  /(?:^|[\s('"`[<])((?:~\/|\.{0,2}\/|\/)?(?:[A-Za-z0-9_.-]+\/)*[A-Za-z0-9_.-]*\.[A-Za-z][A-Za-z0-9_+-]*(?::\d{1,7}(?::\d{1,7})?)?)(?=$|[\s'"`\]>},;:])/g;

const PATH_PARSE_PATTERN =
  /^((?:~\/|\.{0,2}\/|\/)?(?:[A-Za-z0-9_.-]+\/)*[A-Za-z0-9_.-]*\.[A-Za-z][A-Za-z0-9_+-]*)(?::(\d{1,7})(?::(\d{1,7}))?)?$/;

const BARE_NAMED_FILES = new Set(['CLAUDE.md', 'Makefile', 'Dockerfile']);
const NAMED_FILE_PATTERN = /(?:^|[\s('"`[<])(CLAUDE\.md)(?=$|[\s'"`\]>},;:])/g;

function spanOf(line: ObservedLogicalLine, start: number, end: number): ContentSpan {
  return {
    buffer: line.buffer,
    generation: line.generation,
    logicalLineId: line.logicalLineId,
    revision: line.revision,
    startBufferLine: line.startBufferLine,
    endBufferLine: line.endBufferLine,
    start,
    end,
  };
}

function trimTrailingPunctuation(raw: string): string {
  let value = raw;
  while (value.length > 0 && /[.,;:!?]$/.test(value)) {
    value = value.slice(0, -1);
  }
  return value;
}

function parseHttpUrl(raw: string): { url: string; protocol: 'http:' | 'https:'; hostname: string } | null {
  try {
    const parsed = new URL(raw);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      return null;
    }
    return {
      url: raw,
      protocol: parsed.protocol,
      hostname: parsed.hostname,
    };
  } catch {
    return null;
  }
}

export function recognizeOsc8(line: ObservedLogicalLine): ReferenceCandidate[] {
  const limit = Math.min(line.text.length, MAX_COMMON_SCAN_CHARS);
  const candidates: ReferenceCandidate[] = [];
  for (const osc of line.osc8Spans) {
    if (osc.start < 0 || osc.end <= osc.start || osc.start >= limit) {
      continue;
    }
    const end = Math.min(osc.end, limit);
    const parsed = parseHttpUrl(osc.uri);
    if (!parsed) {
      continue;
    }
    const hints: Osc8CandidateHints = {
      uri: parsed.url,
      protocol: parsed.protocol,
      hostname: parsed.hostname,
      ...(osc.id ? { id: osc.id } : {}),
    };
    candidates.push({
      kind: 'osc8',
      raw: line.text.slice(osc.start, end),
      span: spanOf(line, osc.start, end),
      hints,
    });
  }
  return candidates;
}

export function recognizeUrls(line: ObservedLogicalLine): ReferenceCandidate[] {
  const text = line.text.length > MAX_COMMON_SCAN_CHARS
    ? line.text.slice(0, MAX_COMMON_SCAN_CHARS)
    : line.text;
  const candidates: ReferenceCandidate[] = [];
  URL_PATTERN.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = URL_PATTERN.exec(text)) !== null) {
    const trimmed = trimTrailingPunctuation(match[0]);
    const parsed = parseHttpUrl(trimmed);
    if (!parsed) { continue; }
    const start = match.index;
    const end = start + trimmed.length;
    const hints: UrlCandidateHints = parsed;
    candidates.push({
      kind: 'url',
      raw: trimmed,
      span: spanOf(line, start, end),
      hints,
    });
  }
  return candidates;
}

function toPathCandidate(
  line: ObservedLogicalLine,
  rawToken: string,
  start: number,
): ReferenceCandidate | null {
  if (rawToken.startsWith('http://') || rawToken.startsWith('https://')) {
    return null;
  }
  // Reject bare numeric/semver tokens like `1.2.3` or `v1.0.0`.
  if (/^v?\d+(?:\.\d+)+$/.test(rawToken)) {
    return null;
  }
  const parsed = PATH_PARSE_PATTERN.exec(rawToken);
  if (!parsed) {
    return null;
  }
  const rawPath = parsed[1] ?? '';
  const isHomePath = rawPath.startsWith('~/');
  const isAbsolute = rawPath.startsWith('/');
  const normalizedBody = isHomePath
    ? `~/${normalizeTerminalFilePath(rawPath.slice(2))}`
    : normalizeTerminalFilePath(rawPath);
  if (!normalizedBody || normalizedBody === '/' || normalizedBody === '~/' || normalizedBody.endsWith('/')) {
    return null;
  }
  const lineNum = parsed[2] ? Number.parseInt(parsed[2], 10) : undefined;
  const colNum = parsed[3] ? Number.parseInt(parsed[3], 10) : undefined;
  const hints: PathCandidateHints = {
    rawPath,
    normalizedPath: normalizedBody,
    ...(lineNum !== undefined && Number.isFinite(lineNum) && lineNum >= 1 ? { line: lineNum } : {}),
    ...(colNum !== undefined && Number.isFinite(colNum) && colNum >= 1 ? { column: colNum } : {}),
    isAbsolute,
    isHomePath,
  };
  return {
    kind: 'path',
    raw: rawToken,
    span: spanOf(line, start, start + rawToken.length),
    hints,
  };
}

export function recognizePaths(line: ObservedLogicalLine): ReferenceCandidate[] {
  const text = line.text.length > MAX_COMMON_SCAN_CHARS
    ? line.text.slice(0, MAX_COMMON_SCAN_CHARS)
    : line.text;
  const candidates: ReferenceCandidate[] = [];
  PATH_TOKEN_PATTERN.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = PATH_TOKEN_PATTERN.exec(text)) !== null) {
    const token = match[1];
    if (!token) { continue; }
    const offsetInMatch = match[0].indexOf(token);
    if (offsetInMatch < 0) { continue; }
    const candidate = toPathCandidate(line, token, match.index + offsetInMatch);
    if (candidate) {
      candidates.push(candidate);
    }
  }
  NAMED_FILE_PATTERN.lastIndex = 0;
  while ((match = NAMED_FILE_PATTERN.exec(text)) !== null) {
    const token = match[1];
    if (!token || !BARE_NAMED_FILES.has(token)) { continue; }
    const start = match.index + match[0].indexOf(token);
    if (candidates.some((c) => c.span.start <= start && c.span.end >= start + token.length)) {
      continue;
    }
    const candidate = toPathCandidate(line, token, start);
    if (candidate) {
      candidates.push(candidate);
    }
  }
  return candidates;
}

function overlaps(a: ContentSpan, b: ContentSpan): boolean {
  return a.start < b.end && b.start < a.end;
}

/**
 * Emit reusable common syntax candidates (`osc8`, `url`, `path`), resolving
 * ambiguous overlaps by preferring the longest valid common token.
 * Tie-break favors `osc8 > url > path` because an OSC 8 URI carries explicit
 * sender intent and a full URL subsumes its path segment.
 */
export function recognizeCommonCandidates(line: ObservedLogicalLine): ReferenceCandidate[] {
  const priority: Record<ReferenceCandidate['kind'], number> = {
    osc8: 3,
    url: 2,
    path: 1,
  };
  const all = [
    ...recognizeOsc8(line),
    ...recognizeUrls(line),
    ...recognizePaths(line),
  ];
  all.sort((a, b) => {
    const lenDiff = (b.span.end - b.span.start) - (a.span.end - a.span.start);
    if (lenDiff !== 0) { return lenDiff; }
    const priDiff = priority[b.kind] - priority[a.kind];
    if (priDiff !== 0) { return priDiff; }
    return a.span.start - b.span.start;
  });

  const accepted: ReferenceCandidate[] = [];
  for (const candidate of all) {
    if (accepted.some((existing) => overlaps(existing.span, candidate.span))) {
      continue;
    }
    accepted.push(candidate);
  }
  accepted.sort((a, b) => a.span.start - b.span.start);
  return accepted;
}
