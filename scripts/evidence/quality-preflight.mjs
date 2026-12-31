// Read back a protected automatic Quality qualification from GitHub.
import assert from 'node:assert/strict';
import {digest} from '../../gates/lib/impact.mjs';
import {verifyQualificationWorkloads} from '../ci/quality-plan-qualification.mjs';
import {verifyJobArtifact} from '../ci/quality-impact-receipts.mjs';
import {inspectQualityRunnerProducerPr,inspectQualityWorkflowProducerPr,runnerProducer} from '../ci/quality-workflow-admission.mjs';
import {workflow} from '../ci/quality-impact.mjs';
import {completedStep,only,successfulJob} from './quality-attempt.mjs';
import {readQualityArtifact} from './quality-artifact.mjs';
import {readAttemptJobs} from './reader.mjs';

const gitHubId = /^[1-9]\d*$/;

export const automaticPreflightWorkflow = '.github/workflows/release-staging-convergence.yml';

export async function automaticWorkflowReceipt(expected,pr,read,readArtifact=readQualityArtifact) {
  const statuses=await read('commits/'+expected.head+'/statuses?per_page=100');
  const status=statuses.find(item=>item.context==='nession/convergence-qualification');
  if (status?.description!=='Independent Quality workflow preflight passed') return false;
  assert.equal(status.state,'success','Quality preflight status is not successful');
  const path='https://github.com/'+expected.repo+'/actions/runs/';
  assert.ok(status.target_url?.startsWith(path),'foreign preflight status target');
  const id=status.target_url.slice(path.length);
  assert.match(id,gitHubId,'invalid preflight run ID');
  if (expected.preflightRun) assert.equal(id,expected.preflightRun,'reviewed historical preflight run differs');
  const [current, definition, main] = await Promise.all([
    read('actions/runs/'+id),
    read('actions/workflows/release-staging-convergence.yml'),
    read('branches/main'),
  ]);
  assert.equal(definition.path,automaticPreflightWorkflow);
  assert.equal(main.protected,true,'unprotected preflight control branch');
  assert.match(String(current.run_attempt),gitHubId);
  const attempt='actions/runs/'+id+'/attempts/'+current.run_attempt;
  const run=await read(attempt);
  assert.equal(String(run.id),id);
  assert.equal(run.run_attempt,current.run_attempt);
  assert.equal(run.workflow_id,definition.id);
  assert.equal(run.path,automaticPreflightWorkflow);
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  assert.equal(run.head_branch,pr.head.ref);
  const reusablePath=expected.repo+'/.github/workflows/ci-quality-policy-preflight.yml';
  const reusable=only(run.referenced_workflows.filter(item=>item.path.startsWith(reusablePath+'@')),
    'protected preflight workflow reference');
  assert.equal(reusable.ref,'refs/heads/main');
  assert.equal(reusable.sha,pr.base.sha);
  assert.equal(reusable.path,reusablePath+'@'+pr.base.sha);
  assert.equal(pr.head.repo.full_name,expected.repo);
  assert.equal(pr.base.repo.full_name,expected.repo);
  assert.equal(pr.base.ref,'main');
  assert.equal(pr.head.sha,expected.head);
  assert.ok(Array.isArray(run.pull_requests),'missing preflight PR mapping');
  if (run.pull_requests.length || !pr.merged_at) {
    const mapping=only(run.pull_requests.filter(item=>item.number===pr.number),'preflight PR mapping');
    assert.equal(mapping.head.sha,expected.head);
    assert.equal(mapping.base.ref,'main');
    assert.equal(mapping.base.sha,pr.base.sha);
  }
  assert.equal(run.event,'pull_request_target');
  assert.equal(run.repository?.full_name,expected.repo);
  assert.equal(run.head_repository?.full_name,expected.repo);
  assert.equal(run.head_sha,expected.head,'preflight belongs to a different source');
  const [{jobs},artifacts,lineage]=await Promise.all([
    readAttemptJobs(read,attempt+'/jobs?per_page=100'),
    read('actions/runs/'+id+'/artifacts?per_page=100'),
    read('compare/'+pr.base.sha+'...main?per_page=1'),
  ]);
  assert.equal(lineage.merge_base_commit?.sha,pr.base.sha,'unprotected preflight control revision');
  const finish=only(jobs.filter(job=>job.name==='finish_quality_preflight'),'Quality qualification verdict');
  successfulJob(finish,run);
  completedStep(finish,'Publish the independent Quality preflight verdict');
  const result=only(jobs.filter(job=>job.name==='quality_preflight / automatic_result'),'automatic Quality preflight result');
  successfulJob(result,run);
  completedStep(result,'Require the complete protected preflight');
  const inspect=only(jobs.filter(job=>job.name==='quality_preflight / inspect'),'automatic Quality preflight inspection');
  successfulJob(inspect,run);
  completedStep(inspect,'Authenticate observed planner outputs');
  completedStep(inspect,'Preserve authenticated planner exercise');
  if (expected.requireRunnerContract===true) {
    completedStep(inspect,'Verify candidate Gate runner contract');
  }
  const artifact=verifyJobArtifact(artifacts,'quality-planner-qualification-'+id+'-'+run.run_attempt,
    inspect,run,{head:expected.head});
  const {qualificationDigest,...proof}=await readArtifact(artifact,'quality-planner-qualification.json');
  assert.equal(qualificationDigest,digest(proof),'unsealed automatic Quality preflight');
  assert.equal(proof.schemaVersion,1);
  assert.equal(proof.kind,'quality-planner-qualification');
  assert.equal(proof.repository,expected.repo);
  assert.equal(proof.runId,id);
  assert.equal(proof.attempt,String(run.run_attempt));
  assert.equal(proof.control,pr.base.sha);
  assert.equal(proof.active,pr.base.sha);
  assert.equal(proof.base,expected.base);
  assert.equal(proof.candidate,expected.head);
  assert.equal(proof.source,expected.head);
  assert.equal(typeof proof.workloadRequested,'boolean','missing preflight workloadRequested mode');
  if (proof.workloadRequested) {
    const workload=verifyQualificationWorkloads({...proof,qualificationDigest},run,jobs,'quality_preflight / Qualify Gate ');
    return {...workload,workflow:automaticPreflightWorkflow,artifact:artifact.id,artifactDigest:artifact.digest,
      aggregateJob:result.id,verdictJob:finish.id,contractOnly:false};
  }
  const inlineRequired=(proof.inline ?? []).filter(item=>item.decision==='required').map(item=>item.id);
  return {run:run.id,attempt:run.run_attempt,control:proof.control,source:proof.source,
    qualificationDigest,executedIds:[],jobs:[],inlineRequired,
    workflow:automaticPreflightWorkflow,artifact:artifact.id,artifactDigest:artifact.digest,
    aggregateJob:result.id,verdictJob:finish.id,contractOnly:true};
}

