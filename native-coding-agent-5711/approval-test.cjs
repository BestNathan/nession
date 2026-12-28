const {chromium}=require('playwright');
const assert=require('node:assert/strict');
(async()=>{const browser=await chromium.launch({executablePath:process.env.CHROMIUM_PATH||undefined,headless:true,args:['--no-sandbox']});
const p=await browser.newPage({viewport:{width:1440,height:1000}});const errors=[];p.on('pageerror',e=>errors.push(e.message));p.on('console',m=>{if(m.type()==='error')errors.push(m.text())});
const url=process.env.PREVIEW_URL||'http://127.0.0.1:8765/native-coding-agent-5711/index.html';
const click=id=>p.locator(id).click();
const assertPending=async()=>{assert.equal(await p.locator('#attention-count').innerText(),'1');assert(await p.locator('#prompt').isDisabled())};
for(const w of [1180,1024,390,375]){
 await p.goto(url);await click('[data-np-size="'+w+'"]');assert.equal(await p.locator('#product').evaluate(e=>e.clientWidth),w);
 await click('#fixture-incident');await assertPending();assert.match(await p.locator('#identity').innerText(),/Managed Terminal/);
 if(w<600){await click('#back');await click('#back')}
 await click('.attention-row');await click('.permission-actions button:text-is("Acknowledge")');await assertPending();
 assert.match(await p.locator('.attention-row').innerText(),/Acknowledged/);
 await click('#fixture-network');assert(await p.locator('.permission-actions button:text-is("Allow once")').isDisabled());await click('#fixture-network');
 if(w===1180){await click('#fixture-lost');await click('.permission-actions button:text-is("Allow once")');await assertPending();assert.match(await p.locator('.record.permission').innerText(),/Decision unconfirmed/);await click('#fixture-refresh')}
 if(w===1024){await click('.permission-actions button:text-is("Deny")')}
 if(w===390){await click('#fixture-unknown');await click('.permission-actions button:text-is("Return to Terminal")');assert(await p.locator('#terminal-prompt').isVisible());await click('#terminal-prompt button:text-is("Allow once")');await click('#native-open')}
 if(w===375){await click('#fixture-stale')}
 await p.locator('#prompt:enabled').waitFor();assert.equal(await p.locator('#attention-count').innerText(),'0');
 assert.equal(await p.locator('#product').evaluate(e=>e.scrollWidth<=e.clientWidth),true);
 assert.equal(await p.locator('#apphead').isVisible(),w<600);console.log('PASS',w,'dedup acknowledgement offline resolution');
}
await p.goto(url);await click('#fixture-incident');await click('#fixture-stale');await click('#capabilities');await click('button:text-is("Change runtime…")');await p.locator('#runtime-mode').selectOption('native_acp');await click('#mode-confirm');assert.match(await p.locator('#identity').innerText(),/agy-a32.*Headless ACP/);
await click('#fixture-incident');await click('#fixture-unknown');assert.match(await p.locator('.record.permission').last().innerText(),/No interactive terminal/);assert.equal(await p.locator('.record.permission').last().getByText('Return to Terminal').count(),0);await click('#stop');await p.locator('#prompt:enabled').waitFor();
await click('#capabilities');await click('button:text-is("Change runtime…")');await p.locator('#runtime-mode').selectOption('managed_pty');await click('#mode-confirm');await click('#fixture-startup');await click('.record.permission:last-child button:text-is("Return to Terminal")');await click('#terminal-prompt button:text-is("Trust folder")');await click('#native-open');await p.locator('#prompt:enabled').waitFor();
await click('#fixture-manual');assert(await p.locator('#prompt').isDisabled());assert.match(await p.locator('#identity').innerText(),/Manual Terminal/);assert.deepEqual(errors,[]);console.log('PASS explicit transport switch, headless unavailable, startup trust, manual observe-only; console errors 0');await browser.close();
})().catch(e=>{console.error(e);process.exit(1)});
