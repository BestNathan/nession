import {test} from 'node:test';
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,mkdirSync,writeFileSync,rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join,dirname} from 'node:path';
import {canonicalJson,payloadDigest} from '../../scripts/repository-analytics/snapshot.mjs';
import {loadRepositoryAnalytics,projectDailyRecord,validateAnalyticsProjection} from '../scripts/repository-analytics.mjs';

const sha='a'.repeat(40),date='2026-12-01',series='semantic-history-preview-v2';
const counts={physical:5,code:2,comment_only:1,blank:1,unknown:1,inline_comment:1};
function fixture(){
  const payload={schema_version:1,series,date,timezone:'Asia/Shanghai',cutoff:'2026-12-01T16:00:00.000Z',provenance:'reconstructed',source:{commit:sha,tree:sha},quality:{status:'partial'},stock:{physical_lines:5,tracked_entries:2,blank_lines:1,semantic:{version:'semantic-preview-v2',total:counts,groups:[{...counts,language:'Rust',purpose:'test',module:'/home/private',raw:'not public'}]}},flow:{additions:3,deletions:1,churn:4,semantics:'git-first-parent-physical-numstat-v1'}};
  return {payload,sha256:payloadDigest(payload)};
}
test('projects exact measured counters and fixed category names only',()=>{
  const r=projectDailyRecord(fixture(),date,series);
  assert.equal(r.semantic.language[0].name,'Rust');
  assert.equal(r.semantic.module[0].name,'other');
  assert.equal(r.semantic.purpose[0].code,2);
  assert.equal(r.churn,4);
  assert.ok(!JSON.stringify(r).includes('private'));
  const projection={schema_version:1,status:'partial',metrics_sha:sha,series,days:[r]};
  assert.deepEqual(validateAnalyticsProjection(projection,sha),projection);
  assert.throws(()=>validateAnalyticsProjection({...projection,days:[r,r]},sha),/invalid public day/);
  assert.throws(()=>validateAnalyticsProjection({...projection,days:[{...r,secret:'x'}]},sha),/unexpected public field/);
  assert.throws(()=>validateAnalyticsProjection(projection,'b'.repeat(40)),/source mismatch/);
});
test('rejects wrong digest, mismatched line partition and unsafe category',()=>{
  const r=fixture();r.payload.stock.physical_lines=8;
  assert.throws(()=>projectDailyRecord(r,date,series),/digest mismatch/);
  r.sha256=payloadDigest(r.payload);
  assert.throws(()=>projectDailyRecord(r,date,series),/semantic inventory mismatch/);
  const bad=fixture();bad.payload.stock.semantic.groups[0].purpose='private';
  bad.sha256=payloadDigest(bad.payload);
  assert.throws(()=>projectDailyRecord(bad,date,series),/invalid semantic category/);
});

// A real Store commit is the only thing that exercises the exact ls-tree
// grammar the Pages projection depends on; projection-only fixtures never
// caught a loader that rejected every published daily record.
test('loads exact daily Store blobs from git ls-tree at the pinned commit',()=>{
  const dir=mkdtempSync(join(tmpdir(),'pages-analytics-store-'));
  const hookKeys=['GIT_DIR','GIT_WORK_TREE','GIT_INDEX_FILE','GIT_COMMON_DIR','GIT_OBJECT_DIRECTORY'];
  const saved=Object.fromEntries(hookKeys.map(key=>[key,process.env[key]]));
  for(const key of hookKeys)delete process.env[key];
  const git=(...args)=>execFileSync('git',['-C',dir,...args],{encoding:'utf8',stdio:['ignore','pipe','pipe']});
  try{
    git('init','-q');git('config','user.name','fixture');git('config','user.email','fixture@example.invalid');
    const storedPath='repository/daily/2026/12/01/inventory-history-preview-v1.json';
    const payload={schema_version:1,series:'inventory-history-preview-v1',date:'2026-12-01',timezone:'Asia/Shanghai',cutoff:'2026-12-01T16:00:00.000Z',provenance:'reconstructed',reconstruction_algorithm:'first-parent-committer-prefix-v1',source:{commit:sha,tree:sha,baseline:null},stock:{tracked_entries:1,regular_files:1,blob_bytes:2,directories:0,physical_lines:1,blank_lines:0,by_kind:{text:1,binary:0,unknown:0,symlink:0,gitlink:0,lfs_pointer:0},by_extension:[{category:'extension',extension:'.rs',entries:1,text_files:1,blob_bytes:2,physical_lines:1,blank_lines:0}]},delta:null,flow:{commits:1,additions:1,deletions:0,binary_or_nontext_changes:0,rename_records:0,changed_file_records:1,churn:1,net:1,semantics:'git-first-parent-physical-numstat-v1'},quality:{status:'partial',inventory:'measured',language:'unavailable',purpose:'unavailable',reason:'semantic_analysis_not_implemented'}};
    const dest=join(dir,storedPath);
    mkdirSync(dirname(dest),{recursive:true});
    writeFileSync(dest,Buffer.from(canonicalJson({payload,sha256:payloadDigest(payload)})+'\n'));
    git('add','-A');git('commit','-qm','daily');
    const committed=git('rev-parse','HEAD').trim();
    const loaded=loadRepositoryAnalytics(dir,committed);
    assert.equal(loaded.status,'partial');
    assert.equal(loaded.metrics_sha,committed);
    assert.equal(loaded.series,'inventory-history-preview-v1');
    assert.equal(loaded.days.length,1);
    assert.equal(loaded.days[0].date,'2026-12-01');
    assert.equal(loaded.days[0].physical,1);
    // Unrelated entries under repository/daily must still fail closed.
    mkdirSync(join(dir,'repository/daily/2026/12/02'),{recursive:true});
    writeFileSync(join(dir,'repository/daily/2026/12/02/unknown.json'),'{}\n');
    git('add','-A');git('commit','-qm','stray');
    const stray=git('rev-parse','HEAD').trim();
    assert.throws(()=>loadRepositoryAnalytics(dir,stray),/invalid daily Store path/);
    // A Store commit with no daily records stays an explicit unavailable projection.
    git('rm','-q','-r','repository/daily');git('commit','-qm','empty');
    assert.equal(loadRepositoryAnalytics(dir,git('rev-parse','HEAD').trim()).status,'unavailable');
  }finally{
    for(const key of hookKeys){if(saved[key]===undefined)delete process.env[key];else process.env[key]=saved[key];}
    rmSync(dir,{recursive:true,force:true});
  }
});
