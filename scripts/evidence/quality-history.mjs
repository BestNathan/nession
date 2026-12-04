// Replay an immutable PR observation registered on protected main. GitHub can
// remove the attempt's PR mapping after closure. The original base, head and
// sealed plan are pinned separately; a current branch tip cannot supply them.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {readAttemptJobs} from './reader.mjs';
import {authenticatePolicy, only, workflowSources} from './quality-attempt.mjs';
import {verifyCompletedAttempt} from '../ci/quality-atomic-receipts.mjs';
import {verifyJobArtifact} from '../ci/quality-impact-receipts.mjs';

export function readQualityArtifact(artifact,filename) {
  assert.ok(['quality-impact.json','quality-preflight.json','quality-review.json','quality-planner-qualification.json',
    'quality-publication.json','quality-bootstrap-publication.json','registry.json'].includes(filename),
    'unsupported Quality artifact');
  const zip = execFileSync('gh',['api','repos/BestNathan/nession/actions/artifacts/'+artifact.id+'/zip'],
    {maxBuffer:1024*1024,timeout:30000,stdio:['ignore','pipe','pipe']});
  assert.equal('sha256:' + createHash('sha256').update(zip).digest('hex'), artifact.digest);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(),'quality-history-'));
  try {
    const file = path.join(dir,'plan.zip');
    fs.writeFileSync(file,zip,{mode:0o600});
    const limits = {encoding:'utf8',maxBuffer:1024*1024,timeout:15000};
    const files = execFileSync('unzip',['-Z1',file],limits).trimEnd().split('\n');
    assert.deepEqual(files.sort(),filename==='registry.json' ? ['registry.json','sha'] : [filename]);
    return JSON.parse(execFileSync('unzip',['-p',file,filename],limits));
  } finally {
    fs.rmSync(dir,{recursive:true,force:true});
  }
}

export function verifyHistoricalSource({prNumber,head,base},repository,pr,run,merge,{allowFailedAttempt=false}={}) {
  assert.equal(pr.number,prNumber);
  assert.equal(pr.base.repo.full_name,repository);
  assert.equal(pr.head.repo.full_name,repository);
  assert.equal(pr.base.ref,'main');
  assert.equal(pr.base.sha,base);
  assert.equal(pr.head.sha,head);
  assert.equal(run.head_repository?.full_name,repository);
  assert.equal(run.head_branch,pr.head.ref);
  assert.ok(run.conclusion==='success' || (allowFailedAttempt && run.conclusion==='failure'),
    'historical Quality attempt did not succeed');
  assert.equal(merge.sha,pr.merge_commit_sha);
  assert.deepEqual(merge.parents.map(parent=>parent.sha),[base,head]);
  assert.ok(Array.isArray(run.pull_requests),'missing GitHub association field');
  if (run.pull_requests.length) {
    assert.deepEqual(workflowSources(run),[head,base]);
    assert.equal(only(run.pull_requests.filter(p=>p.head?.sha===head),'PR association').number,prNumber);
  }
}

export async function collectQualityHistory({repository,sha,get,binding}, loadPlan = artifact=>readQualityArtifact(artifact,'quality-impact.json')) {
  assert.equal(repository,'BestNathan/nession');
  const {head,base,policySha,runId,attempt,reportDigest,prNumber} = binding.observation;
  const api = resource => get('/repos/'+repository+'/'+resource);
  const route = 'actions/runs/'+runId+'/attempts/'+attempt;
  const [pr,run,lineage] = await Promise.all([
    api('pulls/'+prNumber), api(route), api('compare/'+policySha+'...'+sha+'?per_page=1'),
  ]);
  if (lineage.merge_base_commit?.sha !== policySha) return null;
  const merge = await api('git/commits/'+pr.merge_commit_sha);
  verifyHistoricalSource(binding.observation,repository,pr,run,merge);
  const expected = {repo:repository,event:'pull_request',head,base,policySha,runId,attempt,reportDigest};
  await authenticatePolicy(expected,[head,base,merge.sha],(_,resource)=>api(resource));
  const [{jobs},artifacts] = await Promise.all([
    readAttemptJobs(api,route+'/jobs?per_page=100'),api('actions/runs/'+runId+'/artifacts?per_page=100'),
  ]);
  const scope=only(jobs.filter(j=>j.name==='scope'),'scope job');
  const artifact=verifyJobArtifact(artifacts,'quality-impact-'+runId+'-'+attempt,scope,run,expected);
  const report=await loadPlan(artifact);
  const receipt=verifyCompletedAttempt({report,expected,run,jobs,artifacts});
  const changed=await api('pulls/'+prNumber+'/files?per_page=100');
  assert.equal(changed.length,pr.changed_files,'incomplete historical PR diff');
  const setup=name=>receipt.jobs.filter(j=>j.steps.some(s=>s.name===name && s.conclusion==='success')).length;
  return {
    head_sha:head, pr:prNumber, files:changed.map(f=>f.filename), policy_sha:policySha,
    run_id:run.id, attempt:run.run_attempt, verifier_job:receipt.verifierId,
    selected:receipt.selectedCount, executed:receipt.executedCount, plan_digest:reportDigest,
    duration_seconds:(Date.parse(run.updated_at)-Date.parse(run.run_started_at))/1000,
    rust_setup_jobs:setup('Set up Rust'), web_install_jobs:setup('Install Web dependencies'),
    heavy_gates:receipt.executedIds.filter(id=>/^(rust-(clippy|coverage|format|test-(unit|integration))|web-(eslint|typecheck|test-(unit|integration)))$/.test(id)),
    plan_artifact_id:artifact.id, executed_ids:receipt.executedIds,
    reasons:report.baseline.decisions.filter(d=>receipt.executedIds.includes(d.id)).map(d=>({id:d.id,reason:d.reason})),
  };
}
