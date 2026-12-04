// The SC-08 verdict requires actual hosted registry transitions and ordinary
// Quality readback. The protected-main manifest supplies only GitHub locators.
import assert from 'node:assert/strict';
import {readActivationHealth,readRegistryBootstrapPublication,readRegistryPolicyHealth} from './ci/quality-plan-review.mjs';
import {SOURCE_BINDINGS} from './evidence/bindings.mjs';
import {extractSection,parseAcceptanceReport} from './requirement-acceptance.mjs';

const repo='BestNathan/nession';
const sha=/^[a-f0-9]{40}$/;
const operations=['recover','rollback'];
const reviewedActivation=SOURCE_BINDINGS.find(binding=>binding.id==='quality-activation-4936').observation;

export async function readQualityLifecycle(target,get,readHealth=readRegistryPolicyHealth,
  readActivation=readActivationHealth,readBootstrap=readRegistryBootstrapPublication) {
  assert.match(target,sha,'missing protected main Acceptance source');
  const api=resource=>get('/repos/'+repo+'/'+resource);
  const lineage=await api('compare/'+target+'...main?per_page=1');
  assert.equal(lineage.merge_base_commit?.sha,target,'Acceptance source is outside protected main');
  const file=await api('contents/gates/quality-policy-lifecycle-evidence.json?ref='+target);
  assert.equal(file.type,'file');
  assert.equal(file.encoding,'base64');
  assert.ok(file.size>0 && file.size<=32768,'invalid lifecycle locator manifest size');
  const manifest=JSON.parse(Buffer.from(file.content,'base64').toString('utf8'));
  assert.equal(manifest.issue,4921);
  assert.equal(manifest.schemaVersion,1);
  assert.deepEqual(manifest.observations.map(({publication})=>publication.expected.operation),operations);
  assert.ok(manifest.bootstrap,'missing authenticated registry bootstrap locator');
  const [activation,bootstrap,verified,main]=await Promise.all([
    readActivation(reviewedActivation,get),
    readBootstrap(manifest.bootstrap,get),
    Promise.all(manifest.observations.map(locator=>readHealth(locator,get))),
    api('branches/main'),
  ]);
  assert.equal(activation.activePolicy,reviewedActivation.activation,'activation source differs from reviewed merge');
  assert.equal(main.protected,true,'main Quality contexts are unprotected');
  for (const context of ['rust-check','web-check','nession/convergence-qualification']) {
    assert.ok(main.protection?.required_status_checks?.checks?.some(check=>check.context===context&&check.app_id===15368),
      'missing required GitHub Actions context '+context);
  }
  const [activated,bootstrapSource]=await Promise.all([
    api('compare/'+activation.activePolicy+'...'+target+'?per_page=1'),
    api('compare/'+bootstrap.policy.revision+'...'+target+'?per_page=1'),
  ]);
  assert.equal(bootstrapSource.merge_base_commit?.sha,bootstrap.policy.revision,
    'registry bootstrap Quality source is outside accepted main history');
  assert.equal(activated.merge_base_commit?.sha,activation.activePolicy,'reviewed activation is outside accepted main history');
  for (const [index,{publication,head,health}] of verified.entries()) {
    assert.equal(publication.operation,operations[index]);
    const source=await api('compare/'+head+'...'+target+'?per_page=1');
    assert.equal(source.merge_base_commit?.sha,head,'health observation is outside the accepted main history');
    assert.equal(health.selected,health.executed,'incomplete ordinary Quality evidence');
    if (index===0) {
      const initial=await api('compare/'+bootstrap.bootstrap+'...'+publication.commit+'?per_page=1');
      assert.equal(initial.merge_base_commit?.sha,bootstrap.bootstrap,
        'registry recovery is outside the authenticated bootstrap history');
      continue;
    }
    const earlier=verified[index-1].publication;
    assert.ok(Date.parse(earlier.publishedAt)<Date.parse(publication.publishedAt),
      'registry transitions are out of chronological order');
    const registry=await api('compare/'+earlier.commit+'...'+publication.commit+'?per_page=1');
    assert.equal(registry.merge_base_commit?.sha,earlier.commit,'transitions are from different registry histories');
  }
  return [
    {operation:'activate',health:activation.health,review:activation.review,commit:activation.activePolicy},
    {operation:'bootstrap',health:bootstrap.health,publication:{...bootstrap,commit:bootstrap.bootstrap}},
    ...verified.map(({publication,health})=>({operation:publication.operation,publication,health})),
  ];
}

export async function qualifyQualityLifecycleResult(result,read) {
  if (result.issue!==4921 || result.stage!=='post-merge' ||
      !result.criteria.some(item=>item.criterion==='SC-08' && item.result!=='Fail')) return result;
  let evaluation;
  try {
    const proof=await read(result.target_ref);
    evaluation={result:'Pass',summary:'Hosted transitions and ordinary Quality were authenticated.',
      evidence:proof.map(({operation,publication,review,commit,health})=>({type:'workflow',
        value:(publication ? operation+' publication run '+publication.run+'/'+publication.attempt+' at '+publication.commit
          : 'activation review run '+review.run+'/'+review.attempt+' and protected merge '+commit)+
          ', ordinary Quality run '+health.run+'/'+health.attempt}))};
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
