import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

export const PARSER_VERSIONS = Object.freeze({ 'tree-sitter': '0.21.1', 'tree-sitter-bash': '0.23.3', 'tree-sitter-rust': '0.21.0', 'tree-sitter-typescript': '0.21.2', 'tree-sitter-javascript': '0.21.4' });
const COMMENT_TYPES = new Set(['comment', 'line_comment', 'block_comment']);
const RUST_TEST_ATTRIBUTES = new Set(['#[test]', '#[tokio::test]', '#[async_std::test]', '#[cfg(test)]']);

function rangeOf(node, text) {
  const start = node.startIndex, end = node.endIndex;
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || end <= start || end > text.length || text.slice(start, end) !== node.text) throw Error('parser offset convention mismatch');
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

// Attribute direct top-level statements to recognized test imports. An
// unbound test-like call is ambiguous; a function name alone is not evidence.
function javascriptTestRanges(root,text) {
  const recognized=new Set(['vitest','@playwright/test','node:test','@jest/globals']);
  const names=new Set(['test','it','describe','suite','beforeEach','afterEach','beforeAll','afterAll']);
  const aliases=new Set(),ranges=[];
  let supported=true;
  for(const node of root.namedChildren){
    if(node.type!=='import_statement')continue;
    const source=node.childForFieldName?.('source');
    if(!source||!recognized.has(source.text.slice(1,-1)))continue;
    for(const clause of node.namedChildren.filter(n=>n.type==='import_clause')){
      for(const child of clause.namedChildren){
        if(child.type==='named_imports'){
          for(const spec of child.namedChildren){
            if(spec.type!=='import_specifier')continue;
            const name=spec.childForFieldName?.('name')?.text;
            const alias=spec.childForFieldName?.('alias')?.text;
            if(names.has(name))aliases.add(alias??name);
          }
        }else if(child.type==='identifier'&&source.text.slice(1,-1)==='node:test')aliases.add(child.text);
        else if(child.type==='namespace_import')supported=false;
      }
    }
    ranges.push(rangeOf(node,text));
  }
  for(const node of root.namedChildren){
    if(node.type!=='expression_statement')continue;
    const call=node.namedChildren?.[0];
    if(call?.type!=='call_expression')continue;
    const fn=call.childForFieldName?.('function');
    if(!fn)continue;
    const base=fn.type==='identifier'?fn.text:fn.type==='member_expression'?fn.childForFieldName?.('object')?.text:null;
    if(aliases.has(base))ranges.push(rangeOf(node,text));
    else if(names.has(base))supported=false;
  }
  return {ranges,supported};
}

// Only actual AST comment and attribute nodes are used. Text matching is
// restricted to the syntax node, never applied to an arbitrary source line.
export function syntaxRanges(root, text, language) {
  if (root.hasError) return { error: true };
  const comments = [], tests = [];
  const stack = [root];
  let purposeSupported = language === 'Rust';
  if (['TypeScript','TSX','JavaScript','JSX'].includes(language)) {
    const js=javascriptTestRanges(root,text);
    tests.push(...js.ranges); purposeSupported=js.supported;
  }
  while (stack.length) {
    const node = stack.pop();
    if (COMMENT_TYPES.has(node.type)) { comments.push(rangeOf(node, text)); continue; }
    const children = node.namedChildren;
    if (!Array.isArray(children)) throw Error('missing syntax node children');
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
            const first = rangeOf(pending[0], text), last = rangeOf(child, text);
            tests.push({ start: first.start, end: last.end });
          }
          pending = []; test = false;
        }
      }
      if (test) purposeSupported = false;
    }
    for (let i = children.length - 1; i >= 0; i--) stack.push(children[i]);
  }
  return { comments: mergeRanges(comments), tests: mergeRanges(tests), purposeSupported };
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
    if(text.length>2*1024*1024)return {error:true,reason:'parser_input_budget'};
    try {
      const tree=parser.parse(text,null,{bufferSize:Math.max(32768,text.length+1)});
      return syntaxRanges(tree.rootNode,text,language);
    } catch(error) {
      throw new Error('native parser '+language+' failed for '+text.length+' UTF-16 units: '+error.message,{cause:error});
    }
  };
}
