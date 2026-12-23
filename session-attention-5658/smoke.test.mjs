import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
import assert from 'node:assert/strict';
import test from 'node:test';
const html=readFileSync(new URL('./index.html',import.meta.url),'utf8');
const src=html.split('<script>')[1].split('</script>')[0];
function fixture(){
 const els=new Map(), storage=new Map();const get=id=>{if(!els.has(id))els.set(id,{value:'',innerHTML:'',textContent:'',dataset:{},hidden:false,setAttribute(){},classList:{toggle(){}},focus(){},addEventListener(){},getBoundingClientRect(){return {width:280,left:0,top:0,right:280,bottom:28}},style:{},offsetWidth:280,offsetHeight:200,clientWidth:1180,clientHeight:844});return els.get(id)};
 const ctx={window:{addEventListener(){}},structuredClone,localStorage:{getItem:k=>storage.get(k),setItem:(k,v)=>storage.set(k,v)},document:{getElementById:get,addEventListener(){},querySelector(){return null},querySelectorAll(){return []}}};
 runInNewContext(src,ctx);return {get,run:code=>runInNewContext(code,ctx)};
}
test('independent queue urgent then oldest; distinct sessions',()=>{let f=fixture();assert.equal(f.run('queue(scopeSessions()).map(s=>s.id).join(",")'),'a,c,b');assert.equal(f.get('attentionCount').textContent,3)});
test('facets OR within and AND across, preserve attention',()=>{let f=fixture();assert.equal(f.run('pref().status=["Running","Completed"];scopeSessions().filter(filtered).map(s=>s.id).join(",")'),'d,e');assert.equal(f.run('pref().provider=["AGY"];scopeSessions().filter(filtered).map(s=>s.id).join(",")'),'d');assert.equal(f.run('pref().agent=["macbook"];scopeSessions().filter(filtered).length'),0);assert.equal(f.run('queue(scopeSessions()).length'),3)});
test('scope preference separation and offline knowledge',()=>{let f=fixture();assert.equal(f.run('pref().status=["Running"];scope="vol";pref().status.length'),0);assert.equal(f.run('scope="nession";pref().status[0]'),'Running');assert.equal(f.run('effective(data.find(s=>s.id==="c"))'),'Unknown');assert.equal(f.run('connected=false;queue(scopeSessions()).length'),3)});
test('one request resolution leaves session in queue; ack alone does nothing',()=>{let f=fixture();assert.equal(f.run('data[0].requests[0].read=true;queue(scopeSessions()).length'),3);assert.equal(f.run('data[0].requests.shift();queue(scopeSessions()).length'),3);assert.equal(f.run('data[0].requests.shift();queue(scopeSessions()).length'),2)});
test('frame references, external fixture controls and provenance anchors',()=>{assert.match(html,/data-nession-prototype-frame="v1"/);assert.match(html,/\.\.\/prototype-frame-2758\/frame.js/);assert.equal(html.match(/data-nession-source-link/g).length,1);for(const w of [1180,1024,390,375])assert(html.includes('data-np-size="'+w+'"'));assert(html.indexOf('id="resolveFixture"')<html.indexOf('data-np-device'));});

test('modal is outside navigation flow, count only in sidebar, no draft on close',()=>{let f=fixture();assert.match(html, /role="dialog" aria-modal="false"/);assert(!html.includes('id="chips"'));assert(html.indexOf('id="filterOverlay"')>html.indexOf('id="detail"'));f.run('setFilterOpen(true);toggleFacet("status","Running")');assert.equal(f.get('filterOverlay').hidden,false);assert.equal(f.get('activeCount').textContent,1);assert.equal(f.get('filterResult').textContent,'1 matching');f.run('setFilterOpen(false)');assert.equal(f.get('filterOverlay').hidden,true);assert.equal(f.get('activeCount').textContent,1);assert.equal(f.get('attentionCount').textContent,3);});
