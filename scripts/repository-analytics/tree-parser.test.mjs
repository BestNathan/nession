import { test } from 'node:test';
import assert from 'node:assert/strict';
import { syntaxRanges, loadParsers } from './tree-parser.mjs';
import { partitionLines, classifyPath } from './semantic.mjs';

function node(type, text, start, end, namedChildren = []) { return { type, startIndex: start, endIndex: end, text: text.slice(start, end), namedChildren }; }

test('AST range adapter, UTF-16 offsets and nested test attributes', () => {
  const text = 'const S: &str = "😀 // no";\n// yes\n#[cfg(test)]\nmod tests { #[test] fn t() {} }\n';
  const comment = text.indexOf('// yes'), attr = text.indexOf('#[cfg'), mod = text.indexOf('mod tests'), inner = text.indexOf('#[test]'), fn = text.indexOf('fn t()');
  const root = node('source_file', text, 0, text.length, [node('const_item', text, 0, comment - 1), node('line_comment', text, comment, attr - 1), node('attribute_item', text, attr, mod - 1), node('mod_item', text, mod, text.length - 1, [node('attribute_item', text, inner, fn - 1), node('function_item', text, fn, text.lastIndexOf('}') - 1)])]);
  const spans = syntaxRanges(root, text, 'Rust');
  assert.deepEqual(spans.comments, [{start: comment, end: attr - 1}]);
  assert.deepEqual(spans.tests, [{start: attr, end: text.length - 1}]);
  assert.deepEqual(partitionLines(text, classifyPath('crates/a/src/lib.rs'), spans).map(l => [l.kind, l.purpose]), [['code','product'],['comment_only','product'],['code','test'],['code','test']]);
  assert.deepEqual(syntaxRanges({...root, hasError: true}, text, 'Rust'), {error: true});
  const wrong = {...root, namedChildren: [{...root.namedChildren[1], startIndex: comment + 1}]};
  assert.throws(() => syntaxRanges(wrong, text, 'Rust'), /offset convention/);
});

test('ordinary TypeScript product source is classified; no implicit parser installation', () => {
  const text = 'const n = 1;';
  const root = node('program', text, 0, text.length, []);
  const spans = syntaxRanges(root, text, 'TypeScript');
  const line = partitionLines(text, classifyPath('web/src/a.ts'), spans)[0];
  assert.equal(line.kind, 'code'); assert.equal(line.purpose, 'product');
  assert.throws(() => loadParsers('/definitely-not-installed-repository-parser-fixture'), /ENOENT/);
});
