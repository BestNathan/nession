import {test,expect} from '@playwright/test';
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