// The Acceptance reader only admits the same exact workflow objects that the
// in-run verifier accepts through independent protected qualification.
export function approveAutomaticallyQualifiedWorkflow(run,read,readArtifact,readMergedPr,preflightRun=()=>undefined) {
  let prPromise;
  const qualifications=new Map();
  return async ({file=workflow,head,approved,actual,source}) => {
    if (run.event!=='pull_request' || (file!==workflow && file!==runnerProducer)) return false;
    if (!qualifications.has(file)) {
      qualifications.set(file,(async()=>{
        prPromise ??= (async()=>{
          let pr;
          if (run.pull_requests.length) {
            const mapping=only(run.pull_requests.filter(item=>item.head?.sha===head),'workflow producer PR identity');
            pr=await read('pulls/'+mapping.number);
            assert.equal(pr.number,mapping.number);
            assert.equal(pr.base.sha,mapping.base.sha);
          } else {
            pr=await readMergedPr?.();
            if (!pr) return null;
          }
          assert.equal(pr.head.sha,head);
          return pr;
        })();
        const pr=await prPromise;
        if (!pr) return null;
        const repo=run.repository.full_name;
        const prefix='/repos/'+repo+'/';
        const get=route=>{
          assert.ok(route.startsWith(prefix),'foreign workflow producer repository');
          return read(route.slice(prefix.length));
        };
        if (file===runnerProducer) {
          const change=await inspectQualityRunnerProducerPr(pr,get);
          if (!change || !await automaticWorkflowReceipt(
            {repo,head,base:change.exerciseBase,preflightRun:preflightRun(),requireRunnerContract:true},
            pr,read,readArtifact)) return null;
          return change;
        }
        const change=await inspectQualityWorkflowProducerPr(pr,get);
        if (!change || !await automaticWorkflowReceipt({repo,head,base:change.exerciseBase,preflightRun:preflightRun()},
          pr,read,readArtifact)) return null;
        return change;
      })());
    }
    const change=await qualifications.get(file);
    if (!change) return false;
    if (file===runnerProducer) {
      if (approved!=='100755 '+change.previousRunner) return false;
      return source===change.source && actual==='100755 '+change.runner;
    }
    if (approved!=='100644 '+change.previousWorkflow) return false;
    return (source===change.base && actual===approved) ||
      (source===change.source && actual==='100644 '+change.workflow);
  };
}
