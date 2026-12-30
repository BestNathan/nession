import { isSuffixRightBoundary } from './constants';

export interface ParsedLinkSuffix {
  /** UTF-16 length of the suffix starting at `pathEnd`. */
  readonly length: number;
  readonly line?: number;
  readonly column?: number;
  readonly endLine?: number;
  readonly endColumn?: number;
}

const MAX_SUFFIX_SLICE = 48;
const MAX_LINE_COL = 9_999_999;

const COLON_RANGE_RE = /^:(\d{1,7}):(\d{1,7})-(\d{1,7}):(\d{1,7})/;
const COLON_LINE_RANGE_RE = /^:(\d{1,7})-(\d{1,7})/;
const COLON_LINE_COL_RE = /^:(\d{1,7}):(\d{1,7})/;
const COLON_LINE_RE = /^:(\d{1,7})/;
const PAREN_RANGE_RE = /^\((\d{1,7}),\s?(\d{1,7})-(\d{1,7}),\s?(\d{1,7})\)/;
const PAREN_LINE_COL_RE = /^\((\d{1,7}),\s?(\d{1,7})\)/;
const PAREN_LINE_RE = /^\((\d{1,7})\)/;
const BRACKET_LINE_COL_RE = /^\[(\d{1,7}),\s?(\d{1,7})\]/;
const HASH_ANCHOR_RE = /^#L(\d{1,7})(?:C(\d{1,7}))?(?:-L(\d{1,7})(?:C(\d{1,7}))?)?/i;
const HASH_LINE_RE = /^#(\d{1,7})/;
const TEXTUAL_LINE_RE = /^(?:,\s+line\s+|\s+on\s+line\s+)(\d{1,7})(?:,\s+col(?:umn)?\s+(\d{1,7}))?/i;

function validInt(raw: string | undefined): number | undefined {
  if (!raw) { return undefined; }
  const n = Number.parseInt(raw, 10);
  return Number.isFinite(n) && n >= 1 && n <= MAX_LINE_COL ? n : undefined;
}

function buildSuffix(
  length: number,
  line: number | undefined,
  extra: { column?: number; endLine?: number; endColumn?: number } = {},
): ParsedLinkSuffix | null {
  if (line === undefined) { return null; }
  return {
    length,
    line,
    ...(extra.column !== undefined ? { column: extra.column } : {}),
    ...(extra.endLine !== undefined ? { endLine: extra.endLine } : {}),
    ...(extra.endColumn !== undefined ? { endColumn: extra.endColumn } : {}),
  };
}

function parseColonSuffix(slice: string): ParsedLinkSuffix | null {
  const full = COLON_RANGE_RE.exec(slice);
  if (full && isSuffixRightBoundary(slice[full[0].length])) {
    return buildSuffix(full[0].length, validInt(full[1]), {
      column: validInt(full[2]),
      endLine: validInt(full[3]),
      endColumn: validInt(full[4]),
    });
  }
  const lineCol = COLON_LINE_COL_RE.exec(slice);
  if (lineCol && isSuffixRightBoundary(slice[lineCol[0].length])) {
    return buildSuffix(lineCol[0].length, validInt(lineCol[1]), {
      column: validInt(lineCol[2]),
    });
  }
  const lineRange = COLON_LINE_RANGE_RE.exec(slice);
  if (lineRange && isSuffixRightBoundary(slice[lineRange[0].length])) {
    return buildSuffix(lineRange[0].length, validInt(lineRange[1]), {
      endLine: validInt(lineRange[2]),
    });
  }
  const lineOnly = COLON_LINE_RE.exec(slice);
  if (lineOnly && isSuffixRightBoundary(slice[lineOnly[0].length])) {
    return buildSuffix(lineOnly[0].length, validInt(lineOnly[1]));
  }
  return null;
}

function parseParenSuffix(slice: string): ParsedLinkSuffix | null {
  const full = PAREN_RANGE_RE.exec(slice);
  if (full && isSuffixRightBoundary(slice[full[0].length])) {
    return buildSuffix(full[0].length, validInt(full[1]), {
      column: validInt(full[2]),
      endLine: validInt(full[3]),
      endColumn: validInt(full[4]),
    });
  }
  const lineCol = PAREN_LINE_COL_RE.exec(slice);
  if (lineCol && isSuffixRightBoundary(slice[lineCol[0].length])) {
    return buildSuffix(lineCol[0].length, validInt(lineCol[1]), {
      column: validInt(lineCol[2]),
    });
  }
  const lineOnly = PAREN_LINE_RE.exec(slice);
  if (lineOnly && isSuffixRightBoundary(slice[lineOnly[0].length])) {
    return buildSuffix(lineOnly[0].length, validInt(lineOnly[1]));
  }
  return null;
}

function parseHashSuffix(slice: string): ParsedLinkSuffix | null {
  const anchor = HASH_ANCHOR_RE.exec(slice);
  if (anchor && isSuffixRightBoundary(slice[anchor[0].length])) {
    return buildSuffix(anchor[0].length, validInt(anchor[1]), {
      column: validInt(anchor[2]),
      endLine: validInt(anchor[3]),
      endColumn: validInt(anchor[4]),
    });
  }
  const simple = HASH_LINE_RE.exec(slice);
  if (simple && isSuffixRightBoundary(slice[simple[0].length])) {
    return buildSuffix(simple[0].length, validInt(simple[1]));
  }
  return null;
}

/**
 * Parse optional VS Code–grade line/column/range suffixes immediately following
 * a path token at `pathEnd`. Operates on a bounded 48-char slice (O(1)).
 */
export function parseLinkSuffix(text: string, pathEnd: number): ParsedLinkSuffix | null {
  if (pathEnd >= text.length) {
    return null;
  }
  const ch = text[pathEnd];
  const slice = text.slice(pathEnd, Math.min(text.length, pathEnd + MAX_SUFFIX_SLICE));

  if (ch === ':') {
    return parseColonSuffix(slice);
  }
  if (ch === '(') {
    return parseParenSuffix(slice);
  }
  if (ch === '[') {
    const bracket = BRACKET_LINE_COL_RE.exec(slice);
    if (bracket && isSuffixRightBoundary(slice[bracket[0].length])) {
      return buildSuffix(bracket[0].length, validInt(bracket[1]), {
        column: validInt(bracket[2]),
      });
    }
    return null;
  }
  if (ch === '#') {
    return parseHashSuffix(slice);
  }
  if (ch === ',' || ch === ' ') {
    const textual = TEXTUAL_LINE_RE.exec(slice);
    if (textual && isSuffixRightBoundary(slice[textual[0].length])) {
      return buildSuffix(textual[0].length, validInt(textual[1]), {
        column: validInt(textual[2]),
      });
    }
  }
  return null;
}
