import { test } from 'node:test';
import assert from 'node:assert/strict';
import { classifyPath, partitionLines, summarizeLines, summarizeSemantic } from './semantic.mjs';

test('path dimensions are orthogonal and unowned scripts remain unclassified', () => {
  assert.equal(classifyPath('crates/a/src/lib.rs').purpose, 'product');
  assert.equal(classifyPath('web/src/foo.test.ts').purpose, 'test');
  assert.equal(classifyPath('gates/checks/abc-selftest.sh').tags[0], 'gate_selftest');
  assert.equal(classifyPath('gates/checks/abc.sh').purpose, 'gate');
  assert.equal(classifyPath('scripts/unknown.mjs').purpose, 'unclassified');
  assert.equal(classifyPath('scripts/acceptance-foo.mjs').purpose, 'automation');
  const generated = classifyPath('web/src/generated/protocol.ts');
  assert.equal(generated.origin, 'generated'); assert.equal(generated.purpose, 'product');
  assert.equal(classifyPath('pages/package-lock.json').content_kind, 'configuration');
  assert.equal(classifyPath('script', '#!/usr/bin/env bash\n').language, 'Shell');
  assert.equal(classifyPath(null).purpose, 'unclassified');
});

test('parser ranges distinguish inline comments, strings, blank and test lines', () => {
  const text = 'let s = "// literal"; // inline\r\n/* block\r\n\r\nend */\r\n#[cfg(test)]\r\nmod tests {\r\n  fn t() {}\r\n}\r\n';
  const comment1 = text.indexOf('// inline'), comment2 = text.indexOf('/* block'), testStart = text.indexOf('#[cfg(test)]');
  const classification = classifyPath('crates/a/src/lib.rs');
  const lines = partitionLines(text, classification, {comments: [{start: comment1, end: text.indexOf('\r\n')}, {start: comment2, end: text.indexOf('*/') + 2}], tests: [{start: testStart, end: text.lastIndexOf('}') + 1}]});
  assert.deepEqual(lines.map(l => l.kind), ['code','comment_only','blank','comment_only','code','code','code','code']);
  assert.deepEqual(lines.map(l => l.purpose), ['product','product','product','product','test','test','test','test']);
  assert.deepEqual(summarizeLines(lines), {physical: 8, code: 5, comment_only: 2, blank: 1, unknown: 0, inline_comment: 1});
  const result = summarizeSemantic([{classification, lines, status: 'parsed'}]);
  assert.equal(result.groups.reduce((s, g) => s + g.physical, 0), 8);
  assert.equal(result.total.code, 5);
});

test('mixed purpose and parse failure never silently count as product code', () => {
  const classification = classifyPath('crates/a/src/lib.rs');
  const text = 'fn x() {} #[test] fn t() {}';
  const mixed = partitionLines(text, classification, {comments: [], tests: [{start: text.indexOf('#'), end: text.length}]});
  assert.equal(mixed[0].purpose, 'unclassified');
  const failed = partitionLines('bad\n\n', classification, {error: true});
  assert.deepEqual(failed.map(l => l.kind), ['unknown', 'blank']);
  assert.ok(failed.every(l => l.purpose === 'unclassified'));
  const result = summarizeSemantic([{classification, lines: failed, status: 'parse_error'}]);
  assert.equal(result.diagnostics.parse_error, 1);
  assert.equal(result.diagnostics.unclassified_lines, 2);
  assert.throws(() => partitionLines('abc', classification, {comments: [{start: 0, end: 2}, {start: 1, end: 3}]}), /overlapping/);
});
