import {test} from 'node:test';
import assert from 'node:assert/strict';
import {chooseSample,compareCounts,countHeredocHashLines,explainComparison} from './verify-real.mjs';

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
