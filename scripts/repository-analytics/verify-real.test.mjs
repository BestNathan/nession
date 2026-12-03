import {test} from 'node:test';
import assert from 'node:assert/strict';
import {chooseSample,compareCounts} from './verify-real.mjs';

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
