// Evaluate the YAML's actual output consumers, including environments of
// skipped steps, with GitHub's expression parser. Workflow text is data only.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {Lexer,Parser,Evaluator,data} from '@actions/expressions';
import {JSON_SCHEMA,load} from 'js-yaml';
import {digest} from '../../../gates/lib/impact.mjs';
import {applicabilityFlags,failedQualityPlan,qualityJobOutputs} from '../quality-plan-outputs.mjs';

const extensions=[
  {name:'cancelled',minArgs:0,maxArgs:0,call:()=>new data.BooleanData(false)},
  {name:'hashFiles',minArgs:1,maxArgs:255,call:()=>new data.StringData('')},
];
const functions=new Map(extensions.map(fn=>[fn.name.toLowerCase(),fn]));
function evaluate(raw,context) {
  const expr=raw.startsWith('${{') ? raw.slice(3,-2).trim() : raw;
  const value=JSON.parse(JSON.stringify(context),data.reviver);
  const ast=new Parser(new Lexer(expr).lex().tokens,Object.keys(context),extensions).parse();
  return JSON.parse(JSON.stringify(new Evaluator(ast,value,functions).evaluate(),data.replacer));
}

// Receipt-only compatibility projections for required status names. The Gate
// matrix owns every execution; these steps only bind the authenticated plan.
const compatibilitySteps={
  'instruction-check':'Confirm selected instruction Gate outcomes',
  'workflow-check':'Confirm selected workflow Gate outcomes',
  'rust-check':'Confirm selected Rust Gate outcomes',
  'tooling-check':'Confirm selected tooling Gate outcomes',
  'web-tests':'Confirm selected Web Gate outcomes',
};
// Bounded pre-cutover fixture shape. A retained bootstrap step must be inert
// and fail closed instead of executing a second check path.
const legacyBootstrap={
  'instruction-check':['instruction-contract'],'workflow-check':['workflow-conventions'],
  'rust-check':['rust-format'],'tooling-check':['ci-pr-routing-selftest'],
  'web-tests':['web-eslint','web-typecheck','web-test-unit'],
};
const unifiedMarker='Assert single live Quality pipeline';
const obsoleteConsumers=['actionlint','analytics','controller','native','ws_baseline'];
const artifactTransport=['Publish the WS runtime baseline artifact',
  'Record the WS runtime baseline in the run summary',
  'Publish independent repository analytics verification'];

const identity={head:'1'.repeat(40),base:'2'.repeat(40),policy:'3'.repeat(40),plan_attempt:'1'};
function outputsFor(ids,applicable) {
  const flags=Object.fromEntries(applicabilityFlags.map(name=>[name,applicable]));
  const report={schemaVersion:1,enforcement:'atomic',flags,selectedIds:ids,
    matrix:{include:ids.map(id=>({id,ids:[id],kind:'gate',requires:['node'],runsOn:'ubuntu-24.04'}))}};
  return qualityJobOutputs({...report,reportDigest:digest(report)});
}
function contextFor(plan,result='success') {
  const outputs=Object.fromEntries(Object.entries(plan).map(([name,value])=>[name,String(value)]));
  return {needs:{scope:{result,outputs:{...identity,...outputs}},'atomic-receipts':{result}},
    matrix:{},steps:{plan:{outputs},changed:{outputs:identity},policy:{outputs:{sha:identity.policy,plan_attempt:identity.plan_attempt}}},
    github:{event_name:'pull_request',ref:'refs/pull/1/merge'}};
}
function walk(value,visit,key='') {
  if (Array.isArray(value)) for (const item of value) walk(item,visit,key);
  else if (value && typeof value==='object') {
    for (const [name,item] of Object.entries(value)) walk(item,visit,name);
  } else if (typeof value==='string' && (key==='if' || value.startsWith('${{')) &&
      /(?:needs\.scope\.outputs|steps\.plan\.outputs)/.test(value)) visit(value);
}

