// Read-only server-side policy evaluator. A green source Gate is NOT evidence
// of remote write authorization: only live GitHub REST state can establish
// configured rules, and real positive/negative write tests remain separate.
import assert from 'node:assert/strict';
import {pathToFileURL} from 'node:url';

// The 2026-10 migration baseline covers the original three refs only. Current
// server-side branch authorization must cover all four live Store refs.
export const GOVERNED_REFS=Object.freeze(['acceptance-results','task-results','metrics']);
export const POLICY_REFS=Object.freeze([...GOVERNED_REFS,'agent-store']);
const REPO='BestNathan/nession';
const positive=x=>Number.isSafeInteger(x)&&x>0;
const SHA=/^[a-f0-9]{40}$/;
function fail(message){throw Error('run-store-policy: '+message);}

// Only accept exact named refs. A wildcard/include-empty ruleset is not
// silently assumed to cover the protected ref; that needs a separate review.
export function coversStoreRef(rule,ref){
  if(!POLICY_REFS.includes(ref)||rule?.target!=='branch'||
     rule?.source_type!=='Repository'||rule?.source!==REPO)
    return false;
  const c=rule.conditions?.ref_name;
  if(!Array.isArray(c?.include)||!Array.isArray(c?.exclude))return false;
  const name='refs/heads/'+ref;
  return c.include.length>0&&c.exclude.length===0&&
    c.include.includes(name)&&
    c.include.every(x=>POLICY_REFS.some(ref=>'refs/heads/'+ref===x));
}

// GitHub omits `bypass_actors` from a ruleset detail unless the requesting
// identity has write access to that ruleset, and omits the `update` rule's
// stored parameters from every read (see withRuleParameters). An absent field
// therefore means "this credential cannot observe the capability", which is a
// *different fact* from "the capability is not configured". Collapsing the two
// made a real, actively enforced policy read exactly like an absent one, so
// the report names the unobservable capability instead of letting silence
// stand in for evidence of absence. This never softens the verdict:
// configuration_verified stays false in every one of these cases.
export const UNOBSERVABLE_CAPABILITIES=Object.freeze({
  detail:'ruleset_detail_not_readable_by_requesting_credential',
  bypass:'ruleset_bypass_actors_not_returned_to_requesting_credential',
  update:'ruleset_update_parameters_not_returned_by_rest',
});
// Only a candidate whose check could not even be *evaluated* is unobservable.
// A field that is present and wrong (including an explicitly empty
// bypass_actors list, or a ruleset that simply has no update rule) is an
// observable failure and must keep reporting as a real policy gap.
function unobservableCapabilities(candidates){
  if(candidates.length===0)return [];
  const named=[];
  if(candidates.some(r=>!Array.isArray(r?.rules)))named.push(UNOBSERVABLE_CAPABILITIES.detail);
  if(candidates.some(r=>!Array.isArray(r?.bypass_actors)))
    named.push(UNOBSERVABLE_CAPABILITIES.bypass);
  if(candidates.some(r=>{
    const update=(r?.rules??[]).find(x=>x?.type==='update');
    return update!==undefined&&
      typeof update?.parameters?.update_allows_fetch_and_merge!=='boolean';
  }))named.push(UNOBSERVABLE_CAPABILITIES.update);
  return named.sort();
}
// Only a dedicated Integration bypass is acceptable. RepoRole/Admin/User
// bypass permits unrelated writes; 'pull_request' cannot append an orphan
// branch, and 'exempt' is unauditable.
export function evaluateStoreRules(ref,rulesets,approvedAppId){
  if(!POLICY_REFS.includes(ref)||!Array.isArray(rulesets))
    fail('invalid target or GitHub ruleset response');
  const applicable=rulesets.filter(r=>coversStoreRef(r,ref));
  const candidates=applicable.filter(r=>r.enforcement==='active');
  const required=['creation','update','deletion','non_fast_forward','required_linear_history'];
  const hasExactBypass=rule=>{
    const bypass=rule?.bypass_actors;
    return positive(approvedAppId)&&Array.isArray(bypass)&&bypass.length===1&&
      bypass[0].actor_type==='Integration'&&
      bypass[0].actor_id===approvedAppId&&bypass[0].bypass_mode==='always';
  };
  const hasObservableRules=rule=>{
    if(!Array.isArray(rule?.rules))return false;
    const types=new Set(rule.rules.map(x=>x?.type));
    const update=rule.rules.find(x=>x?.type==='update');
    return required.every(x=>types.has(x))&&
      update?.parameters?.update_allows_fetch_and_merge===false;
  };
  const accepted=candidates.find(rule=>hasObservableRules(rule)&&hasExactBypass(rule));
  // Observable baseline passes ONLY when an active exact-ref Ruleset has all
  // five required rules (with update_allows_fetch_and_merge === false) AND no
  // observable bypass_actors violation (either exact match or omitted by
  // GitHub for a read-only token). A readable wrong/empty bypass_actors list
  // is a real observable violation and MUST remain false.
  const observableAccepted=candidates.find(rule=>
    hasObservableRules(rule)&&(!Array.isArray(rule?.bypass_actors)||hasExactBypass(rule)));
  const unobservable=accepted?[]:unobservableCapabilities(candidates);
  return {
    ref,configuration_verified:!!accepted,
    observable_configuration_verified:!!observableAccepted,
    approved_writer_app_id:approvedAppId??null,
    matching_active_ruleset_ids:candidates.map(x=>x.id).filter(positive),
    qualifying_ruleset_id:accepted?.id??null,
    observable_qualifying_ruleset_id:observableAccepted?.id??null,
    missing_requirements:accepted?[]:[
      'active exact-ref Ruleset','creation/update(no fetch/merge bypass)/deletion/non_fast_forward/required_linear_history',
      'exactly one trusted GitHub App Integration bypass with mode always',
    ],
    // `missing_requirements` records what THIS evaluation could not satisfy. It
    // is not a claim about the repository, and the difference is exactly what a
    // reader needs in order to choose Pending over Fail.
    unobservable_capabilities:unobservable,
    missing_requirements_meaning:accepted?
      'all requirements satisfied by a live read of every required field':
      unobservable.length>0?
        'unmet here because the requesting credential cannot read the field(s) named in unobservable_capabilities; this is not evidence that the repository lacks them':
        'unmet: every required field was readable and none satisfied the policy',
    // A configuration match is not a live denial test or externally
    // controlled anchor; do not collapse distinct security proofs.
    authorized_write_test_verified:false,
    denied_write_test_verified:false,
    externally_anchored:false,
  };
}
// GitHub's REST ruleset response never carries the `update` rule's parameters:
// a ruleset created with update_allows_fetch_and_merge false and one created
// with true both read back as a bare {"type":"update"} (verified 2026-10-16
// against a real ruleset and a throwaway probe). The value IS stored and IS
// exposed by GraphQL, so the live reader must merge it in before evaluation.
// evaluateStoreRules' strict `=== false` is deliberately unchanged: an absent
// or non-boolean parameter stays absent, and only a real boolean is attached.
export function withRuleParameters(detail,updateAllowsFetchAndMerge){
  if(!Array.isArray(detail?.rules)||typeof updateAllowsFetchAndMerge!=='boolean')
    return detail;
  return {...detail,rules:detail.rules.map(rule=>rule?.type==='update'
    ?{...rule,parameters:{update_allows_fetch_and_merge:updateAllowsFetchAndMerge}}
    :rule)};
}

