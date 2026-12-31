import {test} from 'node:test';
import assert from 'node:assert/strict';
import {chooseSample,compareCounts,countHeredocHashLines,explainComparison,neutralizeRustLiterals,parseSccRustQuoteSupport,predictRustSccDrift,simulateRustScc} from './verify-real.mjs';

test('independent sample is bounded, deterministic, and deduplicates only sampling',()=>{
 const f=(path,oid)=>({path,path_base64:Buffer.from(path).toString('base64'),oid,kind:'text',size:15});
 const files=[f('z.rs','b'),f('a.rs','a'),f('copy.rs','a'),f('x.ts','c'),f('x.md','d')];
 const actual=chooseSample(files,1);
 assert.deepEqual(actual.map(x=>x.file.path),['a.rs','x.ts']);
 assert.deepEqual(chooseSample([...files].reverse(),1),actual);
});
test('independent divergence and missing tool rows are never averaged away',()=>{
 const counts={code:2,comment_only:1,blank:1,unknown:0};
 assert.equal(compareCounts(counts,{code:2,comment_only:1,blank:1}).status,'match');
 assert.deepEqual(compareCounts(counts,{code:1,comment_only:2,blank:1}).difference,{code:-1,comment_only:1,blank:0});
 assert.equal(compareCounts(counts,null).status,'unresolved');
 assert.equal(compareCounts({...counts,unknown:1},counts).status,'unresolved');
});

test('only documented shell shebang and AST heredoc hash conventions explain differences',()=>{
 const canonical={code:3,comment_only:2,blank:1,unknown:0};
 const shebang={language:'Shell',shebang:true};
 const comparison=compareCounts(canonical,{code:4,comment_only:1,blank:1});
 assert.equal(explainComparison(comparison,shebang,'cloc').status,'explained');
 assert.equal(explainComparison(comparison,shebang,'scc').status,'unresolved');
 assert.equal(explainComparison(comparison,{language:'Rust',shebang:true},'cloc').status,'unresolved');
 assert.equal(explainComparison(compareCounts(canonical,{code:5,comment_only:1,blank:1}),shebang,'cloc').status,'unresolved');
 assert.equal(explainComparison(compareCounts(canonical,{code:3,comment_only:2,blank:1}),shebang,'cloc').status,'match');

 // Exact AST heredoc_body #-line count explains scc (-H code, +H comment_only)
 // and cloc (+S-H code, +H-S comment_only), while any off-by-one, blank-line,
 // non-Shell, or zero-heredoc drift remains strictly unresolved.
 const selfTestCanonical={code:36,comment_only:2,blank:6,unknown:0};
 const heredoc1={language:'Shell',shebang:true,heredocHashLines:1};
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:35,comment_only:3,blank:6}),heredoc1,'scc').status,'explained');
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:35,comment_only:3,blank:6}),heredoc1,'scc').reason,'scc_counts_shell_heredoc_hash_as_comment');
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:36,comment_only:2,blank:6}),heredoc1,'cloc').status,'match');
 // Two #-prefixed lines inside heredoc + shebang: cloc is -1/+1, scc is -2/+2.
 const heredoc2={language:'Shell',shebang:true,heredocHashLines:2};
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:34,comment_only:4,blank:6}),heredoc2,'scc').status,'explained');
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:35,comment_only:3,blank:6}),heredoc2,'cloc').status,'explained');
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:35,comment_only:3,blank:6}),heredoc2,'cloc').reason,'cloc_shell_shebang_and_heredoc_hash_convention');
 // Negative: off-by-one, blank-line drift, non-Shell, and missing heredoc evidence fail closed.
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:35,comment_only:3,blank:6}),{language:'Shell',shebang:true,heredocHashLines:0},'scc').status,'unresolved');
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:34,comment_only:4,blank:6}),heredoc1,'scc').status,'unresolved');
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:35,comment_only:2,blank:7}),heredoc1,'scc').status,'unresolved');
 assert.equal(explainComparison(compareCounts(selfTestCanonical,{code:35,comment_only:3,blank:6}),{language:'Rust',shebang:true,heredocHashLines:1},'scc').status,'unresolved');
});

test('countHeredocHashLines counts only #-prefixed lines inside AST heredoc_body spans',()=>{
 const text='#!/usr/bin/env bash\n# top comment\ncat <<\'EOF\'\n#!/usr/bin/env bash\n  # indented hash\necho hi\nEOF\n# trailing comment\n';
 const bodyStart=text.indexOf('#!/usr/bin/env bash\n  # indented');
 const bodyEnd=text.indexOf('EOF\n');
 assert.equal(countHeredocHashLines(text,[{start:bodyStart,end:bodyEnd}]),2);
 assert.equal(countHeredocHashLines(text,[]),0);
});

test('parseSccRustQuoteSupport tracks scc Rust quote rules by version',()=>{
 assert.deepEqual(parseSccRustQuoteSupport('scc version 3.5.0'),{rawStrings:false,byteCharLiterals:false});
 assert.deepEqual(parseSccRustQuoteSupport('scc version 4.0.0'),{rawStrings:true,byteCharLiterals:false});
 assert.deepEqual(parseSccRustQuoteSupport('scc version 4.1.0'),{rawStrings:true,byteCharLiterals:true});
 assert.deepEqual(parseSccRustQuoteSupport('unknown'),{rawStrings:false,byteCharLiterals:false});
});

