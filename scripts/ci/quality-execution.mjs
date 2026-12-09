// Batch only approved static GitHub steps. New IDs and incompatible runtimes
// still receive an independent job with an authenticated, Gate-specific step.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {fileURLToPath} from 'node:url';
import {readCatalog,readSuite} from '../../gates/lib/catalog.mjs';
import {qualityProfiles} from './quality-scope.mjs';

const root=fileURLToPath(new URL('../../',import.meta.url));
const workflow=new URL('../../.github/workflows/ci-quality.yml',import.meta.url);
const light=new Set(['bash','curl','git','jq','linux','node','npm','python3']);
const begin='      # BEGIN generated isolated Gate steps\n';
const end='      # END generated isolated Gate steps';
const idPattern=/^[a-z0-9]+(?:-[a-z0-9]+)*$/;

// Keep historical plans stable. The protected policy must carry the exact
// dispatcher before it may schedule a dynamic lightweight Gate.
const standaloneStep = [
  '      - name: Execute Gate ${{ matrix.ids[0] }}',
  "        if: ${{ !cancelled() && steps.isolated.outcome == 'success' && matrix.kind == 'group' && matrix.standalone }}",
  '        env:',
  '          GATE_ID: ${{ matrix.ids[0] }}',
  '        run: trusted/scripts/ci/quality-lightweight.sh execute "$GATE_ID"',
  '',
].join('\n');

export function supportsStandaloneGates(dispatch) {
  if (!dispatch.includes('matrix.standalone')) return false;
  assert.equal(dispatch.split(standaloneStep).length,2,'invalid standalone Gate dispatcher');
  return true;
}

function steps(ids) {
  return ids.map(id => {
    assert.match(id,idPattern);
    return '      - name: Execute Gate '+id+'\n'+
      "        if: ${{ !cancelled() && steps.isolated.outcome == 'success' && matrix.kind == 'group' && contains(matrix.ids, '"+id+"') }}\n"+
      '        run: trusted/scripts/ci/quality-lightweight.sh execute '+id+'\n';
  }).join('');
}
export function approvedGroupSteps(text=fs.readFileSync(workflow,'utf8')) {
  const sections=text.split(begin);
  assert.equal(sections.length,2,'missing or duplicate generated Gate block');
  const tail=sections[1].split(end);
  assert.equal(tail.length,2,'missing or duplicate generated Gate end');
  const ids=Array.from(tail[0].matchAll(/^      - name: Execute Gate ([a-z0-9-]+)$/gm),m=>m[1]);
  assert.equal(new Set(ids).size,ids.length,'duplicate approved Gate step');
  assert.equal(tail[0],steps(ids),'unexpected static Gate command, condition or identity');
  return new Set(ids);
}

export function scheduleGateJobs(groups,registered,approved=approvedGroupSteps(),standalone=false) {
  const include=[];
  let number=0;
  for (const group of groups) {
    const remaining=[];
    for (const id of group.ids) {
      const lightweight=group.os==='linux' && group.requires.every(cap=>light.has(cap));
      if (lightweight && registered.has(id) && approved.has(id)) {
        remaining.push(id);
      } else if (standalone && lightweight && !approved.has(id)) {
        include.push({kind:'group',id:'isolated-'+id,ids:[id],standalone:true,
          requires:group.requires,runsOn:'ubuntu-24.04'});
      } else {
        include.push({kind:'gate',id,ids:[id],requires:group.requires,
          runsOn:group.os==='macos-arm64'?'macos-latest':'ubuntu-24.04'});
      }
    }
    // Bound sequential work and image warmups while preserving exact setup.
    for (let index=0;index<remaining.length;index+=12) {
      const ids=remaining.slice(index,index+12);
      if (ids.length===1) include.push({kind:'gate',id:ids[0],ids,requires:group.requires,runsOn:'ubuntu-24.04'});
      else include.push({kind:'group',id:'light-'+(++number),ids,requires:group.requires,runsOn:'ubuntu-24.04'});
    }
  }
  return {include};
}

if (process.argv[1]===fileURLToPath(import.meta.url)) {
  assert.equal(process.argv[2],'refresh-steps','usage: quality-execution.mjs refresh-steps');
  const profile=new Set(qualityProfiles.flatMap(s=>readSuite(root,s)));
  const ids=readCatalog(root).gates.filter(g=>profile.has(g.id) && g.requires.every(c=>light.has(c))).map(g=>g.id);
  const text=fs.readFileSync(workflow,'utf8');
  approvedGroupSteps(text);
  const start=text.indexOf(begin)+begin.length;
  fs.writeFileSync(workflow,text.slice(0,start)+steps(ids)+text.slice(text.indexOf(end,start)));
}