export function validateMigrationBaseline(manifest){
  if(manifest?.schema_version!==1||
     manifest.kind!=='unanchored_run_store_migration_baseline'||
     manifest.repository!==REPO||manifest.trust_level!=='repository_main_observation_only'||
     manifest.independently_anchored!==false||!Array.isArray(manifest.stores))
    fail('invalid baseline or unsupported independence claim');
  const refs=manifest.stores.map(x=>x.ref);
  if(JSON.stringify(refs)!==JSON.stringify(GOVERNED_REFS)||
     new Set(refs).size!==GOVERNED_REFS.length)fail('baseline ref inventory mismatch');
  for(const store of manifest.stores){
    if(!SHA.test(store.head_sha??'')||!SHA.test(store.tree_sha??'')||
       store.baseline_kind!=='pre_enforcement_observation')
      fail('untrusted baseline head/tree identity');
  }
  return true;
}
export function assertTrustedAuditContext(env){
  if(env.GITHUB_REPOSITORY!==REPO||env.GITHUB_REF!=='refs/heads/main'||
     !['push','schedule','workflow_dispatch'].includes(env.GITHUB_EVENT_NAME)||
     !SHA.test(env.GITHUB_SHA??''))fail('audit may run only on trusted main');
  return true;
}
export function runTests(){
  const ref=GOVERNED_REFS[0],app=77881;
  const rule={id:44,target:'branch',source_type:'Repository',source:REPO,
    enforcement:'active',
    conditions:{ref_name:{include:['refs/heads/'+ref],exclude:[]}},
    rules:['creation','update','deletion','non_fast_forward','required_linear_history']
      .map(type=>type==='update'?{type,parameters:{update_allows_fetch_and_merge:false}}:{type}),
    bypass_actors:[{actor_id:app,actor_type:'Integration',bypass_mode:'always'}]};
  assert.equal(evaluateStoreRules(ref,[rule],app).configuration_verified,true);
  assert.equal(evaluateStoreRules(ref,[rule],app).observable_configuration_verified,true);
  assert.equal(evaluateStoreRules(ref,[rule],app).denied_write_test_verified,false);
  // Real production Ruleset now contains all four exact refs; accepting only
  // the old three would classify every valid Store as "unprotected".
  const fourStoreRule={...rule,conditions:{ref_name:{
    include:POLICY_REFS.map(x=>'refs/heads/'+x),exclude:[]}}};
  for(const store of POLICY_REFS)
    assert.equal(evaluateStoreRules(store,[fourStoreRule],app).configuration_verified,true);
  assert.equal(evaluateStoreRules('agent-store',[rule],app).configuration_verified,false);
  for(const unexpected of ['refs/heads/main','refs/heads/*',
    'refs/heads/unknown-store']){
    const widened={...fourStoreRule,conditions:{ref_name:{
      include:[...fourStoreRule.conditions.ref_name.include,unexpected],exclude:[]}}};
    for(const store of POLICY_REFS)
      assert.equal(evaluateStoreRules(store,[widened],app).configuration_verified,false);
  }
  for(const mutation of [
    {...rule,enforcement:'disabled'},
    {...rule,conditions:{ref_name:{include:['refs/heads/main'],exclude:[]}}},
    {...rule,conditions:{ref_name:{include:['refs/heads/'+ref],exclude:['refs/heads/'+ref]}}},
    {...rule,conditions:{ref_name:{include:['refs/heads/'+ref,'refs/heads/main'],exclude:[]}}},
    {...rule,rules:rule.rules.map(x=>x.type==='update'
      ?{type:'update',parameters:{update_allows_fetch_and_merge:true}}:x)},
    {...rule,rules:rule.rules.filter(x=>x.type!=='update')},
    {...rule,rules:rule.rules.filter(x=>x.type!=='deletion')},
    {...rule,bypass_actors:[]},
    {...rule,bypass_actors:[{actor_id:app,actor_type:'RepositoryRole',bypass_mode:'always'}]},
    {...rule,bypass_actors:[{actor_id:app,actor_type:'Integration',bypass_mode:'exempt'}]},
    {...rule,bypass_actors:[...rule.bypass_actors,{actor_id:1,actor_type:'User',bypass_mode:'always'}]},
  ]) {
    const evaluated=evaluateStoreRules(ref,[mutation],app);
    assert.equal(evaluated.configuration_verified,false);
    assert.equal(evaluated.observable_configuration_verified,false);
  }
  // Read-only token: bypass_actors omitted, while all five observable rules
  // (including GraphQL update_allows_fetch_and_merge === false) are valid.
  // observable_configuration_verified is true, while configuration_verified
  // remains strictly false (fail-honest; never claims full App-only Pass).
  const readOnlyValid=evaluateStoreRules(ref,[{...rule,bypass_actors:undefined}],app);
  assert.equal(readOnlyValid.observable_configuration_verified,true);
  assert.equal(readOnlyValid.configuration_verified,false);
  // Missing update_allows_fetch_and_merge or missing rule MUST fail even when
  // bypass_actors is also omitted.
  assert.equal(evaluateStoreRules(ref,[{...rule,bypass_actors:undefined,
    rules:rule.rules.map(x=>x.type==='update'?{type:'update'}:x)}],app)
    .observable_configuration_verified,false);
  assert.equal(evaluateStoreRules(ref,[{...rule,bypass_actors:undefined,
    rules:rule.rules.filter(x=>x.type!=='deletion')}],app)
    .observable_configuration_verified,false);
  // The REST shape GitHub actually returns drops the update rule's parameters,
  // which is what made a correctly configured ruleset read as unverifiable.
  // Merging the GraphQL-read value is the fix; an absent or non-boolean value
  // must still fail closed.
  const restShape={...rule,
    rules:rule.rules.map(x=>x.type==='update'?{type:'update'}:x)};
  assert.equal(evaluateStoreRules(ref,[restShape],app).configuration_verified,false);
  assert.equal(evaluateStoreRules(ref,[withRuleParameters(restShape,false)],app)
    .configuration_verified,true);
  assert.equal(evaluateStoreRules(ref,[withRuleParameters(restShape,true)],app)
    .configuration_verified,false);
  assert.deepEqual(withRuleParameters(restShape,undefined),restShape);
  assert.deepEqual(withRuleParameters(restShape,'false'),restShape);
  assert.deepEqual(withRuleParameters({id:1},false),{id:1});
  // "Unobservable by this credential" and "not configured" must stay distinct
  // facts, and a real gap must never be excused as unobservable. A readable but
  // wrong bypass, an explicitly empty bypass list, a ruleset with no update
  // rule, and no active ruleset at all are all observable failures.
  const unobservableNames=ids=>ids.map(id=>UNOBSERVABLE_CAPABILITIES[id]).sort();
  assert.deepEqual(evaluateStoreRules(ref,[rule],app).unobservable_capabilities,[]);
  assert.deepEqual(evaluateStoreRules(ref,[{...rule,bypass_actors:[]}],app)
    .unobservable_capabilities,[]);
  assert.deepEqual(evaluateStoreRules(ref,[{...rule,bypass_actors:[{actor_id:1,
    actor_type:'User',bypass_mode:'always'}]}],app).unobservable_capabilities,[]);
  assert.deepEqual(evaluateStoreRules(ref,[restShape],app).unobservable_capabilities,
    unobservableNames(['update']));
  assert.deepEqual(evaluateStoreRules(ref,[{...rule,bypass_actors:undefined}],app)
    .unobservable_capabilities,unobservableNames(['bypass']));
  assert.deepEqual(evaluateStoreRules(ref,[{...rule,bypass_actors:undefined,
    rules:undefined}],app).unobservable_capabilities,
  unobservableNames(['bypass','detail']));
  // No active exact-ref ruleset is a readable, reportable policy gap — not an
  // unsupported capability.
  assert.deepEqual(evaluateStoreRules(ref,[],app).unobservable_capabilities,[]);
  assert.deepEqual(evaluateStoreRules(ref,[{...rule,enforcement:'disabled'}],app)
    .unobservable_capabilities,[]);
  assert.match(evaluateStoreRules(ref,[{...rule,bypass_actors:undefined}],app)
    .missing_requirements_meaning,/not evidence that the repository lacks them/);
  assert.match(evaluateStoreRules(ref,[{...rule,bypass_actors:[]}],app)
    .missing_requirements_meaning,/every required field was readable/);
  assert.equal(evaluateStoreRules(ref,[rule],app+1).configuration_verified,false);
  assert.equal(evaluateStoreRules(ref,[{...rule,source:'attacker/repo'}],app).configuration_verified,false);
  assert.throws(()=>evaluateStoreRules('other',[],app),/invalid target/);
  const baseline={schema_version:1,kind:'unanchored_run_store_migration_baseline',
    repository:REPO,trust_level:'repository_main_observation_only',
    independently_anchored:false,stores:GOVERNED_REFS.map(ref=>({
      ref,head_sha:'a'.repeat(40),tree_sha:'b'.repeat(40),
      baseline_kind:'pre_enforcement_observation'}))};
  assert.equal(validateMigrationBaseline(baseline),true);
  assert.throws(()=>validateMigrationBaseline({...baseline,independently_anchored:true}),/baseline/);
  assert.throws(()=>validateMigrationBaseline({...baseline,stores:baseline.stores.slice(1)}),/inventory/);
  assert.equal(assertTrustedAuditContext({GITHUB_REPOSITORY:REPO,
    GITHUB_REF:'refs/heads/main',GITHUB_SHA:'a'.repeat(40),GITHUB_EVENT_NAME:'schedule'}),true);
  assert.throws(()=>assertTrustedAuditContext({GITHUB_REPOSITORY:REPO,
    GITHUB_REF:'refs/heads/attacker',GITHUB_SHA:'a'.repeat(40),
    GITHUB_EVENT_NAME:'workflow_dispatch'}),/trusted main/);
  console.log('Run Store policy: strict GitHub App Ruleset, migration baseline and untrusted-context fixtures passed');
}
if(process.argv[1]&&import.meta.url===pathToFileURL(process.argv[1]).href){
  if(process.argv[2]==='self-test')runTests();
  else if(process.argv[2]==='verify-baseline'){
    const {readFileSync}=await import('node:fs');
    const {fileURLToPath}=await import('node:url');
    const {resolve,dirname}=await import('node:path');
    const dir=resolve(dirname(fileURLToPath(import.meta.url)),'..');
    const file=resolve(dir,'scripts/run-store-migration-baseline.json');
    validateMigrationBaseline(JSON.parse(readFileSync(file,'utf8')));
    console.log('Run Store historical Git heads are valid migration observations, not external/WORM proof');
  } else fail('usage: self-test | verify-baseline');
}