function inspect(source,{quiet=false}={}) {
  const yaml=load(source,{schema:JSON_SCHEMA});
  const {jobs}=yaml;

  // Exactly one live execution pipeline. The scope records the unified marker,
  // the receipt job waits only on the planned matrix, and no standalone native
  // or family executor remains.
  assert.ok(Array.isArray(jobs.scope.steps),'scope steps missing');
  assert.equal(jobs.scope.steps.filter(step=>step.name===unifiedMarker).length,1,
    'missing unified Quality pipeline marker');
  // #5370: Prevent self-green candidate workflows and untrusted Main-pin bypass.
  const pinStep=jobs.scope.steps.find(step=>step.name==='Pin protected Main policy for the Quality run');
  assert.ok(pinStep && typeof pinStep.run==='string' && pinStep.run.includes('git/ref/heads/main') &&
    pinStep.run.includes('compare/$policy...main'),
  'scope must pin protected Main policy revision');
  const trustedCheckout=jobs.scope.steps.find(step=>step.uses?.startsWith('actions/checkout@') &&
    step.with?.path==='trusted');
  assert.equal(trustedCheckout?.with?.ref,'${{ steps.policy.outputs.sha }}',
    'scope must checkout pinned protected Main policy into trusted/');
  assert.ok(jobs.scope.steps.some(step=>typeof step.run==='string' &&
    step.run.includes('node scripts/ci/quality-plan.mjs')),
  'scope must invoke trusted quality-plan.mjs');

  assert.ok(!Object.hasOwn(jobs,'native-macos-check'),'retired standalone native executor present');
  assert.deepEqual([...jobs['atomic-receipts'].needs].sort(),['gate','scope'],
    'atomic receipts must depend only on the planned Gate matrix');
  const receiptCheckout=jobs['atomic-receipts'].steps.find(step=>step.uses?.startsWith('actions/checkout@'));
  assert.equal(receiptCheckout?.with?.ref,'${{ needs.scope.outputs.policy }}',
    'atomic-receipts must checkout pinned protected Main policy');
  const receiptStep=jobs['atomic-receipts'].steps.find(step=>step.name==='Authenticate planned Gate jobs');
  assert.ok(receiptStep && typeof receiptStep.run==='string' &&
    receiptStep.run.includes('node scripts/ci/quality-atomic-receipts.mjs verify-matrix'),
  'atomic-receipts must invoke quality-atomic-receipts.mjs verify-matrix');
  for (const [envKey,expectedExpr] of [
    ['QUALITY_PLAN_DIGEST','${{ needs.scope.outputs.receipt_digest }}'],
    ['QUALITY_PLAN_ATTEMPT','${{ needs.scope.outputs.plan_attempt }}'],
    ['QUALITY_HEAD','${{ needs.scope.outputs.head }}'],
    ['QUALITY_BASE','${{ needs.scope.outputs.base }}'],
    ['QUALITY_POLICY_SHA','${{ needs.scope.outputs.policy }}'],
  ]) {
    assert.equal(receiptStep.env?.[envKey],expectedExpr,
      'atomic-receipts missing exact-SHA binding '+envKey);
  }
  const receiptPlanDownload=jobs['atomic-receipts'].steps.find(step=>step.uses?.startsWith('actions/download-artifact@'));
  assert.equal(receiptPlanDownload?.with?.name,'quality-impact-${{ github.run_id }}-${{ needs.scope.outputs.plan_attempt }}',
    'atomic-receipts must download scope plan_attempt artifact');
  assert.ok(!jobs.scope.steps.some(step=>step.uses?.startsWith('actions/download-artifact@') &&
    step.with?.name==='quality-policy-${{ github.run_id }}'),
    'scope must not depend on quality-policy artifact download across full reruns');
  // Required status contexts rust-check and web-check must fail closed on
  // scope/atomic-receipts failure and cannot turn self-green.
  assert.deepEqual([...jobs['rust-check'].needs].sort(),['atomic-receipts','scope'],
    'rust-check must depend on scope and atomic-receipts');
  const rustConfirm=jobs['rust-check'].steps.find(step=>step.name===compatibilitySteps['rust-check']);
  assert.ok(rustConfirm && typeof rustConfirm.run==='string' &&
    rustConfirm.run.includes('test "$SCOPE/$RECEIPTS" = success/success') &&
    rustConfirm.env?.SCOPE==='${{ needs.scope.result }}' &&
    rustConfirm.env?.RECEIPTS==='${{ needs.atomic-receipts.result }}',
  'rust-check must fail closed on scope or atomic-receipts failure');
  assert.deepEqual([...jobs['web-check'].needs].sort(),
    ['atomic-receipts','instruction-check','rust-check','scope','tooling-check','web-tests','workflow-check'],
    'web-check must aggregate scope, atomic-receipts, and all family jobs');
  const webEnforce=jobs['web-check'].steps.find(step=>step.name==='Enforce applicable Quality results at the stable check name');
  assert.ok(webEnforce && typeof webEnforce.run==='string' &&
    webEnforce.run.includes('assert.equal(needs.scope.result,"success"') &&
    webEnforce.run.includes('assert.equal(needs["atomic-receipts"].result,"success"'),
  'web-check must fail closed on scope or atomic-receipts failure');
  for (const [job,step] of Object.entries(compatibilitySteps)) {
    assert.ok(jobs[job],'missing compatibility projection '+job);
    assert.equal(jobs[job].steps.filter(item=>item.name===step).length,1,job+' confirmation step');
    for (const item of jobs[job].steps) {
      if (typeof item.run==='string') assert.ok(!item.run.includes('./gates/run'),
        job+' must not execute Gate commands');
    }
  }
  for (const [name,job] of Object.entries(jobs)) {
    for (const step of job.steps ?? []) {
      if (name!=='gate' && step.name!==unifiedMarker && typeof step.run==='string') {
        assert.ok(!step.run.includes('./gates/run'),'Gate executed outside the matrix in '+name);
      }
      if (step.env?.BOOTSTRAP_IDS) {
        assert.match(String(step.run??''),/exit 1/,
          'retained bootstrap step must fail closed instead of executing');
      }
    }
  }
  for (const [name,job] of Object.entries(jobs)) {
    const text=JSON.stringify(job);
    for (const flag of obsoleteConsumers) {
      // #5315's analytics evidence block in tooling-check is genuine trusted-main
      // observation, not a second Gate executor; it is the only admitted
      // consumer of the retired analytics applicability flag.
      if (flag==='analytics' && name==='tooling-check') continue;
      assert.ok(!new RegExp('needs\\.scope\\.outputs\\.'+flag+'\\b').test(text),
        'obsolete applicability consumer '+flag);
    }
  }
  // The explicit native acceptance dispatch runs inside the same matrix and
  // must skip ordinary Rust/Web compatibility jobs; only PR events can
  // supply PR Quality evidence. Preserve their stable workflow identity.
  const nativeMetadataJobs = ['scope','gate','atomic-receipts'];
  assert.deepEqual(yaml.permissions,{contents:'read'},'Quality default permissions must remain read-only');
  for (const [name,job] of Object.entries(jobs)) {
    if (nativeMetadataJobs.includes(name)) {
      assert.deepEqual(job.permissions,{contents:'read',actions:'read','pull-requests':'read'},
        'native metadata permission must remain read-only and job-scoped');
    } else assert.ok(!job.permissions?.['pull-requests'],'native metadata permission outside authenticated jobs');
  }
  assert.equal(jobs.gate['timeout-minutes'],60,'native Quality matrix must retain the established integer timeout ceiling');
  assert.equal(yaml['run-name'],"${{ github.event_name == 'workflow_dispatch' && format('Chrome Linux extension {0}', inputs.candidate_sha) || 'CI / Quality Gate' }}",
    'ordinary Quality workflow identity must remain stable');
  assert.deepEqual(Object.keys(yaml.on.workflow_dispatch.inputs).sort(),['candidate_sha','policy_sha']);
  assert.ok(yaml.concurrency.group.includes("github.event_name == 'workflow_dispatch'") &&
    yaml.concurrency.group.includes('inputs.candidate_sha'),'missing dedicated explicit dispatch concurrency');
  assert.ok(!evaluate(yaml.concurrency['cancel-in-progress'],{github:{event_name:'workflow_dispatch'}}),
    'explicit Chrome runs must not cancel each other');
  const admission=jobs.scope.steps.find(item=>item.name==='Authenticate exact Chrome extension admission');
  assert.equal(admission?.if,"github.event_name == 'workflow_dispatch'");
  assert.equal(admission?.['working-directory'],'trusted');
  assert.equal(admission?.run,'node scripts/ci/chrome-linux-runtime/admission.mjs');
  const checkouts=jobs.gate.steps.filter(step=>step.uses?.startsWith('actions/checkout@'));
  const nativeCheckout=checkouts.find(step=>step.if==="matrix.kind == 'gate' && contains(matrix.requires, 'native-chrome-linux')");
  const ordinaryCheckout=checkouts.find(step=>step.if==="matrix.kind == 'gate' && !contains(matrix.requires, 'native-chrome-linux')");
  assert.deepEqual(nativeCheckout?.with,{path:'trusted',ref:'${{ needs.scope.outputs.policy }}','fetch-depth':0,'persist-credentials':false},
    'native Chrome Gate must checkout protected policy separately');
  assert.deepEqual(ordinaryCheckout?.with,{ref:'${{ needs.scope.outputs.head }}','fetch-depth':0,'persist-credentials':false},
    'ordinary Gate must checkout exact source without retaining credentials');
  const gateExecute=jobs.gate.steps.find(step=>step.name==='Execute Gate ${{ matrix.id }}');
  assert.equal(gateExecute?.env?.GH_TOKEN,"${{ matrix.id == 'chrome-native-linux' && contains(matrix.requires, 'native-chrome-linux') && github.token || '' }}",
    'ordinary non-native candidate Gate must not receive the admission token');
  assert.ok(gateExecute?.run?.includes('unset GH_TOKEN\n  ./gates/run "$GATE_ID"'),
    'ordinary non-native Gate must restore the credential-free environment');
  assert.equal(gateExecute?.env?.QUALITY_NATIVE_RECEIPT_FILE,"${{ format('{0}/chrome-native-receipt.log', runner.temp) }}",
    'native receipt must be confined to private runner storage');
  assert.equal((gateExecute?.run?.match(/cat "\$QUALITY_NATIVE_RECEIPT_FILE"/g)??[]).length,1,
    'native Gate must emit its trusted receipt after the canonical runner');
  const templateComparison='cmp scripts/ci/chrome-linux-runtime/native-gate-template.sh "$RUNNER_TEMP/native-gate-candidate.sh"';
  const templateInstall='install -m 755 scripts/ci/chrome-linux-runtime/native-gate-template.sh gates/checks/chrome-native-linux.sh';
  const registeredComparison='cmp gates/checks/chrome-native-linux.sh "$RUNNER_TEMP/native-gate-candidate.sh"';
  const nativeRun=gateExecute?.run?.indexOf('./gates/run "$GATE_ID"');
  const nativeReceipt=gateExecute?.run?.indexOf('cat "$QUALITY_NATIVE_RECEIPT_FILE"');
  assert.ok(gateExecute?.run?.includes(registeredComparison) &&
    gateExecute.run.indexOf(templateComparison) >= 0 &&
    gateExecute.run.indexOf(templateComparison) < gateExecute.run.indexOf(templateInstall) &&
    gateExecute.run.indexOf(templateInstall) < nativeRun && nativeRun < nativeReceipt,
    'native Gate registration must verify and execute the protected template through gates/run');
  assert.ok(gateExecute?.run?.includes('test -x gates/checks/chrome-native-linux.sh') &&
    gateExecute.run.includes('cd trusted\n  [[ "$(git rev-parse HEAD)" == "$EXACT_POLICY" ]]') &&
    gateExecute.run.includes('[[ " $REQUIRED_CAPABILITIES " == *" native-chrome-linux "* ]]'),
    'native Gate must bind protected policy, selector and capability');
  const ordinaryPlan = jobs.gate.steps.find(step=>step.uses?.startsWith('actions/download-artifact@') &&
    step.with?.name==='quality-impact-${{ github.run_id }}-${{ needs.scope.outputs.plan_attempt }}');
  assert.equal(ordinaryPlan?.if,"github.event_name != 'workflow_dispatch' && matrix.id == 'chrome-native-linux' && contains(matrix.requires, 'native-chrome-linux')",
    'ordinary native Gate must consume scope plan_attempt Quality plan');
  const explicitReceipt=jobs['atomic-receipts'].steps.find(step=>step.name==='Authenticate explicit Chrome acceptance Gate');
  assert.equal(explicitReceipt?.if,"github.event_name == 'workflow_dispatch'");
  assert.equal(explicitReceipt?.run,'node scripts/ci/chrome-linux-runtime/verify-attempt.mjs',
    'explicit Chrome acceptance must authenticate the native Gate receipt');
  for (const result of ['success','failure']) {
    const ctx=contextFor(outputsFor(['rust-format'],true),result);
    ctx.github.event_name='workflow_dispatch';
    for (const name of Object.keys(compatibilitySteps).concat('web-check')) {
      assert.equal(evaluate(jobs[name].if,ctx),false,
        'explicit Chrome dispatch must skip ordinary '+name);
    }
  }

  const gateSteps=jobs.gate.steps.map(step=>step.name);
  for (const name of artifactTransport) assert.ok(gateSteps.includes(name),'missing artifact transport '+name);

  const empty=outputsFor([],false);
  const atomic=outputsFor(['instruction-contract'],false);
  const conservative=outputsFor(['instruction-contract','rust-format'],true);
  const failure=qualityJobOutputs(failedQualityPlan(identity,new Error('planner failed')));
  const legacy={...conservative,atomic:false,has_gates:false,matrix:'{"include":[]}',
    bootstrap:JSON.stringify(legacyBootstrap)};
  for (const [name,outputs] of Object.entries({atomic,empty,conservative,failure,legacy})) {
    const ctx=contextFor(outputs,name==='failure'?'failure':'success');
    // Job outputs must originate at their declared producer. Missing boolean
    // flags are otherwise easy to misread as a successful inapplicable job.
    for (const [key,expr] of Object.entries(jobs.scope.outputs)) {
      assert.equal(evaluate(expr,ctx),ctx.needs.scope.outputs[key],name+' scope output '+key);
    }
    walk(jobs,expr=>evaluate(expr,ctx));
    assert.deepEqual(evaluate(jobs.gate.strategy.matrix,ctx),JSON.parse(outputs.matrix));
    assert.equal(evaluate(jobs.gate.if,ctx),outputs.has_gates);
    for (const job of Object.keys(compatibilitySteps)) {
      for (const step of jobs[job].steps.filter(item=>item.env?.BOOTSTRAP_IDS)) {
        assert.equal(evaluate(step.if,ctx),name==='legacy',job+' bootstrap branch must stay inert');
      }
    }
    if (name==='failure') {
      assert.equal(evaluate(jobs['atomic-receipts'].if,ctx),false);
      assert.equal(evaluate(jobs['rust-check'].if,ctx),true);
    }
    if (!quiet) console.log(name+' scope, matrix and consumer expressions passed');
  }
  const stub=jobs['rust-check'].steps.find(step=>step.env?.BOOTSTRAP_IDS);
  if (stub) {
    const broken=contextFor({...atomic,bootstrap:''});
    assert.throws(()=>evaluate(stub.env.BOOTSTRAP_IDS,broken));
  }
}

