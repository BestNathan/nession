import {test,expect} from '@playwright/test';
import {createHash} from 'node:crypto';
import {startPagesFixture} from '../../helpers/pagesStandalone';

test('repository daily analytics uses source-pinned dimensions and distinguishes missing dates',async({page})=>{
 const site=await startPagesFixture({repositoryAnalytics:true});
 try{
  await page.setViewportSize({width:1280,height:900});
  await page.goto(site.origin+'/#/repository');
  await expect(page.getByRole('heading',{name:'Daily repository analytics'})).toBeVisible();
  await expect(page.getByText('Reconstructed main revision: '+'c'.repeat(40)+' · UTC+8 closed day')).toBeVisible();
  await expect(page.getByRole('table',{name:'Line counts by language'}).getByRole('row',{name:/TypeScript/})).toContainText('8');
  await page.getByLabel('Group by').selectOption('purpose');
  await expect(page.getByRole('table',{name:'Line counts by purpose'}).getByRole('row',{name:/gate/})).toBeVisible();
  await page.getByLabel('Snapshot date').selectOption('2026-10-12');
  await expect(page.getByRole('table',{name:'Line counts by purpose'}).getByRole('row',{name:/test/})).toBeVisible();
  await page.getByLabel('Group by').selectOption('module');
  await expect(page.getByRole('table',{name:'Line counts by module'}).getByRole('row',{name:/crates\/nession-agent/})).toBeVisible();
  await page.getByLabel('History range').selectOption('7');
  await expect(page.getByRole('table',{name:'Daily physical change history'}).getByRole('row',{name:/2026-10-13/})).toContainText('missing');
  await expect(page.getByRole('heading',{name:'Structure and quality'})).toBeVisible();
  await expect(page.getByRole('img',{name:'Daily physical text stock trend with missing dates'})).toBeVisible();
  await expect(page.getByRole('img',{name:'Daily additions and deletions trend'})).toBeVisible();
  await page.setViewportSize({width:390,height:844});
  await expect(page.getByLabel('Snapshot date')).toBeVisible();
  await expect(page.getByRole('table',{name:'Line counts by module'})).toBeVisible();
  await expect(page.getByRole('table',{name:'Daily physical change history'})).toBeVisible();
 }finally{await site.close();}
});

test('month details load on demand, filter exact groups and reject corrupted bytes',async({page})=>{
 const site=await startPagesFixture({repositoryAnalytics:true});
 const sha='b'.repeat(40),counts={physical:6,code:3,comment_only:1,blank:1,unknown:1,inline_comment:0};
 const group={language:'Rust',purpose:'test',module:'crates/nession-agent',origin:'authored',content_kind:'source'};
 let requests=0,corrupt=false;
 const day={date:'2026-10-12',status:'partial',commit:'a'.repeat(40),physical:6,files:1,blank:1,additions:6,deletions:0,churn:6,
  semantic:{total:counts,language:[{name:'Rust',...counts}],purpose:[{name:'test',...counts}],module:[{name:'crates/nession-agent',...counts}]},
  detail:{inventory:{regular_files:1,text:1,binary:0,unknown:0,symlink:0,gitlink:0,lfs_pointer:0,blob_bytes:100,directories:1},extensions:[{name:'.rs',entries:1,text_files:1,physical:6,blank:1}],stock_delta:6,
   semantic:{authored_sloc:3,parsed_sloc:3,generated_physical:0,vendor_physical:0,code_additions:3,code_deletions:0,reclassified_lines:0,diagnostics:{parser_unavailable:0,parse_error:0,unclassified_lines:0},cross:[{...group,...counts}],file_groups:[{...group,text_files:1}]}}};
 const payload={schema_version:1,status:'partial',metrics_sha:sha,series:'semantic-history-preview-v2',days:[day]};
 const bytes=JSON.stringify(payload)+'\n';
 const {semantic,detail,...stock}=day;
 const index={schema_version:1,summary:{...payload,days:[{...stock,semantic:null}]},months:[{month:'2026-10',sha256:createHash('sha256').update(bytes).digest('hex'),bytes:Buffer.byteLength(bytes),count:1}]};
 try{
  await page.route('**/data/site.json',async route=>{
   const response=await route.fetch(),data=await response.json();
   delete data.repository.analytics;data.repository.analytics_index=index;
   await route.fulfill({response,json:data});
  });
  await page.route('**/data/repository-analytics-2026-10.json',route=>{
   requests++;return route.fulfill({contentType:'application/json',body:corrupt?'{}':bytes});
  });
  await page.goto(site.origin+'/#/');
  await expect(page.getByRole('heading',{name:/An open space/})).toBeVisible();
  expect(requests).toBe(0);
  await page.goto(site.origin+'/#/repository');
  await expect(page.getByRole('table',{name:'Files by extension'}).getByRole('row',{name:/\.rs/})).toBeVisible();
  await expect(page.getByRole('table',{name:'Cross-dimensional line counts'}).getByRole('row',{name:/Rust/})).toContainText('6');
  await page.getByLabel('Filter purpose').selectOption('test');
  await expect(page.getByText(/Filtered physical lines: 6/)).toBeVisible();
  expect(requests).toBe(1);
  corrupt=true;await page.reload();
  await expect(page.getByText(/Daily detail unavailable/)).toBeVisible();
  await expect(page.getByRole('heading',{name:'Structure and quality'})).toBeVisible();
  await expect(page.getByRole('table',{name:'Cross-dimensional line counts'})).toHaveCount(0);
 }finally{await site.close();}
});

