import type { ObservedLogicalLine } from '@/platform/terminal-runtime/emulator';
import type { ContentSpanSegment, ReferenceCandidate } from '../types';
import {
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

const PROMPT_PREFIX_RE = /^(?:[$%❯#>]\s|[\w.-]+@[\w.-]+[:\s].*[$%#]\s)/;
const HORIZONTAL_DIVIDER_RE = /^[\s┌┐└┘├┤┬┴┼─━═╭╮╰╯]+$/;
const UNFINISHED_URL_RE = /(?:https?|file):\/\/\S+$/i;
const UNFINISHED_PATH_RE = /(?:~\/|\.{0,2}\/|\/)?(?:[A-Za-z0-9_@+.()[\]-]+\/)+[A-Za-z0-9_@+.()[\]-]*$/;
const COMPLETED_URL_RE = /^https?:\/\/[^/\s]+\/[^\s]*[.,;:!?]$/i;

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
    leftBorderCol = left;
    innerStart = left + 1;
  }

  let right = text.length - 1;
  while (right >= innerStart && isAsciiWhitespace(text.charCodeAt(right))) {
    right -= 1;
  }
  if (right >= innerStart && isBoxBorderChar(text[right]!)) {
    hasRightBorder = true;
    rightBorderCol = right;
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

  return {
    line,
    innerStart,
    innerEnd,
    inner,
    contentStart: innerStart + relStart,
    contentEnd: innerStart + relEnd,
    leadingIndent: relStart,
    hasLeftBorder,
    hasRightBorder,
    leftBorderCol,
    rightBorderCol,
  };
}

function isNearWrapEdge(prev: RowGutter, next: RowGutter): boolean {
  const trailingGap = prev.innerEnd - prev.contentEnd;
  if (prev.hasRightBorder && next.hasRightBorder) {
    return prev.rightBorderCol === next.rightBorderCol && trailingGap <= 2;
  }
  if (prev.line.cols !== undefined && prev.line.cols > 0) {
    return prev.line.text.length >= prev.line.cols - 2;
  }
  if (prev.hasLeftBorder && next.hasLeftBorder && prev.leftBorderCol === next.leftBorderCol) {
    return prev.contentEnd - prev.innerStart >= 32;
  }
  return prev.line.text.length >= 40;
}

function hasMatchingGutter(prev: RowGutter, next: RowGutter, prevTrimmed: string): boolean {
  if (prev.hasLeftBorder !== next.hasLeftBorder) {
    return false;
  }
  if (prev.hasLeftBorder && prev.leftBorderCol !== next.leftBorderCol) {
    return false;
  }
  if (prev.hasRightBorder && next.hasRightBorder && prev.rightBorderCol !== next.rightBorderCol) {
    return false;
  }
  if (!isNearWrapEdge(prev, next)) {
    return false;
  }
  if (!prev.hasLeftBorder && next.leadingIndent !== prev.leadingIndent) {
    const tokenStart = prevTrimmed.search(/\S+$/);
    return tokenStart >= 0 && next.leadingIndent === prev.leadingIndent + tokenStart;
  }
  return true;
}

function extractContinuationTail(
  prevTrimmed: string,
  alreadyInContinuation: boolean,
): string | null {
  if (alreadyInContinuation) {
    const contMatch = /\S+$/.exec(prevTrimmed);
    if (!contMatch || /[.,;:!?]$/.test(contMatch[0])) {
      return null;
    }
    return contMatch[0];
  }
  const tailMatch = UNFINISHED_URL_RE.exec(prevTrimmed) ?? UNFINISHED_PATH_RE.exec(prevTrimmed);
  if (!tailMatch || COMPLETED_URL_RE.test(tailMatch[0])) {
    return null;
  }
  return tailMatch[0];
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
  if (PROMPT_PREFIX_RE.test(nextTrimmed) || !hasMatchingGutter(prev, next, prevTrimmed)) {
    return false;
  }
  const tail = extractContinuationTail(prevTrimmed, alreadyInContinuation);
  if (!tail) {
    return false;
  }
  const nextFirst = nextTrimmed[0]!;
  if (nextFirst === ' ' || nextFirst === '\t' || isBoxBorderChar(nextFirst)) {
    return false;
  }
  return !(tail.startsWith('http') && /^[A-Z][a-z]+\s/.test(nextTrimmed));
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
    if (ovEnd <= ovStart) { continue; }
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
 * Bounded TUI hard-wrap continuation stitcher (#5793 SC-02).
 *
 * Joins up to 4 consecutive rows (max 16 KiB) strictly for candidate
 * extraction without mutating source lines. Emits ONLY candidates that span
 * at least 2 physical/logical rows, each carrying exact per-row
 * `ContentSpanSegment[]` back to its source lines.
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
