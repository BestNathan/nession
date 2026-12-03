import {test} from 'node:test';
import assert from 'node:assert/strict';
import {canonicalJson,payloadDigest} from './snapshot.mjs';
import {validateStoredRecord,validatePublicDetails} from './record.mjs';
import {SEMANTIC_IDENTITY} from './semantic.mjs';
import {auditStagedRunStore} from '../run-store-integrity.mjs';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,writeFileSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,dirname} from 'node:path';

const path='repository/daily/2026/12/01/inventory-history-preview-v1.json';
const sha='a'.repeat(40);
function fixture(){
  const payload={schema_version:1,series:'inventory-history-preview-v1',date:'2026-12-01',timezone:'Asia/Shanghai',cutoff:'2026-12-01T16:00:00.000Z',provenance:'reconstructed',reconstruction_algorithm:'first-parent-committer-prefix-v1',source:{commit:sha,tree:sha,baseline:null},stock:{tracked_entries:1,regular_files:1,blob_bytes:2,directories:0,physical_lines:1,blank_lines:0,by_kind:{text:1,binary:0,unknown:0,symlink:0,gitlink:0,lfs_pointer:0},by_extension:[{category:'extension',extension:'.rs',entries:1,text_files:1,blob_bytes:2,physical_lines:1,blank_lines:0}]},delta:null,flow:{commits:1,additions:1,deletions:0,binary_or_nontext_changes:0,rename_records:0,changed_file_records:1,churn:1,net:1,semantics:'git-first-parent-physical-numstat-v1'},quality:{status:'partial',inventory:'measured',language:'unavailable',purpose:'unavailable',reason:'semantic_analysis_not_implemented'}};
  return payload;
}
const encode=p=>Buffer.from(canonicalJson({payload:p,sha256:payloadDigest(p)})+'\n');
test('stored record enforces identity, digest, schema and totals',()=>{
  assert.equal(validateStoredRecord(encode(fixture()),path).physical,1);
  assert.throws(()=>validateStoredRecord(encode(fixture()),path.replace('/01/','/02/')),/identity mismatch/);
  assert.throws(()=>validateStoredRecord(encode({...fixture(),secret:'bad'}),path),/payload fields/);
  const p=fixture();p.stock.by_extension[0].entries=2;
  assert.throws(()=>validateStoredRecord(encode(p),path),/extension totals mismatch/);
});
test('actual staged Git Store refuses invalid bytes and immutable rewrites',()=>{
  const dir=mkdtempSync(join(tmpdir(),'repo-metrics-store-'));
  const git=(...args)=>execFileSync('git',['-C',dir,...args],{stdio:['ignore','pipe','pipe']});
  try{
    git('init');git('config','user.name','fixture');git('config','user.email','fixture@example.invalid');
    writeFileSync(join(dir,'README.md'),'baseline');git('add','.');git('commit','-m','base');
    const dest=join(dir,path);mkdirSync(dirname(dest),{recursive:true});writeFileSync(dest,'{}');git('add',path);
    assert.throws(()=>auditStagedRunStore(dir,'metrics'),/record fields/);
    writeFileSync(dest,encode(fixture()));git('add',path);
    assert.equal(auditStagedRunStore(dir,'metrics').checked_changes,1);git('commit','-m','daily');
    writeFileSync(dest,'{}');git('add',path);
    assert.throws(()=>auditStagedRunStore(dir,'metrics'),/forbidden metrics M/);
  }finally{rmSync(dir,{recursive:true,force:true});}
});

test('semantic record projects exact cross dimensions and source-only SLOC',()=>{
 const p=fixture(),counts={physical:1,code:1,comment_only:0,blank:0,unknown:0,inline_comment:0},zero={physical:0,code:0,comment_only:0,blank:0,unknown:0,inline_comment:0};
 const g={language:'Rust',content_kind:'source',origin:'authored',module:'crates/nession-agent',purpose:'product'};
 p.series='semantic-history-preview-v2';p.semantic_identity=SEMANTIC_IDENTITY;
 p.quality={status:'partial',inventory:'measured',language:'partial',purpose:'partial',reason:'semantic_coverage_and_flow_incomplete'};
 p.stock.semantic={version:'semantic-preview-v2',total:counts,groups:[{...g,...counts}],file_groups:[{...g,text_files:1}],diagnostics:{parser_unavailable:0,parse_error:0,unclassified_lines:0}};
 p.flow.semantic={semantics:'git-first-parent-semantic-line-map-v1',additions:counts,deletions:zero,groups:[{...g,additions:counts,deletions:zero}],nontext_changes:0,reclassified_lines:0};
 const projected=validateStoredRecord(encode(p),path.replace('inventory-history-preview-v1','semantic-history-preview-v2'));
 assert.equal(projected.detail.semantic.authored_sloc,1);
 assert.equal(projected.detail.semantic.code_additions,1);
 assert.equal(projected.detail.semantic.cross[0].purpose,'product');
 assert.equal(projected.detail.extensions[0].entries,1);
 projected.detail.semantic.authored_sloc=2;
 assert.throws(()=>validatePublicDetails(projected),/invalid source SLOC/);
});
