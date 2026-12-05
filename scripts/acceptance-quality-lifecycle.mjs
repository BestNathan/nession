// SC-08 verifies the actual protected registry cutover and its ordinary Quality run.
import assert from 'node:assert/strict';
import {readRegistryBootstrapPublication,readRegistryBootstrapHealth} from './ci/quality-plan-review.mjs';
import {extractSection,parseAcceptanceReport} from './requirement-acceptance.mjs';

const repo='BestNathan/nession';
const sha=/^[a-f0-9]{40}$/;

export async function readQualityLifecycle(target,get,readAdmission=readRegistryBootstrapHealth,
  readBootstrap=readRegistryBootstrapPublication) {
  assert.match(target,sha,'missing protected main Acceptance source');
  const api=resource=>get('/repos/'+repo+'/'+resource);
  const [lineage,file,main]=await Promise.all([
    api('compare/'+target+'...main?per_page=1'),
    api('contents/gates/quality-policy-lifecycle-evidence.json?ref='+target),
    api('branches/main'),
  ]);
  assert.equal(lineage.merge_base_commit?.sha,target,'Acceptance source is outside protected main');
  assert.equal(file.type,'file');
  assert.equal(file.encoding,'base64');
  assert.ok(file.size>0 && file.size<=32768,'invalid lifecycle locator manifest size');
  const manifest=JSON.parse(Buffer.from(file.content,'base64').toString('utf8'));
  const fields=['bootstrap','issue','schemaVersion'];
  if (Object.hasOwn(manifest,'admission')) fields.unshift('admission');
  assert.deepEqual(Object.keys(manifest).sort(),fields);
  assert.equal(manifest.issue,4921);
  assert.equal(manifest.schemaVersion,2);
  assert.equal(main.protected,true,'main Quality contexts are unprotected');
  for (const context of ['rust-check','web-check','nession/convergence-qualification']) {
    assert.ok(main.protection?.required_status_checks?.checks?.some(check=>check.context===context&&check.app_id===15368),
      'missing required GitHub Actions context '+context);
  }
  assert.match(manifest.bootstrap?.runId,/^[1-9]\d*$/,'missing bootstrap publication run');
  const [bootstrap,approvals]=await Promise.all([
    readBootstrap(manifest.bootstrap,get),
    api('actions/runs/'+manifest.bootstrap.runId+'/approvals'),
  ]);
  assert.deepEqual(approvals,[],'registry bootstrap required human approval');
  let admission=manifest.admission;
  if (!Object.hasOwn(manifest,'admission')) {
    const runs=await api('actions/workflows/ci-quality.yml/runs?branch=main&event=push&head_sha='+target+'&per_page=2');
    assert.equal(runs.total_count,1,'expected a unique ordinary Quality run for the acceptance source');
    assert.equal(runs.workflow_runs?.length,1,'incomplete ordinary Quality run inventory');
    const [run]=runs.workflow_runs;
    assert.equal(run.head_sha,target,'ordinary Quality run belongs to a different acceptance source');
    assert.equal(run.event,'push');
    assert.equal(run.head_branch,'main');
    assert.ok(Number.isSafeInteger(run.id) && run.id>0,'invalid ordinary Quality run ID');
    admission={head:target,runId:String(run.id)};
  }
  const {head,health}=await readAdmission(admission,bootstrap,get);
  const [bootstrapSource,admissionSource]=await Promise.all([
    api('compare/'+bootstrap.policy.revision+'...'+target+'?per_page=1'),
    api('compare/'+head+'...'+target+'?per_page=1'),
  ]);
  assert.equal(bootstrapSource.merge_base_commit?.sha,bootstrap.policy.revision,
    'registry bootstrap Quality source is outside accepted main history');
  assert.equal(admissionSource.merge_base_commit?.sha,head,'health observation is outside the accepted main history');
  assert.equal(health.registry.commit,bootstrap.bootstrap,'ordinary Quality pinned a different registry commit');
  assert.equal(health.selected,health.executed,'incomplete ordinary Quality evidence');
  return [
    {operation:'bootstrap',health:bootstrap.health,publication:{...bootstrap,commit:bootstrap.bootstrap}},
    {operation:'registry-admission',health,commit:bootstrap.bootstrap},
  ];
}

export async function qualifyQualityLifecycleResult(result,read) {
  if (result.issue!==4921 || result.stage!=='post-merge' ||
      !result.criteria.some(item=>item.criterion==='SC-08' && item.result!=='Fail')) return result;
  let evaluation;
  try {
    const proof=await read(result.target_ref);
    evaluation={result:'Pass',summary:'Direct registry publication and ordinary Quality admission were authenticated.',
      evidence:proof.map(({operation,publication,commit,health})=>({type:'workflow',
        value:(publication ? operation+' publication run '+publication.run+'/'+publication.attempt+' at '+publication.commit
          : operation+' pinned '+commit)+', ordinary Quality run '+health.run+'/'+health.attempt}))};
  } catch (error) {
    const detail=error.message.replace(/\s+/g,' ').slice(0,220);
    evaluation={result:'Pending',summary:'Authenticated hosted lifecycle evidence is incomplete. '+detail,evidence:[]};
  }
  return {...result,criteria:result.criteria.map(item=>item.criterion==='SC-08' ? {...item,...evaluation} : item)};
}

export async function verifyQualityLifecycleClosure(issue,get) {
  if (issue.number!==4921) return;
  const row=parseAcceptanceReport(extractSection(issue.body,'Acceptance Report')).rows.get('SC-08');
  assert.equal(row?.result,'Pass','Quality lifecycle requires a verified SC-08 Pass');
  const target=/(?:^|; )ref ([a-f0-9]{40})(?:;|$)/.exec(row.evidence)?.[1];
  await readQualityLifecycle(target ?? '',get);
}