const source=fs.readFileSync(process.argv[2],'utf8');
inspect(source);

// Deterministic negative self-test: each reintroduction must be rejected by
// the assertions above, so a green preflight cannot mean nothing was checked.
const mutations=[
  ['native PR write permission', text=>text.replace('pull-requests: read','pull-requests: write'),
    /native metadata permission must remain read-only and job-scoped/],
  ['dynamic native job timeout', text=>text.replace('timeout-minutes: 60',"timeout-minutes: ${{ contains(matrix.requires, 'native-chrome-linux') && 60 || 45 }}"),
    /native Quality matrix must retain the established integer timeout ceiling/],
  ['dynamic ordinary Quality run name', text=>text.replace(
    "|| 'CI / Quality Gate' }}",' || github.event.pull_request.title }}'),
    /ordinary Quality workflow identity must remain stable/],
  ['unexpected ordinary token exposure', text=>text.replace(
    "GH_TOKEN: ${{ matrix.id == 'chrome-native-linux' && contains(matrix.requires, 'native-chrome-linux') && github.token || '' }}",
    "GH_TOKEN: ${{ github.token }}"),/ordinary non-native candidate Gate must not receive the admission token/],
  ['empty credential variable reaches ordinary candidate', text=>text.replace('unset GH_TOKEN','true'),
    /ordinary non-native Gate must restore the credential-free environment/],
  ['lost explicit native receipt', text=>text.replace('cat "$QUALITY_NATIVE_RECEIPT_FILE"','echo missing'),
    /native Gate must emit its trusted receipt after the canonical runner/],
  ['missing protected native template comparison', text=>text.replace(
    'cmp scripts/ci/chrome-linux-runtime/native-gate-template.sh "$RUNNER_TEMP/native-gate-candidate.sh"', 'echo unchecked'),
    /native Gate registration must verify and execute the protected template through gates\/run/],
  ['missing protected registered Gate comparison', text=>text.replace(
    'cmp gates/checks/chrome-native-linux.sh "$RUNNER_TEMP/native-gate-candidate.sh"','echo unchecked'),
    /native Gate registration must verify and execute the protected template through gates\/run/],
  ['native checkout candidate-controlled', text=>text.replace(
    "if: matrix.kind == 'gate' && contains(matrix.requires, 'native-chrome-linux')\n        with:\n          path: trusted\n          ref: ${{ needs.scope.outputs.policy }}", "if: matrix.kind == 'gate' && contains(matrix.requires, 'native-chrome-linux')\n        with:\n          path: trusted\n          ref: ${{ needs.scope.outputs.head }}"),
    /native Chrome Gate must checkout protected policy separately/],
  ['explicit Chrome receipt bypass', text=>text.replace(
    'run: node scripts/ci/chrome-linux-runtime/verify-attempt.mjs','run: echo bypassed'),
    /explicit Chrome acceptance must authenticate the native Gate receipt/],
  ['ordinary Web status for explicit Chrome dispatch', text=>text.replace(
    "if: ${{ !cancelled() && github.event_name != 'workflow_dispatch' }}",
    'if: ${{ !cancelled() }}'),/explicit Chrome dispatch must skip ordinary web-check/],
  ['standalone native executor', text=>text.replace('\n  gate:\n',
    '\n  native-macos-check:\n    runs-on: macos-14\n    steps:\n      - run: echo retired\n  gate:\n'),
  /retired standalone native executor/],
  ['missing unified marker', text=>text.replace(unifiedMarker,'Assert something else'),
    /missing unified Quality pipeline marker/],
  ['native receipt dependency', text=>text.replace(
    '    needs: [scope, gate]\n    if:',
    '    needs: [scope, gate, native-macos-check]\n    if:'),
  /atomic receipts must depend only on the planned Gate matrix/],
  ['family Gate execution', text=>text.replace(
    '      - name: Retire legacy instruction bootstrap execution\n',
    '      - name: Legacy inline workflow lint\n        run: ./gates/run workflow-actionlint\n'
      +'      - name: Retire legacy instruction bootstrap execution\n'),
  /must not execute Gate commands/],
  ['obsolete applicability consumer', text=>text.replace(
    '${{ needs.scope.outputs.head }}','${{ needs.scope.outputs.native }}'),
  /obsolete applicability consumer native/],
  ['executable bootstrap branch', text=>text.replace(
    '          echo "::error::atomic=false Quality bootstrap execution is retired"\n          exit 1\n',
    '          echo ok\n'),
  /retained bootstrap step must fail closed/],
  ['missing artifact transport', text=>text.replace(
    '- name: Publish the WS runtime baseline artifact','- name: Publish nothing'),
  /missing artifact transport/],
  ['self-green rust-check', text=>text.replace(
    'run: test "$SCOPE/$RECEIPTS" = success/success','run: echo ok'),
  /rust-check must fail closed on scope or atomic-receipts failure/],
  ['self-green web-check', text=>text.replace(
    'assert.equal(needs["atomic-receipts"].result,"success","Gate receipts failed");','// bypassed'),
  /web-check must fail closed on scope or atomic-receipts failure/],
  ['untrusted scope checkout', text=>text.replace(
    'ref: ${{ steps.policy.outputs.sha }}','ref: ${{ github.event.pull_request.head.sha }}'),
  /scope must checkout pinned protected Main policy into trusted/],
  ['bypassed atomic-receipts verifier', text=>text.replace(
    'node scripts/ci/quality-atomic-receipts.mjs verify-matrix','echo bypassed'),
  /atomic-receipts must invoke quality-atomic-receipts\.mjs verify-matrix/],
  ['unbound atomic-receipts head SHA', text=>text.replace(
    'QUALITY_HEAD: ${{ needs.scope.outputs.head }}','QUALITY_HEAD: stale'),
  /atomic-receipts missing exact-SHA binding QUALITY_HEAD/],
];
for (const [label,mutate,pattern] of mutations) {
  const mutated=mutate(source);
  if (mutated===source) throw new Error(label+' mutation did not apply');
  assert.throws(()=>inspect(mutated,{quiet:true}),pattern,label+' mutation was not rejected');
}
console.log('negative workflow fixtures rejected: '+mutations.length);
