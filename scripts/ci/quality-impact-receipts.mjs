// Independent readback of an existing Quality attempt. expectedReport must come
// from the trusted planner for the authenticated source/run, never from a PR.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {readFileSync} from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {digest} from '../../gates/lib/impact.mjs';
import {producerFiles,workflow} from './quality-impact.mjs';

const prefix = 'GATE_RESULT_V1 ';
const sorted = xs => [...xs].sort();
const positive = x => Number.isSafeInteger(x) && x > 0;
const unique = (xs, message) => {
  assert.equal(xs.length,1,message);
  return xs[0];
};

export function verifyGateResults(requiredIds, log, reportDigest) {
  assert.match(reportDigest,/^[a-f0-9]{64}$/);
  const observed = [];
  for (const line of log.split(/\r?\n/)) {
    const message = line.replace(/^\d{4}-\d{2}-\d{2}T\S+ /,'');
    if (!message.startsWith(prefix)) continue;
    const result = JSON.parse(message.slice(prefix.length));
    assert.equal(result.reportDigest,reportDigest,'Gate receipt bound to a different plan');
    assert.equal(result.exitCode,0,'Gate did not pass: ' + result.id);
    observed.push(result.id);
  }
  assert.equal(new Set(requiredIds).size,requiredIds.length,'duplicate planned Gate');
  assert.deepEqual(sorted(observed),sorted(requiredIds),'required/executed Gate IDs differ');
  return observed;
}

export function qualityArtifactNames(report, webDistAttempt = report.attempt) {
  return {
    'ws-runtime-baseline':'ws-runtime-baseline-'+report.head,
    'analytics-verification':'repository-analytics-verification',
    'main-web-dist':'nession-web-dist-'+webDistAttempt,
  };
}

export function verifyJobArtifact(artifacts,name,job,run,report) {
  assert.equal(artifacts.total_count,artifacts.artifacts.length,'incomplete artifacts');
  const artifact = unique(artifacts.artifacts.filter(a => a.name === name),'missing/duplicate artifact '+name);
  assert.ok(positive(artifact.id) && !artifact.expired && artifact.size_in_bytes > 0);
  assert.equal(artifact.workflow_run?.id,run.id);
  assert.equal(artifact.workflow_run?.head_sha,report.head);
  assert.match(artifact.digest,/^sha256:[0-9a-f]{64}$/);
  const created = Date.parse(artifact.created_at);
  assert.ok(created >= Date.parse(job.started_at) && created <= Date.parse(job.completed_at),
    name+' was not created during the authenticated job attempt');
  return artifact;
}

// Resolve an attempt-suffixed artifact (e.g. quality-impact-<run>-<attempt> or
// nession-web-dist-<attempt>) bound to a specific job execution window. On a
// failed-jobs rerun, GitHub clones already-succeeded jobs with their original
// started_at/completed_at while incrementing run_attempt; matching strictly on
// the job's execution window and attempt <= run.run_attempt prevents stale,
// expired, foreign or future-attempt artifact substitution.
export function resolveAttemptArtifact(artifacts, prefix, job, run, head) {
  assert.equal(artifacts.total_count, artifacts.artifacts.length, 'incomplete artifacts');
  const start = Date.parse(job.started_at);
  const end = Date.parse(job.completed_at);
  assert.ok(Number.isFinite(start) && Number.isFinite(end) && end >= start, 'invalid job execution window');
  const matches = [];
  for (const artifact of artifacts.artifacts) {
    if (typeof artifact.name !== 'string' || !artifact.name.startsWith(prefix)) continue;
    const suffix = artifact.name.slice(prefix.length);
    if (!/^[1-9]\d*$/.test(suffix)) continue;
    const attemptNum = Number(suffix);
    if (attemptNum > run.run_attempt) continue;
    const created = Date.parse(artifact.created_at);
    if (created < start || created > end) continue;
    matches.push({artifact, attempt: suffix});
  }
  const matched = unique(matches, 'missing/duplicate artifact ' + prefix + '<attempt>');
  verifyJobArtifact(artifacts, matched.artifact.name, job, run, {head});
  return matched;
}

export function resolvePlanArtifact(artifacts, scope, run, head) {
  const {artifact, attempt} = resolveAttemptArtifact(artifacts, 'quality-impact-' + run.id + '-', scope, run, head);
  return {artifact, planAttempt: attempt};
}

