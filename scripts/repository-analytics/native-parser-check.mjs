// Run only after npm ci --ignore-scripts in the isolated parser-deps directory.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {fileURLToPath} from 'node:url';
import {loadParsers} from './tree-parser.mjs';
import {partitionLines,classifyPath,summarizeLines} from './semantic.mjs';

const parse=loadParsers(fileURLToPath(new URL('./parser-deps/',import.meta.url)));
const analyze=(path,text)=>{
  const classification=classifyPath(path,text);
  const parsed=parse(classification.language,text);
  assert.ok(parsed&&!parsed.error,'native grammar must parse fixture: '+path);
  return partitionLines(text,classification,parsed);
};

test('native Rust raw string, nested comment, doc comment and inline test module',()=>{
  const text='//! doc\nconst X: &str = r#"😀 // literal"#; // trailing\n/* outer\n /* nested */\n*/\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn works() {}\n}\n';
  const lines=analyze('crates/nession-agent/src/lib.rs',text);
  assert.deepEqual(lines.map(l=>l.kind),['comment_only','code','comment_only','comment_only','comment_only','code','code','code','code','code']);
  assert.deepEqual(lines.map(l=>l.purpose),['product','product','product','product','product','test','test','test','test','test']);
  assert.equal(summarizeLines(lines).inline_comment,1);
});

test('native TypeScript template and JavaScript regular expression preserve literal comment characters',()=>{
  const ts='const x = `😀 // literal`;\n// real\nconst y = 1; /* inline */\n\n';
  const lines=analyze('web/src/example.ts',ts);
  assert.deepEqual(lines.map(l=>l.kind),['code','comment_only','code','blank']);
  assert.equal(summarizeLines(lines).inline_comment,1);
  const js='const pattern = /\\/\\//;\n// actual\n';
  assert.deepEqual(analyze('scripts/example.mjs',js).map(l=>l.kind),['code','comment_only']);
});

test('native TSX comments, unsupported languages and malformed input stay explicit',()=>{
  const lines=analyze('web/src/example.tsx','const component = <div>{/* comment */}</div>;\n');
  assert.equal(lines[0].kind,'code');assert.equal(lines[0].inline_comment,true);
  assert.equal(parse('Python','print(1)\n'),null);
  assert.equal(parse('Rust','fn broken( {').error,true);
});

test('native Bash heredoc, quotes and actual comment are distinct',()=>{
  const text='#!/bin/bash\nprintf "%s" "# literal" # trailing\ncat <<EOF\n# heredoc text\nEOF\n# real\n';
  const lines=analyze('scripts/example.sh',text);
  assert.deepEqual(lines.map(l=>l.kind),['comment_only','code','code','code','code','comment_only']);
  assert.equal(summarizeLines(lines).inline_comment,1);
});
test('native TypeScript imported test aliases and ordinary product lines',()=>{
  const lines=analyze('web/src/mixed.ts','import { test as check } from "vitest";\nexport const x = 1;\ncheck("example", () => {\n  const y = x;\n});\n');
  assert.deepEqual(lines.map(l=>l.purpose),['test','product','test','test','test']);
  const ambiguous=analyze('web/src/ambiguous.ts','test("not bound", () => {});\n');
  assert.equal(ambiguous[0].purpose,'unclassified');
});

test('native parser reads source beyond the default 32K input buffer',()=>{
  const text='// padding\n'+Array.from({length:5000},(_,i)=>'const x'+i+' = "😀";\n').join('');
  const lines=analyze('web/src/large.ts',text);
  assert.equal(lines.length,5001);assert.equal(summarizeLines(lines).code,5000);
});

test('native Rust parser collects scc-sensitive literal spans without altering canonical line counts',()=>{
  const text='fn f() {\n    let q = \'"\';\n    let b = b\'"\';\n    let e = \'\\"\';\n    let a = \'a\';\n    let r = r#"\nx\n\ny\n"#;\n    let m = "p\n\nq";\n    let s = "ok";\n    let _ = (q, b, e, a, r, m, s);\n}\n';
  const parsed=parse('Rust',text);
  assert.ok(parsed&&!parsed.error,'native grammar must parse Rust literal fixture');
  assert.deepEqual(
    parsed.rustLiterals.map(span=>text.slice(span.start,span.end)),
    ['\'"\'','b\'"\'','r#"\nx\n\ny\n"#','"p\n\nq"'],
  );
  const lines=partitionLines(text,classifyPath('crates/a/src/lib.rs',text),parsed);
  assert.deepEqual(summarizeLines(lines),{physical:16,code:14,comment_only:0,blank:2,unknown:0,inline_comment:0});
});
