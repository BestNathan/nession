// Compact, path-independent per-line map. One byte per physical line:
//   bits 0-1  line kind: 0 code, 1 comment_only, 2 blank, 3 unknown
//   bit  2    inline comment attached to a code line
//   bits 3-4  product-file purpose state: 0 product, 1 test, 2 unclassified
//   bits 5-7  reserved, must be zero
// Path classification is applied by the consumer; the map itself is a pure
// function of the immutable blob, the language and the pinned parser.
export const LINE_MAP_VERSION = 'line-map-v1';
export const KIND_NAMES = Object.freeze(['code', 'comment_only', 'blank', 'unknown']);
export const KIND_CODES = Object.freeze({ code: 0, comment_only: 1, blank: 2, unknown: 3 });
export const PURPOSE_STATE = Object.freeze({ product: 0, test: 1, unclassified: 2 });
const MAX_PHYSICAL = 2 * 1024 * 1024;

export function lineKindName(byte) {
  const kind = byte & 0b11;
  return KIND_NAMES[kind];
}

export function lineHasInlineComment(byte) {
  return (byte & 0b100) !== 0;
}

export function linePurposeState(byte) {
  return (byte >> 3) & 0b11;
}

// Derive the primary line purpose from the file classification and the
// path-independent purpose state. This is the single owner of the mapping;
// semantic collection and semantic flow both consume it.
export function linePurpose(classification, byte) {
  if (classification.purpose !== 'product') return classification.purpose;
  const state = linePurposeState(byte);
  if (state === PURPOSE_STATE.test) return 'test';
  if (state === PURPOSE_STATE.unclassified) return 'unclassified';
  return 'product';
}

export function encodeLineByte({ kind, inline_comment = false, purposeState = 0 }) {
  const code = KIND_CODES[kind];
  if (code === undefined) throw Error('invalid line kind');
  if (typeof inline_comment !== 'boolean') throw Error('invalid inline comment flag');
  if (!Number.isSafeInteger(purposeState) || purposeState < 0 || purposeState > 2) throw Error('invalid line purpose state');
  return code | (inline_comment ? 0b100 : 0) | (purposeState << 3);
}

// Debug/test projection of a compact map. Production aggregation consumes the
// bytes directly; this wrapper exists so fixtures can assert human-readable
// keys without becoming a second fact owner.
export function decodeLines(map) {
  const lines = [];
  for (let i = 0; i < map.length; i++) {
    lines.push({
      line: i + 1,
      kind: lineKindName(map[i]),
      inline_comment: lineHasInlineComment(map[i]),
      purposeState: linePurposeState(map[i]),
    });
  }
  return lines;
}

export function summarizeLineMap(map) {
  const counts = { physical: map.length, code: 0, comment_only: 0, blank: 0, unknown: 0, inline_comment: 0 };
  for (let i = 0; i < map.length; i++) {
    const byte = map[i];
    if ((byte & 0b11100000) !== 0 || linePurposeState(byte) === 3) throw Error('invalid compact line map byte');
    counts[lineKindName(byte)]++;
    if (lineHasInlineComment(byte)) counts.inline_comment++;
  }
  return counts;
}

// Iterate maximal runs of identical bytes. Aggregation and flow accounting
// count runs instead of allocating a per-line object.
export function forEachRun(map, visit) {
  if (!(map instanceof Uint8Array)) throw Error('compact line map must be bytes');
  let start = 0;
  while (start < map.length) {
    const byte = map[start];
    let end = start + 1;
    while (end < map.length && map[end] === byte) end++;
    visit(byte, start, end);
    start = end;
  }
}

export function validateLineMap(map, expectedPhysical) {
  if (!(map instanceof Uint8Array)) throw Error('compact line map must be bytes');
  if (map.length !== expectedPhysical) throw Error('compact line map length does not reconcile with physical lines');
  if (map.length > MAX_PHYSICAL) throw Error('compact line map exceeds input budget');
  for (let i = 0; i < map.length; i++) {
    if ((map[i] & 0b11100000) !== 0 || linePurposeState(map[i]) === 3) throw Error('invalid compact line map byte');
  }
  return map;
}
