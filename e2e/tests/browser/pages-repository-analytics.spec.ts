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