test('predictRustSccDrift explains exact oauth.rs char-literal and raw-string scc drift and fails closed otherwise',()=>{
 const text=[
  'fn extract_hidden_input(rest: &str) -> usize {',
  '    rest.find(\'"\').expect("closing quote")',
  '}',
  '',
  '/// Helper doc comment.',
  'fn load_cfg() {',
  '    let s = r#"',
  'line1 = 1',
  '',
  'line2 = 2',
  '"#;',
  '    let url = "http://example.com";',
  '    let _ = (s, url);',
  '}',
  '',
 ].join('\n');
 const charLiteral=`'"'`;
 const charStart=text.indexOf(charLiteral);
 const rawStart=text.indexOf('r#"');
 const rawEnd=text.indexOf('"#;')+3;
 const rustLiterals=[{start:charStart,end:charStart+charLiteral.length},{start:rawStart,end:rawEnd}];
 // Blank line 4 and doc comment line 5 become code while `"` in `'"'` flips
 // scc string parity; `"` in `r#"` flips it back so blank line 9 stays blank.
 const expected={code:2,comment_only:-1,blank:-1};
 assert.deepEqual(predictRustSccDrift(text,rustLiterals,'scc version 3.5.0'),expected);
 assert.deepEqual(predictRustSccDrift(text,rustLiterals,'scc version 4.1.0'),expected);
 assert.equal(neutralizeRustLiterals(text,rustLiterals).split('\n').length,text.split('\n').length);

 const canonical={code:11,comment_only:1,blank:2,unknown:0};
 const sccExternal={code:13,comment_only:0,blank:1};
 const ctx={language:'Rust',shebang:false,rustSccDrift:predictRustSccDrift(text,rustLiterals,'scc version 3.5.0')};
 assert.deepEqual(explainComparison(compareCounts(canonical,sccExternal),ctx,'scc'),{
  status:'explained',
  reason:'scc_rust_literal_lexer_limitation',
  difference:expected,
 });
 // cloc agrees with canonical and must never be excused by rustSccDrift.
 assert.equal(explainComparison(compareCounts(canonical,canonical),ctx,'cloc').status,'match');
 assert.equal(explainComparison(compareCounts(canonical,sccExternal),ctx,'cloc').status,'unresolved');
 // Negative: empty rustLiterals, off-by-one/canonical bug, and non-Rust fail closed.
 assert.equal(predictRustSccDrift(text,[],'scc version 3.5.0'),null);
 assert.equal(explainComparison(compareCounts(canonical,sccExternal),{language:'Rust',shebang:false,rustSccDrift:null},'scc').status,'unresolved');
 assert.equal(explainComparison(compareCounts({code:10,comment_only:2,blank:2,unknown:0},sccExternal),ctx,'scc').status,'unresolved');
 assert.equal(explainComparison(compareCounts(canonical,{code:14,comment_only:0,blank:1}),ctx,'scc').status,'unresolved');
 assert.equal(explainComparison(compareCounts(canonical,{code:13,comment_only:-1,blank:2}),ctx,'scc').status,'unresolved');
 assert.equal(explainComparison(compareCounts(canonical,{code:13,comment_only:0,blank:2}),ctx,'scc').status,'unresolved');
 assert.equal(explainComparison(compareCounts(canonical,sccExternal),{language:'TypeScript',shebang:false,rustSccDrift:expected},'scc').status,'unresolved');
});

test('predictRustSccDrift models version-specific Rust b\'"\' byte-char and multiline raw-string blank lines',()=>{
 const rawText=['let cfg = r#"','a = 1','','b = 2','"#;',''].join('\n');
 const rawSpan=[{start:rawText.indexOf('r#"'),end:rawText.indexOf('"#;')+3}];
 assert.deepEqual(predictRustSccDrift(rawText,rawSpan,'scc version 3.5.0'),{code:1,comment_only:0,blank:-1});
 assert.deepEqual(predictRustSccDrift(rawText,rawSpan,'scc version 4.1.0'),{code:1,comment_only:0,blank:-1});

 const byteCharText=['let b = b\'"\';','','// comment','let url = "http://example.com";',''].join('\n');
 const byteLiteral=`b'"'`;
 const byteSpan=[{start:byteCharText.indexOf(byteLiteral),end:byteCharText.indexOf(byteLiteral)+byteLiteral.length}];
 assert.deepEqual(predictRustSccDrift(byteCharText,byteSpan,'scc version 3.5.0'),{code:2,comment_only:-1,blank:-1});
 assert.equal(predictRustSccDrift(byteCharText,byteSpan,'scc version 4.1.0'),null);
 assert.deepEqual(simulateRustScc(byteCharText,{rawStrings:true,byteCharLiterals:true}),{code:2,comment_only:1,blank:1});
});
