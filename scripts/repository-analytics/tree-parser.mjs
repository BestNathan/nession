import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

export const PARSER_VERSIONS = Object.freeze({ 'tree-sitter': '0.21.1', 'tree-sitter-bash': '0.23.3', 'tree-sitter-rust': '0.21.0', 'tree-sitter-typescript': '0.21.2', 'tree-sitter-javascript': '0.21.4' });
const COMMENT_TYPES = new Set(['comment', 'line_comment', 'block_comment']);
const RUST_TEST_ATTRIBUTES = new Set(['#[test]', '#[tokio::test]', '#[async_std::test]', '#[cfg(test)]']);
const GAP_COMMENT = /\/\*[\s\S]*?\*\/|\/\/[^\n]*/g;

function native(node) {
  return typeof node.childCount === 'number' && typeof node.child === 'function';
}

// Bounded direct-child iteration. Native trees expose childCount/child(i);
// synthetic fixtures expose namedChildren only. This avoids materializing a
// second namedChildren array for every visited native node.
function directChildren(node) {
  if (native(node)) {
    const out = [];
    for (let i = 0; i < node.childCount; i++) {
      const child = node.child(i);
      if (child) out.push(child);
    }
    return out;
  }
  if (!Array.isArray(node.namedChildren)) throw Error('missing syntax node children');
  return node.namedChildren;
}

function spanOf(node, text) {
  const start = node.startIndex, end = node.endIndex;
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || end <= start || end > text.length) throw Error('parser offset convention mismatch');
  // Synthetic fixtures must still prove their declared text matches offsets.
  // Native nodes are not re-sliced: node.text would allocate each subtree.
  if (!native(node) && text.slice(start, end) !== node.text) throw Error('parser offset convention mismatch');
  return { start, end };
}

function mergeRanges(ranges) {
  const result = [];
  for (const range of ranges.sort((a, b) => a.start - b.start || b.end - a.end)) {
    const last = result.at(-1);
    if (last && range.start < last.end) last.end = Math.max(last.end, range.end);
    else result.push({ ...range });
  }
  return result;
}

// tree-sitter-typescript 0.21.2 drops JSDoc comments that appear between
// tokens of an interface body (a grammar gap; verified against the pinned
// grammar). Any text that is not part of a direct child is parser trivia:
// whitespace plus comments the grammar failed to expose. Scanning those gaps
// recovers the real comments without ever inspecting string, template,
// regex, JSX-text or heredoc child content. This is what keeps interface JSDoc
// out of executable SLOC.
function gapCommentRanges(node, children, text, out) {
  // A leaf's whole span is a token (string, regex, JSX text, heredoc body),
  // not parser trivia. Scanning it would let literal "//" become a comment.
  if (children.length === 0) return;
  let gapStart = node.startIndex;
  for (const child of children) {
    if (child.startIndex > gapStart) scanGap(text, gapStart, child.startIndex, out);
    if (child.endIndex > gapStart) gapStart = child.endIndex;
  }
  if (node.endIndex > gapStart) scanGap(text, gapStart, node.endIndex, out);
}

function scanGap(text, start, end, out) {
  const gap = text.slice(start, end);
  if (!gap.includes('/')) return;
  GAP_COMMENT.lastIndex = 0;
  for (const match of gap.matchAll(GAP_COMMENT)) {
    const commentStart = start + match.index;
    out.push({ start: commentStart, end: commentStart + match[0].length });
  }
}

// Attribute direct top-level statements to recognized test imports. An
// unbound test-like call is ambiguous; a function name alone is not evidence.
function javascriptTestRanges(root, text) {
  const recognized = new Set(['vitest', '@playwright/test', 'node:test', '@jest/globals']);
  const names = new Set(['test', 'it', 'describe', 'suite', 'beforeEach', 'afterEach', 'beforeAll', 'afterAll']);
  const aliases = new Set(), ranges = [];
  let supported = true;
  const top = directChildren(root);
  for (const node of top) {
    if (node.type !== 'import_statement') continue;
    const source = node.childForFieldName?.('source');
    if (!source || !recognized.has(source.text.slice(1, -1))) continue;
    for (const clause of directChildren(node)) {
      if (clause.type !== 'import_clause') continue;
      for (const child of directChildren(clause)) {
        if (child.type === 'named_imports') {
          for (const spec of directChildren(child)) {
            if (spec.type !== 'import_specifier') continue;
            const name = spec.childForFieldName?.('name')?.text;
            const alias = spec.childForFieldName?.('alias')?.text;
            if (names.has(name)) aliases.add(alias ?? name);
          }
        } else if (child.type === 'identifier' && source.text.slice(1, -1) === 'node:test') aliases.add(child.text);
        else if (child.type === 'namespace_import') supported = false;
      }
    }
    ranges.push(spanOf(node, text));
  }
  for (const node of top) {
    if (node.type !== 'expression_statement') continue;
    const call = directChildren(node)[0];
    if (call?.type !== 'call_expression') continue;
    const fn = call.childForFieldName?.('function');
    if (!fn) continue;
    const base = fn.type === 'identifier' ? fn.text : fn.type === 'member_expression' ? fn.childForFieldName?.('object')?.text : null;
    if (aliases.has(base)) ranges.push(spanOf(node, text));
    else if (names.has(base)) supported = false;
  }
  return { ranges, supported };
}

