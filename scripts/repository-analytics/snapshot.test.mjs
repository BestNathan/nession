import { test } from 'node:test';
import assert from 'node:assert/strict';
import { datesBetween, summarizeInventory, canonicalJson, payloadDigest } from './snapshot.mjs';

test('physical extension groups reconcile without interpreting suffixes as languages', () => {
  const files = [{path: 'a.rs', extension: '.rs', kind: 'text', size: 3, lines: {physical: 2, blank: 1}}, {path: 'b.rs', extension: '.rs', kind: 'binary', size: 8, lines: null}, {path: 'Makefile', extension: null, kind: 'text', size: 1, lines: {physical: 1, blank: 0}}, {path: null, extension: null, kind: 'text', size: 2, lines: {physical: 1, blank: 0}}];
  const totals = {tracked_entries: 4, blob_bytes: 14, physical_lines: 4, blank_lines: 1, by_kind: {text: 3}};
  const result = summarizeInventory({files, totals});
  assert.equal(result.by_extension.length, 3);
  assert.deepEqual(result.by_extension.find(g => g.extension === '.rs'), {category: 'extension', extension: '.rs', entries: 2, text_files: 1, blob_bytes: 11, physical_lines: 2, blank_lines: 1});
  assert.throws(() => summarizeInventory({files, totals: {...totals, physical_lines: 5}}), /reconcile/);
});

test('canonical hash ignores object insertion order but not array order or values', () => {
  assert.equal(canonicalJson({b: 1, a: {y: null, x: 2}}), '{"a":{"x":2,"y":null},"b":1}');
  assert.equal(payloadDigest({a: 1, b: 2}), payloadDigest({b: 2, a: 1}));
  assert.notEqual(payloadDigest([1, 2]), payloadDigest([2, 1]));
  assert.throws(() => canonicalJson({x: NaN}), /unsupported/);
  assert.throws(() => canonicalJson({x: undefined}), /unsupported/);
});

test('closed daily range validation, leap day, and resource budget', () => {
  const now = Date.parse('2026-12-03T16:00:00Z');
  assert.deepEqual(datesBetween('2024-02-28', '2024-03-01', now), ['2024-02-28', '2024-02-29', '2024-03-01']);
  assert.throws(() => datesBetween('2026-12-03', '2026-12-04', now), /closed/);
  assert.throws(() => datesBetween('2026-12-03', '2026-12-02', now), /ascending/);
  assert.throws(() => datesBetween('2026-01-01', '2026-12-02', now), /budget/);
});