// Callbacks supply the existing authenticated GitHub API read surfaces for the
// named repository. Query by job ID and run attempt, never a path claimed by
// candidate code. Gate stdout is diagnostic, even when its job is authenticated.
export async function verifyLegacyQuality({expectedReport, run, jobs, readJobLog, artifacts, readBlobId, protectedBase}) {
  const {reportDigest,...report} = expectedReport;
  assert.equal(digest(report),reportDigest,'corrupt expected Quality report');
  assert.equal(report.enforcement,'legacy');
  assert.equal(report.shadowStatus,'compared','unavailable/blocked candidate policy');
  assert.deepEqual(report.producerChanges,[],'changed receipt producer requires trusted review');
  assert.equal(run.repository?.full_name,report.repo,'foreign repository');
  assert.equal(run.event,report.event);
  assert.equal(run.path,workflow);
  assert.equal(String(run.id),report.runId);
  assert.equal(String(run.run_attempt),report.attempt);
  assert.equal(run.head_sha,report.head);
  assert.equal(run.status,'completed');
  assert.equal(run.conclusion,'success');
  assert.equal(protectedBase,report.policySha,'policy is not an ancestor of protected main');
  // A source-supplied report or log can claim its producers are identical.
  // Verify their blobs through the repository API independently of that claim.
  for (const file of producerFiles) {
    const approved = await readBlobId(report.policySha,file);
    assert.match(approved,/^[0-9a-f]{40}$/);
    assert.equal(await readBlobId(report.head,file), approved,'unreviewed producer '+file);
  }
  assert.equal(jobs.total_count,jobs.jobs.length,'incomplete attempt job inventory');
  const boundJob = name => {
    const job = unique(jobs.jobs.filter(j => j.name === name),'missing/duplicate job ' + name);
    assert.ok(positive(job.id));
    assert.equal(job.run_id,run.id);
    assert.equal(job.run_attempt,run.run_attempt);
    assert.equal(job.head_sha,run.head_sha);
    assert.equal(job.status,'completed');
    return job;
  };
  const successStep = (job,name) => {
    assert.equal(job.conclusion,'success',job.name+' was required');
    const step = unique(job.steps.filter(step => step.name === name),'missing/duplicate step '+name);
    assert.equal(step.conclusion,'success',name+' did not succeed');
  };
  const scope = boundJob('scope');
  for (const step of ['Classify the exact PR or main-push change',
    'Compare atomic Gate plan with enforced Quality lanes','Preserve exact-source Quality plan']) successStep(scope,step);
  const scopeFacts = (await readJobLog(scope.id)).split(/\r?\n/).map(line =>
    line.replace(/^\d{4}-\d{2}-\d{2}T\S+ /,'')).filter(line => line.startsWith('Quality impact shadow: '));
  const summary = JSON.parse(unique(scopeFacts,'missing/duplicate trusted scope report').slice('Quality impact shadow: '.length));
  assert.equal(summary.digest,reportDigest,'trusted scope digest mismatch');
  assert.equal(summary.head,report.head);
  assert.equal(summary.policy,report.policySha);
  assert.equal(summary.status,report.shadowStatus);
  const records = [];
  for (const planned of report.legacyJobs) {
    const job = boundJob(planned.job);
    assert.equal(job.conclusion,planned.required ? 'success' : 'skipped','wrong applicability for '+job.name);
    if (planned.required) {
      const ids = verifyGateResults(planned.ids,await readJobLog(job.id),reportDigest);
      records.push({job:job.name,jobId:job.id,ids});
    }
  }
  for (const obligation of report.inline) {
    const job = boundJob(obligation.job);
    if (obligation.decision === 'required') {
      for (const step of obligation.steps) successStep(job,step);
    } else if (['native-macos-check','web-dist'].includes(job.name)) {
      assert.equal(job.conclusion,'skipped','unexpected producer '+job.name);
    }
  }
  const verifyArtifact = (name,job) => verifyJobArtifact(artifacts,name,job,run,report);
  const requiredArtifacts = qualityArtifactNames(report);
  verifyArtifact('quality-impact-'+report.runId+'-'+report.attempt,scope);
  for (const obligation of report.inline) {
    if (obligation.decision === 'required' && requiredArtifacts[obligation.id]) {
      verifyArtifact(requiredArtifacts[obligation.id],boundJob(obligation.job));
    }
  }
  return {kind:'legacy-quality-diagnostic',repo:report.repo,head:report.head,
    policySha:report.policySha,base:report.base,event:report.event,reportDigest,runId:run.id,
    attempt:run.run_attempt,jobs:records};
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [file] = process.argv.slice(2);
  assert.equal(process.argv.length,3,'usage: quality-impact-receipts.mjs EXPECTED_REPORT.json');
  const expectedReport = JSON.parse(readFileSync(file,'utf8'));
  const {repo,runId,attempt} = expectedReport;
  assert.match(repo,/^[\w.-]+\/[\w.-]+$/);
  assert.match(runId,/^[1-9]\d*$/);
  assert.match(attempt,/^[1-9]\d*$/);
  const fetch = route => execFileSync('gh',['api','repos/'+repo+'/'+route],{
    maxBuffer:32*1024*1024,timeout:60000,encoding:'utf8',
  });
  const api = route => fetch('actions/'+route);
  const route = 'runs/'+runId+'/attempts/'+attempt;
  for (const sha of [expectedReport.policySha,expectedReport.head]) assert.match(sha,/^[0-9a-f]{40}$/);
  const protectedBase = JSON.parse(fetch('compare/'+expectedReport.policySha+'...main?per_page=1')).merge_base_commit?.sha;
  const readBlobId = (sha,file) => {
    const content = JSON.parse(fetch('contents/'+file+'?ref='+sha));
    assert.equal(content.type,'file');
    return content.sha;
  };
  const receipt = await verifyLegacyQuality({expectedReport,run:JSON.parse(api(route)),
    jobs:JSON.parse(api(route+'/jobs?per_page=100')),
    artifacts:JSON.parse(api('runs/'+runId+'/artifacts?per_page=100')),
    readJobLog:id => api('jobs/'+id+'/logs'),readBlobId,protectedBase});
  console.log(JSON.stringify(receipt));
}