// Only actual AST comment nodes (plus grammar-gap trivia) are used. Text
// matching is restricted to verified gossip-free spans.
export function syntaxRanges(root, text, language) {
  if (root.hasError) return { error: true };
  const comments = [], tests = [], heredocs = [], rustLiterals = [];
  let purposeSupported = language === 'Rust';
  if (['TypeScript', 'TSX', 'JavaScript', 'JSX'].includes(language)) {
    const js = javascriptTestRanges(root, text);
    tests.push(...js.ranges); purposeSupported = js.supported;
  }
  const stack = [root];
  while (stack.length) {
    const node = stack.pop();
    if (COMMENT_TYPES.has(node.type)) { comments.push(spanOf(node, text)); continue; }
    if (language === 'Shell' && node.type === 'heredoc_body') heredocs.push(spanOf(node, text));
    if (language === 'Rust') {
      if (node.type === 'raw_string_literal') {
        rustLiterals.push(spanOf(node, text));
      } else if (node.type === 'char_literal') {
        const span = spanOf(node, text);
        if (/(?:^|[^\\])"/.test(text.slice(span.start, span.end))) rustLiterals.push(span);
      } else if (node.type === 'string_literal') {
        const span = spanOf(node, text);
        const nl = text.indexOf('\n', span.start);
        if (nl !== -1 && nl < span.end) rustLiterals.push(span);
      }
    }
    const children = directChildren(node);
    // Gaps between direct children are trivia by construction: recover
    // comments the pinned grammar failed to expose (interface JSDoc).
    gapCommentRanges(node, children, text, comments);
    if (language === 'Rust') {
      let pending = [], test = false;
      for (const child of children) {
        if (child.type === 'attribute_item') {
          const normalized = child.text.replace(/\s+/g, '');
          pending.push(child);
          if (RUST_TEST_ATTRIBUTES.has(normalized)) test = true;
          // Complex test-conditioned cfg attributes are not interpreted as a
          // simple test-only predicate. Do not claim precise product purpose.
          else if (/^#\[(?:cfg|cfg_attr)\(/.test(normalized) && /\btest\b/.test(child.text)) purposeSupported = false;
        } else if (COMMENT_TYPES.has(child.type)) {
          if (pending.length) pending.push(child);
        } else {
          if (test && pending.length) {
            const first = spanOf(pending[0], text), last = spanOf(child, text);
            tests.push({ start: first.start, end: last.end });
          }
          pending = []; test = false;
        }
      }
      if (test) purposeSupported = false;
    }
    for (let i = children.length - 1; i >= 0; i--) {
      const child = children[i];
      if (native(child) ? child.isNamed : true) stack.push(child);
    }
  }
  return { comments: mergeRanges(comments), tests: mergeRanges(tests), heredocs: mergeRanges(heredocs), rustLiterals: mergeRanges(rustLiterals), purposeSupported };
}

export function loadParsers(directory) {
  const root = resolve(directory);
  const require = createRequire(resolve(root, 'package.json'));
  for (const [name, version] of Object.entries(PARSER_VERSIONS)) {
    const packagePath = resolve(root, 'node_modules', name, 'package.json');
    const installed = JSON.parse(readFileSync(packagePath, 'utf8'));
    if (installed.name !== name || installed.version !== version) throw Error('incorrect parser package version: ' + name);
  }
  const Parser = require(resolve(root, 'node_modules/tree-sitter'));
  const rust = require(resolve(root, 'node_modules/tree-sitter-rust'));
  const bash = require(resolve(root, 'node_modules/tree-sitter-bash'));
  const ts = require(resolve(root, 'node_modules/tree-sitter-typescript'));
  const js = require(resolve(root, 'node_modules/tree-sitter-javascript'));
  const parsers = new Map();
  for (const [name, grammar] of [['Rust', rust], ['Shell', bash], ['TypeScript', ts.typescript], ['TSX', ts.tsx], ['JavaScript', js], ['JSX', js]]) {
    const parser = new Parser(); parser.setLanguage(grammar); parsers.set(name, parser);
  }
  return (language, text) => {
    const parser = parsers.get(language);
    if (!parser) return null;
    // node-tree-sitter 0.21's default callback buffer is 32K UTF-16
    // units. Large strings must not rely on native partial-string slicing.
    // An explicit parser budget keeps unsupported large files observable.
    if (text.length > 2 * 1024 * 1024) return { error: true, reason: 'parser_input_budget' };
    try {
      const tree = parser.parse(text, null, { bufferSize: Math.max(32768, text.length + 1) });
      return syntaxRanges(tree.rootNode, text, language);
    } catch (error) {
      throw new Error('native parser ' + language + ' failed for ' + text.length + ' UTF-16 units: ' + error.message, { cause: error });
    }
  };
}
