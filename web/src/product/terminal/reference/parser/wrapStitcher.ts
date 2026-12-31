import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { ContentSpanSegment, ReferenceCandidate } from '../types';
import {
  displayWidthOf,
  isAsciiWhitespace,
  isBoxBorderChar,
  MAX_STITCH_CHARS,
  MAX_STITCH_ROWS,
} from './constants';
import { detectLocalPathCandidates } from './localPathDetector';
import { detectPlainFileUris, detectUrlCandidates } from './uriDetector';

interface RowGutter {
  readonly line: ObservedLogicalLine;
  readonly innerStart: number;
  readonly innerEnd: number;
  readonly inner: string;
  readonly contentStart: number;
  readonly contentEnd: number;
  readonly leadingIndent: number;
  readonly leadingIndentCols: number;
  readonly contentWidth: number;
  readonly lineDisplayWidth: number;
  readonly hasLeftBorder: boolean;
  readonly hasRightBorder: boolean;
  readonly leftBorderCol: number;
  readonly rightBorderCol: number;
}

interface StitchedPiece {
  readonly virtualStart: number;
  readonly virtualEnd: number;
  readonly line: ObservedLogicalLine;
  readonly sourceOffset: number;
}

const PROMPT_PREFIX_RE =
  /^(?:[$%❯#>]\s|[\w.-]+@[\w.-]+[:\s].*[$%#❯>]\s|(?:bash|sh|zsh|fish|dash|ash|ksh)(?:-[\d.]+)?[$%#]\s|\([^)]+\)\s*[$%#❯>]\s)/;
const NEW_TOKEN_PREFIX_RE = /^(?:(?:https?|file):\/\/|~\/|\.{1,2}\/|[A-Za-z]:[\\/])/;
const HORIZONTAL_DIVIDER_RE = /^[\s┌┐└┘├┤┬┴┼─━═╭╮╰╯]+$/;
const UNFINISHED_URL_RE = /(?:https?|file):\/\/\S+$/i;
const UNFINISHED_URL_BREAK_RE = /(?:https?|file):\/\/\S*[/?&=_-]$/i;
const UNFINISHED_PATH_RE = /(?:~\/|\.{0,2}\/|\/|[A-Za-z]:[\\/])?(?:[A-Za-z0-9_@+.()[\]\u3400-\u9fff-]+[\\/])+[A-Za-z0-9_@+.()[\]\u3400-\u9fff:-]*$/;
const UNFINISHED_SLASH_PATH_RE = /(?:~\/|\.{0,2}\/|\/|[A-Za-z]:[\\/])?(?:[A-Za-z0-9_@+.()[\]\u3400-\u9fff-]+[\\/])+$/;
const SPLIT_BEFORE_SLASH_TAIL_RE = /(?:~\/|\.{0,2}\/|\/)?[A-Za-z0-9_@+.()[\]\u3400-\u9fff-]+(?:[\\/][A-Za-z0-9_@+.()[\]\u3400-\u9fff-]+)*$/;
const SPLIT_LOCATION_CONT_RE = /^:\d{1,7}(?::\d{1,7})?(?:\b|$)/;
const SPLIT_SLASH_CONT_RE = /^\/[A-Za-z0-9_@+.()[\]\u3400-\u9fff:-]/;
const LIST_BULLET_PREFIX_RE = /^(\s*(?:[-*•●▸▪→►‣⁃]|\d+[.)])\s+)/;
const COMPLETED_URL_RE = /^https?:\/\/[^/\s]+\/[^\s]*[.,;:!?]$/i;

function rowDisplayWidth(line: ObservedLogicalLine): number {
  return line.displayWidth !== undefined ? line.displayWidth : displayWidthOf(line.text);
}

function parseRowGutter(line: ObservedLogicalLine): RowGutter {
  const text = line.text;
  let innerStart = 0;
  let innerEnd = text.length;
  let hasLeftBorder = false;
  let hasRightBorder = false;
  let leftBorderCol = -1;
  let rightBorderCol = -1;

  let left = 0;
  while (left < text.length && isAsciiWhitespace(text.charCodeAt(left))) {
    left += 1;
  }
  if (left < text.length && isBoxBorderChar(text[left]!)) {
    hasLeftBorder = true;
    leftBorderCol = displayWidthOf(text.slice(0, left));
    innerStart = left + 1;
  }

  let right = text.length - 1;
  while (right >= innerStart && isAsciiWhitespace(text.charCodeAt(right))) {
    right -= 1;
  }
  if (right >= innerStart && isBoxBorderChar(text[right]!)) {
    hasRightBorder = true;
    rightBorderCol = displayWidthOf(text.slice(0, right));
    innerEnd = right;
  }

  const inner = text.slice(innerStart, innerEnd);
  let relStart = 0;
  while (relStart < inner.length && isAsciiWhitespace(inner.charCodeAt(relStart))) {
    relStart += 1;
  }
  let relEnd = inner.length;
  while (relEnd > relStart && isAsciiWhitespace(inner.charCodeAt(relEnd - 1))) {
    relEnd -= 1;
  }

  const content = text.slice(innerStart + relStart, innerStart + relEnd);
  return {
    line,
    innerStart,
    innerEnd,
    inner,
    contentStart: innerStart + relStart,
    contentEnd: innerStart + relEnd,
    leadingIndent: relStart,
    leadingIndentCols: displayWidthOf(inner.slice(0, relStart)),
    contentWidth: displayWidthOf(content),
    lineDisplayWidth: rowDisplayWidth(line),
    hasLeftBorder,
    hasRightBorder,
    leftBorderCol,
    rightBorderCol,
  };
}

function hasStrongContinuationBreak(prevTrimmed: string, nextTrimmed: string): boolean {
  if (UNFINISHED_URL_BREAK_RE.test(prevTrimmed)) {
    return true;
  }
  if (UNFINISHED_URL_RE.test(prevTrimmed) && !COMPLETED_URL_RE.test(prevTrimmed) && /^[/?&#]/.test(nextTrimmed)) {
    return true;
  }
  if (UNFINISHED_SLASH_PATH_RE.test(prevTrimmed)) {
    return true;
  }
  if (SPLIT_BEFORE_SLASH_TAIL_RE.test(prevTrimmed) && SPLIT_SLASH_CONT_RE.test(nextTrimmed)) {
    return true;
  }
  if (SPLIT_BEFORE_SLASH_TAIL_RE.test(prevTrimmed) && SPLIT_LOCATION_CONT_RE.test(nextTrimmed)) {
    return true;
  }
  return false;
}

function isNearWrapEdge(
  prev: RowGutter,
  next: RowGutter,
  prevTrimmed: string,
  nextTrimmed: string,
): boolean {
  const trailingGap = displayWidthOf(prev.line.text.slice(prev.contentEnd, prev.innerEnd));
  if (prev.hasRightBorder && next.hasRightBorder) {
    return Math.abs(prev.rightBorderCol - next.rightBorderCol) <= 1 && trailingGap <= 2;
  }
  if (prev.line.cols !== undefined && prev.line.cols > 0) {
    if (prev.lineDisplayWidth >= prev.line.cols - 2) {
      return true;
    }
    // Support narrow TUI panels wrapping strictly below terminal.cols without right border.
    return prev.lineDisplayWidth >= 24 && hasStrongContinuationBreak(prevTrimmed, nextTrimmed);
  }
  if (prev.hasLeftBorder && next.hasLeftBorder && prev.leftBorderCol === next.leftBorderCol) {
    return prev.contentWidth >= 24;
  }
  return prev.lineDisplayWidth >= 40 || (prev.lineDisplayWidth >= 24 && hasStrongContinuationBreak(prevTrimmed, nextTrimmed));
}

function isAllowedContinuationIndent(prev: RowGutter, next: RowGutter, prevTrimmed: string): boolean {
  if (next.leadingIndentCols === prev.leadingIndentCols) {
    return true;
  }
  // Standard tmux/CLI wrap back to column 0.
  if (next.leadingIndentCols === 0) {
    return true;
  }
  // Hanging 2- or 4-space continuation indent.
  if (
    next.leadingIndentCols === prev.leadingIndentCols + 2 ||
    next.leadingIndentCols === prev.leadingIndentCols + 4
  ) {
    return true;
  }
  // List/bullet content alignment.
  const bulletMatch = LIST_BULLET_PREFIX_RE.exec(prev.inner);
  if (bulletMatch) {
    const bulletCols = displayWidthOf(bulletMatch[1]!);
    if (next.leadingIndentCols === bulletCols) {
      return true;
    }
  }
  // Token-start alignment.
  const tokenStart = prevTrimmed.search(/\S+$/);
  if (tokenStart >= 0) {
    const tokenCols = displayWidthOf(prevTrimmed.slice(0, tokenStart));
    if (next.leadingIndentCols === prev.leadingIndentCols + tokenCols) {
      return true;
    }
  }
  return false;
}

function hasMatchingGutter(
  prev: RowGutter,
  next: RowGutter,
  prevTrimmed: string,
  nextTrimmed: string,
): boolean {
  if (prev.hasLeftBorder !== next.hasLeftBorder) {
    return false;
  }
  if (prev.hasLeftBorder && prev.leftBorderCol !== next.leftBorderCol) {
    return false;
  }
  if (prev.hasRightBorder && next.hasRightBorder && Math.abs(prev.rightBorderCol - next.rightBorderCol) > 1) {
    return false;
  }
  if (!isNearWrapEdge(prev, next, prevTrimmed, nextTrimmed)) {
    return false;
  }
  if (!prev.hasLeftBorder) {
    return isAllowedContinuationIndent(prev, next, prevTrimmed);
  }
  return true;
}

function extractContinuationTail(
  prevTrimmed: string,
  nextTrimmed: string,
  alreadyInContinuation: boolean,
): string | null {
  if (alreadyInContinuation) {
    const contMatch = /\S+$/.exec(prevTrimmed);
    if (!contMatch || /[.,;:!?]$/.test(contMatch[0])) {
      return null;
    }
    if (SPLIT_LOCATION_CONT_RE.test(nextTrimmed) || !/^[A-Z][a-z]+\s/.test(nextTrimmed)) {
      return contMatch[0];
    }
    return null;
  }
  const urlOrPath = UNFINISHED_URL_RE.exec(prevTrimmed) ?? UNFINISHED_PATH_RE.exec(prevTrimmed);
  if (urlOrPath && !COMPLETED_URL_RE.test(urlOrPath[0])) {
    return urlOrPath[0];
  }
  if (SPLIT_SLASH_CONT_RE.test(nextTrimmed) || SPLIT_LOCATION_CONT_RE.test(nextTrimmed)) {
    const splitMatch = SPLIT_BEFORE_SLASH_TAIL_RE.exec(prevTrimmed);
    if (splitMatch) {
      return splitMatch[0];
    }
  }
  return null;
}

function isValidContinuation(
  prev: RowGutter,
  next: RowGutter,
  alreadyInContinuation: boolean,
): boolean {
  if (prev.line.buffer !== next.line.buffer || prev.line.generation !== next.line.generation) {
    return false;
  }
  if (next.line.startBufferLine !== prev.line.endBufferLine + 1) {
    return false;
  }
  if (prev.contentEnd <= prev.contentStart || next.contentEnd <= next.contentStart) {
    return false;
  }
  const prevTrimmed = prev.line.text.slice(prev.contentStart, prev.contentEnd);
  const nextTrimmed = next.line.text.slice(next.contentStart, next.contentEnd);
  if (HORIZONTAL_DIVIDER_RE.test(prevTrimmed) || HORIZONTAL_DIVIDER_RE.test(nextTrimmed)) {
    return false;
  }
  if (PROMPT_PREFIX_RE.test(nextTrimmed) || NEW_TOKEN_PREFIX_RE.test(nextTrimmed) || !hasMatchingGutter(prev, next, prevTrimmed, nextTrimmed)) {
    return false;
  }
  const tail = extractContinuationTail(prevTrimmed, nextTrimmed, alreadyInContinuation);
  if (!tail) {
    return false;
  }
  const nextFirst = nextTrimmed[0]!;
  if (nextFirst === ' ' || nextFirst === '\t' || isBoxBorderChar(nextFirst)) {
    return false;
  }
  if (/^[A-Z][a-z]+\s/.test(nextTrimmed)) {
    return false;
  }
  return true;
}

function mapVirtualRangeToSegments(
  pieces: readonly StitchedPiece[],
  vStart: number,
  vEnd: number,
): ContentSpanSegment[] {
  const segments: ContentSpanSegment[] = [];
  for (const piece of pieces) {
    const ovStart = Math.max(vStart, piece.virtualStart);
    const ovEnd = Math.min(vEnd, piece.virtualEnd);
    if (ovEnd <= ovStart) {
      continue;
    }
    const start = piece.sourceOffset + (ovStart - piece.virtualStart);
    const end = piece.sourceOffset + (ovEnd - piece.virtualStart);
    segments.push({
      logicalLineId: piece.line.logicalLineId,
      revision: piece.line.revision,
      startBufferLine: piece.line.startBufferLine,
      endBufferLine: piece.line.endBufferLine,
      start,
      end,
    });
  }
  return segments;
}

function buildStitchedWindow(gutters: readonly RowGutter[]): {
  virtualText: string;
  pieces: StitchedPiece[];
} {
  let virtualText = '';
  const pieces: StitchedPiece[] = [];
  for (const g of gutters) {
    const slice = g.line.text.slice(g.contentStart, g.contentEnd);
    const vStart = virtualText.length;
    virtualText += slice;
    pieces.push({
      virtualStart: vStart,
      virtualEnd: virtualText.length,
      line: g.line,
      sourceOffset: g.contentStart,
    });
  }
  return { virtualText, pieces };
}

/**
 * Bounded TUI & tmux hard-wrap continuation stitcher (#5793 SC-02, #5828 SC-04).
 *
 * Joins up to 8 consecutive rows (max 16 KiB) using display-column widths
 * (handling CJK/emoji accurately), tmux col-0/hanging/bullet indents, narrow
 * TUI inner wrap widths, CJK path segments, and splits before `/` or across
 * `:line:col`. Emits ONLY candidates spanning at least 2 rows.
 */
export function stitchWrappedCandidates(
  lines: readonly ObservedLogicalLine[],
): ReferenceCandidate[] {
  if (lines.length < 2) {
    return [];
  }
  const gutters = lines.map(parseRowGutter);
  const stitchedCandidates: ReferenceCandidate[] = [];
  let i = 0;

  while (i < gutters.length - 1) {
    const group: RowGutter[] = [gutters[i]!];
    let totalChars = group[0]!.contentEnd - group[0]!.contentStart;

    let j = i;
    while (j < gutters.length - 1 && group.length < MAX_STITCH_ROWS) {
      const prev = gutters[j]!;
      const next = gutters[j + 1]!;
      const nextLen = next.contentEnd - next.contentStart;
      if (totalChars + nextLen > MAX_STITCH_CHARS) {
        break;
      }
      if (!isValidContinuation(prev, next, group.length >= 2)) {
        break;
      }
      group.push(next);
      totalChars += nextLen;
      j += 1;
    }

    if (group.length < 2) {
      i += 1;
      continue;
    }

    const { virtualText, pieces } = buildStitchedWindow(group);
    const baseLine = group[0]!.line;
    const virtualLine: ObservedLogicalLine = {
      ...baseLine,
      text: virtualText,
      osc8Spans: [],
    };
    const found = [
      ...detectUrlCandidates(virtualLine),
      ...detectPlainFileUris(virtualLine),
      ...detectLocalPathCandidates(virtualLine),
    ];

    for (const candidate of found) {
      const segments = mapVirtualRangeToSegments(pieces, candidate.span.start, candidate.span.end);
      if (segments.length < 2) {
        continue;
      }
      const firstSeg = segments[0]!;
      const lastSeg = segments[segments.length - 1]!;
      stitchedCandidates.push({
        ...candidate,
        span: {
          buffer: baseLine.buffer,
          generation: baseLine.generation,
          logicalLineId: firstSeg.logicalLineId,
          revision: firstSeg.revision,
          startBufferLine: firstSeg.startBufferLine,
          endBufferLine: lastSeg.endBufferLine,
          start: firstSeg.start,
          end: firstSeg.end,
          segments,
        },
      });
    }

    i = j + 1;
  }

  return stitchedCandidates;
}
