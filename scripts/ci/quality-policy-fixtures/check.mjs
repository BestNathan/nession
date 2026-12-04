// Evaluate the YAML's actual output consumers, including environments of
// skipped steps, with GitHub's expression parser. Workflow text is data only.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {Lexer,Parser,Evaluator,data} from '@actions/expressions';
import {JSON_SCHEMA,load} from 'js-yaml';
import {digest} from '../../../gates/lib/impact.mjs';
import {applicabilityFlags,failedQualityPlan,qualityJobOutputs} from '../quality-plan-outputs.mjs';

const yaml=load(fs.readFileSync(process.argv[2],'utf8'),{schema:JSON_SCHEMA});
const {jobs}=yaml;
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

const legacyGroups={
  'instruction-check':['instruction-contract'],'workflow-check':['workflow-conventions'],
  'rust-check':['rust-format'],'tooling-check':['ci-pr-routing-selftest'],
  'web-tests':['web-eslint','web-typecheck','web-test-unit'],
};
const identity={head:'1'.repeat(40),base:'2'.repeat(40),policy:'3'.repeat(40)};
function outputsFor(ids,applicable) {
  const flags=Object.fromEntries(applicabilityFlags.map(name=>[name,applicable]));
  const report={schemaVersion:1,enforcement:'atomic',flags,selectedIds:ids,
    matrix:{include:ids.map(id=>({id,ids:[id],kind:'gate',requires:['node'],runsOn:'ubuntu-24.04'}))}};
  return qualityJobOutputs({...report,reportDigest:digest(report)});
}
function contextFor(plan,result='success') {
  const outputs=Object.fromEntries(Object.entries(plan).map(([name,value])=>[name,String(value)]));
  return {needs:{scope:{result,outputs:{...identity,...outputs}},'atomic-receipts':{result}},
    matrix:{},steps:{plan:{outputs},changed:{outputs:identity},policy:{outputs:{sha:identity.policy}}},
    github:{event_name:'pull_request',ref:'refs/pull/1/merge'}};
}
function walk(value,visit,key='') {
  if (Array.isArray(value)) for (const item of value) walk(item,visit,key);
  else if (value && typeof value==='object') {
    for (const [name,item] of Object.entries(value)) walk(item,visit,name);
  } else if (typeof value==='string' && (key==='if' || value.startsWith('${{')) &&
      /(?:needs\.scope\.outputs|steps\.plan\.outputs)/.test(value)) visit(value);
}
const empty=outputsFor([],false);
const atomic=outputsFor(['instruction-contract'],false);
const conservative=outputsFor(['instruction-contract','rust-format'],true);
const failure=qualityJobOutputs(failedQualityPlan(identity,new Error('planner failed')));
const legacy={...conservative,atomic:false,has_gates:false,matrix:'{"include":[]}',bootstrap:JSON.stringify(legacyGroups)};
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
  for (const [job,groups] of Object.entries(legacyGroups)) {
    const steps=jobs[job].steps.filter(step=>step.env?.BOOTSTRAP_IDS);
    assert.equal(steps.length,groups.length,job+' legacy steps');
    steps.forEach((step,index)=>{
      assert.equal(evaluate(step.env.BOOTSTRAP_IDS,ctx),name==='legacy'?groups[index]:null);
      assert.equal(evaluate(step.if,ctx),name==='legacy');
    });
  }
  if (name==='failure') {
    assert.equal(evaluate(jobs['atomic-receipts'].if,ctx),false);
    assert.equal(evaluate(jobs['rust-check'].if,ctx),true);
  }
  console.log(name+' scope, matrix and consumer expressions passed');
}
const broken=contextFor({...atomic,bootstrap:''});
assert.throws(()=>evaluate(jobs['rust-check'].steps.find(step=>step.env?.BOOTSTRAP_IDS).env.BOOTSTRAP_IDS,broken));
