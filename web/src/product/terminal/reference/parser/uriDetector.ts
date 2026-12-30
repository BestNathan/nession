import { LinkifyIt } from 'linkify-it';
import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { ReferenceCandidate, UrlCandidateHints } from '../types';
import {
  isBoxDrawingCode,
  isCjkOrFullwidthCode,
  isLeftBoundaryChar,
  isWhitespaceCode,
  MAX_COMMON_SCAN_CHARS,
  spanOf,
} from './constants';
import { decodeFileUri } from './fileUri';

const strictLinkify = new LinkifyIt({
  fuzzyLink: false,
  fuzzyIP: false,
  fuzzyEmail: false,
  maxLength: MAX_COMMON_SCAN_CHARS,
});
strictLinkify.add('mailto:', null);
strictLinkify.add('ftp:', null);
strictLinkify.add('//', null);

const HARD_STOP_CHARS = new Set(['<', '>', '"', "'", '`']);
const TRAILING_PUNCT_CHARS = new Set(['.', ',', ';', ':', '!', '?', '*', '~', '`']);

function hasUnbalancedClose(value: string, openCh: string, closeCh: string): boolean {
  let depth = 0;
  for (let i = 0; i < value.length; i += 1) {
    const ch = value[i];
    if (ch === openCh) {
      depth += 1;
    } else if (ch === closeCh) {
      depth -= 1;
    }
  }
  return depth < 0;
}

function hasOddTrailingChar(value: string, target: string): boolean {
  let count = 0;
  for (let i = 0; i < value.length; i += 1) {
    if (value[i] === target) {
      count += 1;
    }
  }
  return count % 2 === 1;
}

function shouldStopUrlChar(ch: string): boolean {
  const code = ch.charCodeAt(0);
  if (isWhitespaceCode(code) || isBoxDrawingCode(code) || isCjkOrFullwidthCode(code)) {
    return true;
  }
  return HARD_STOP_CHARS.has(ch);
}

/**
 * Linear-time terminal URL trimmer (#5793).
 *
 * Hard-stops before CJK text/punctuation, TUI box-drawing glyphs, whitespace,
 * and quotes. Strips trailing sentence punctuation, Markdown emphasis wrappers,
 * and ONLY unbalanced closing delimiters so balanced Wikipedia/GitHub links
 * like `https://en.wikipedia.org/wiki/Rust_(programming_language)` stay intact.
 */
export function trimTerminalUrl(raw: string): string {
  let end = raw.length;
  for (let i = 0; i < raw.length; i += 1) {
    if (shouldStopUrlChar(raw[i]!)) {
      end = i;
      break;
    }
  }
  let value = raw.slice(0, end);
  while (value.length > 0) {
    const last = value[value.length - 1]!;
    if (TRAILING_PUNCT_CHARS.has(last)) {
      value = value.slice(0, -1);
      continue;
    }
    if (last === ')' && hasUnbalancedClose(value, '(', ')')) {
      value = value.slice(0, -1);
      continue;
    }
    if (last === ']' && hasUnbalancedClose(value, '[', ']')) {
      value = value.slice(0, -1);
      continue;
    }
    if (last === '}' && hasUnbalancedClose(value, '{', '}')) {
      value = value.slice(0, -1);
      continue;
    }
    if (last === '_' && hasOddTrailingChar(value, '_')) {
      value = value.slice(0, -1);
      continue;
    }
    break;
  }
  return value;
}

function parseHttpUrl(raw: string): UrlCandidateHints | null {
  try {
    const parsed = new URL(raw);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      return null;
    }
    if (!parsed.hostname) {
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

/**
 * Tier 2 detector: strict `http(s)://` URLs powered by `linkify-it` with
 * terminal boundary/delimiter trimming.
 */
export function detectUrlCandidates(line: ObservedLogicalLine): ReferenceCandidate[] {
  const text = line.text.length > MAX_COMMON_SCAN_CHARS
    ? line.text.slice(0, MAX_COMMON_SCAN_CHARS)
    : line.text;
  const matches = strictLinkify.match(text);
  if (!matches || matches.length === 0) {
    return [];
  }
  const candidates: ReferenceCandidate[] = [];
  for (const match of matches) {
    const lowerSchema = match.schema.toLowerCase();
    if (lowerSchema !== 'http:' && lowerSchema !== 'https:') {
      continue;
    }
    const rawSlice = text.slice(match.index, match.lastIndex);
    const trimmed = trimTerminalUrl(rawSlice);
    if (!trimmed) { continue; }
    const parsed = parseHttpUrl(trimmed);
    if (!parsed) { continue; }
    candidates.push({
      kind: 'url',
      raw: trimmed,
      span: spanOf(line, match.index, match.index + trimmed.length),
      hints: parsed,
    });
  }
  return candidates;
}

/**
 * Tier 2 detector for plain-text `file:///...` URIs. Emits `kind: 'path'` with
 * `confidence: 'explicit'` so they route to the `files` capability and never
 * open externally as browser URLs.
 */
export function detectPlainFileUris(line: ObservedLogicalLine): ReferenceCandidate[] {
  const text = line.text.length > MAX_COMMON_SCAN_CHARS
    ? line.text.slice(0, MAX_COMMON_SCAN_CHARS)
    : line.text;
  const lower = text.toLowerCase();
  const candidates: ReferenceCandidate[] = [];
  let cursor = 0;

  while (cursor < lower.length) {
    const idx = lower.indexOf('file://', cursor);
    if (idx < 0) { break; }
    if (!isLeftBoundaryChar(text[idx - 1])) {
      cursor = idx + 7;
      continue;
    }
    let end = idx + 7;
    while (end < text.length && !shouldStopUrlChar(text[end]!)) {
      end += 1;
    }
    const trimmed = trimTerminalUrl(text.slice(idx, end));
    const hints = decodeFileUri(trimmed, 'file-uri');
    if (hints) {
      candidates.push({
        kind: 'path',
        raw: trimmed,
        span: spanOf(line, idx, idx + trimmed.length),
        hints,
      });
    }
    cursor = Math.max(idx + 7, end);
  }
  return candidates;
}