test('repository health renders mixed-revision observed aggregates, partial subtotals, applicability, overdue and source links',async({page})=>{
 const site=await startPagesFixture({repositoryAnalytics:true});
 const mainSha='a'.repeat(40),olderSha='b'.repeat(40),measured='2026-12-15T03:00:00.000Z';
 const mk=(overrides)=>({
  status:'fresh',sha:mainSha,measured_at:measured,run_id:200,outcome:'success',
  value:100,pass_rate:1,skipped:0,availability_reason:'verified_sample',
  applicability:'current',applicability_reason:'exact_sha',age_hours:1,overdue:false,
  latest_outcome:'success',latest_run_id:200,...overrides,
 });
 try{
  await page.route('**/data/site.json',async route=>{
   const response=await route.fetch(),data=await response.json();
   data.repository.sha=mainSha;
   data.repository.current={...data.repository.current,tests:null,rust_coverage:null,web_coverage:0.82,unit_pass:1};
   data.repository.observed={
    unit:{status:'complete',measured_domains:2,expected_domains:2,mixed_revision:true,total:6355,known_subtotal:6355,passed:6355,failed:0,skipped:0,pass_rate:1,oldest_measured_at:measured,newest_measured_at:measured},
    integration:{status:'partial',measured_domains:1,expected_domains:2,mixed_revision:false,total:null,known_subtotal:2132,passed:null,failed:null,skipped:null,pass_rate:null,oldest_measured_at:measured,newest_measured_at:measured},
    e2e:{status:'complete',measured_domains:1,expected_domains:1,mixed_revision:false,total:560,known_subtotal:560,passed:560,failed:0,skipped:0,pass_rate:1,oldest_measured_at:measured,newest_measured_at:measured},
    all:{status:'partial',measured_domains:4,expected_domains:5,mixed_revision:true,total:null,known_subtotal:9047,passed:null,failed:null,skipped:null,pass_rate:null,oldest_measured_at:measured,newest_measured_at:measured},
   };
   data.repository.health={
    'rust-test-unit':mk({status:'stale',sha:olderSha,run_id:201,latest_run_id:201,value:4228,applicability:'unchanged',applicability_reason:'inputs_unchanged',age_hours:30,overdue:true}),
    'rust-test-integration':mk({status:'unavailable',sha:null,measured_at:null,run_id:null,outcome:null,value:null,pass_rate:null,skipped:null,availability_reason:'rejected_or_incomplete_report',applicability:'unavailable',applicability_reason:'no_sample',age_hours:null,overdue:null,latest_outcome:'success',latest_run_id:202}),
    'rust-coverage':mk({status:'unavailable',sha:null,measured_at:null,run_id:null,outcome:null,value:null,pass_rate:null,skipped:null,availability_reason:'no_sample',applicability:'unavailable',applicability_reason:'no_sample',age_hours:null,overdue:null,latest_outcome:'cancelled',latest_run_id:203}),
    'web-test-unit':mk({run_id:204,latest_run_id:204,value:2127}),
    'web-test-integration':mk({run_id:205,latest_run_id:205,value:2132}),
    'web-coverage':mk({run_id:206,latest_run_id:206,value:0.82,pass_rate:null,skipped:null}),
    'e2e-playwright':mk({run_id:207,latest_run_id:207,value:560}),
   };
   await route.fulfill({response,json:data});
  });
  await page.goto(site.origin+'/#/repository');
  await expect(page.getByText('Latest observed tests')).toBeVisible();
  await expect(page.getByText('known 9,047 (4/5)')).toBeVisible();
  await expect(page.getByText(/partial subtotal, not total · mixed revisions/)).toBeVisible();
  await expect(page.getByText('inputs unchanged')).toBeVisible();
  await expect(page.getByText(/overdue/)).toBeVisible();
  await expect(page.getByText(/rejected\/incomplete report/)).toBeVisible();
  await expect(page.getByRole('link',{name:'Rust unit tests'})).toHaveAttribute('href','https://github.com/BestNathan/nession/actions/runs/201');
 }finally{await site.close();}
});
