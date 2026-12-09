import assert from 'node:assert/strict';
import {verifyJobArtifact} from '../ci/quality-impact-receipts.mjs';
import {completedStep,only,successfulJob} from './quality-attempt.mjs';
import {readQualityArtifact} from './quality-artifact.mjs';
import {readAttemptJobs} from './reader.mjs';

const workflow = '.github/workflows/ci-quality-policy-registry.yml';

async function registryWrite(api, repository, locator, readArtifact) {
  const {runId,head,event,operation,commit,previous}=locator;
  const route='actions/runs/'+runId+'/attempts/1';
  const [run,{jobs},artifacts,object]=await Promise.all([
    api(route),readAttemptJobs(api,route+'/jobs?per_page=100'),
    api('actions/runs/'+runId+'/artifacts?per_page=100'),api('git/commits/'+commit),
  ]);
  assert.equal(run.id,runId);
  assert.equal(run.run_attempt,1);
  assert.equal(run.repository?.id,repository.id);
  assert.equal(run.head_repository?.id,repository.id);
  assert.equal(run.path,workflow);
  assert.equal(run.head_branch,'main');
  assert.equal(run.head_sha,head);
  assert.equal(run.event,event);
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  if (event==='workflow_dispatch') {
    assert.equal(run.actor?.id,repository.owner.id);
    assert.equal(run.triggering_actor?.id,repository.owner.id);
  }
  const job=only(jobs.filter(item=>item.name==='automatic'),'automatic Registry writer job');
  successfulJob(job,run);
  for (const step of ['Authenticate exact enrollment or ordinary Main health',
    'Mint scoped Registry writer for the authenticated record',
    'Publish and read back the automatic Registry record','Preserve the automatic Registry receipt']) completedStep(job,step);
  const artifact=verifyJobArtifact(artifacts,'quality-registry-automatic-'+runId+'-1',job,run,{head});
  const receipt=await readArtifact(artifact,'quality-automatic.json');
  assert.equal(receipt.operation,operation);
  assert.equal(receipt.commit,commit);
  assert.equal(receipt.previous,previous);
  assert.equal(object.sha,commit);
  assert.deepEqual(object.parents.map(parent=>parent.sha),[previous]);
  return {run:run.id,attempt:run.run_attempt,artifact:artifact.id,commit,policy:receipt.policy};
}

export async function collectAutomaticRegistryHistory({repository,sha,get,binding},{readHealth,readArtifact=readQualityArtifact}) {
  const {merge,prNumber,control,policy,stage,qualityRun,enrollment,activation}=binding.observation;
  if (sha!==merge) return null;
  const prefix='/repos/'+repository;
  const api=route=>get(prefix+'/'+route);
  const [repo,pr,branch,lineage,source,merged,stageObject]=await Promise.all([
    get(prefix),api('pulls/'+prNumber),api('branches/quality-policy-state'),
    api('compare/'+activation.commit+'...quality-policy-state?per_page=1'),
    api('git/commits/'+policy.revision),api('git/commits/'+merge),api('git/commits/'+stage),
  ]);
  assert.equal(repo.full_name,repository);
  assert.equal(branch.name,'quality-policy-state');
  assert.equal(branch.protected,true);
  assert.equal(lineage.merge_base_commit?.sha,activation.commit);
  assert.equal(pr.number,prNumber);
  assert.equal(pr.merged,true);
  assert.equal(pr.base.repo.full_name,repository);
  assert.equal(pr.head.repo.full_name,repository);
  assert.equal(pr.base.ref,'main');
  assert.equal(pr.head.sha,policy.revision);
  assert.equal(pr.merge_commit_sha,merge);
  assert.equal(merged.sha,merge);
  assert.equal(source.sha,policy.revision);
  assert.deepEqual(merged.parents.map(parent=>parent.sha),[control,policy.revision]);
  assert.equal(merged.tree.sha,source.tree.sha);
  assert.equal(stageObject.sha,stage);
  assert.equal(enrollment.operation,'enroll-automatic');
  assert.equal(activation.operation,'activate-automatic');
  assert.equal(activation.head,merge);
  assert.equal(activation.previous,stage);
  const [enrolled,activated,health,ancestry,stagedFile,activeFile]=await Promise.all([
    registryWrite(api,repo,enrollment,readArtifact),registryWrite(api,repo,activation,readArtifact),
    readHealth({head:merge,runId:qualityRun,attempt:'1',
      publication:{commit:stage,active:policy,publishedAt:stageObject.committer.date,control:merge}},get,readArtifact),
    api('compare/'+enrollment.commit+'...'+stage+'?per_page=1'),
    api('contents/quality-policy.json?ref='+stage),
    api('contents/quality-policy.json?ref='+activation.commit),
  ]);
  const record=file=>{
    assert.equal(file.type,'file');
    assert.equal(file.encoding,'base64');
    assert.ok(file.size>0 && file.size<=32768);
    return JSON.parse(Buffer.from(file.content,'base64').toString('utf8'));
  };
  const staged=record(stagedFile), active=record(activeFile);
  assert.equal(ancestry.merge_base_commit?.sha,enrollment.commit);
  assert.deepEqual(activated.policy,policy);
  assert.equal(staged.operation,'stage-automatic');
  assert.ok(['receipt-order','strict-input-expansion'].includes(staged.classification));
  assert.equal(staged.pr,prNumber);
  assert.equal(staged.control,control);
  assert.deepEqual(staged.policy,policy);
  assert.equal(active.operation,'activate-automatic');
  assert.equal(active.merge,merge);
  assert.equal(active.previous,stage);
  assert.deepEqual(active.policy,policy);
  assert.deepEqual(active.health,{...health,source:merge});
  return {head_sha:merge,pr:prNumber,classification:staged.classification,
    enrollment:enrolled,activation:activated,stage,ordinary_main_health:health};
}
