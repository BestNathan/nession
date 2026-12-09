#!/usr/bin/env node
// Trusted merged-SHA SC-method router. It only selects explicit Agent-method
// obligations; legacy Issues without a Plan are not retroactively auto-run.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createTrustedReadContext } from './evidence/reader.mjs';
import { readIssueReleaseMerge, readProductionRelease } from './evidence/production-release.mjs';
import { acceptancePlanSection } from './acceptance-plan.mjs';
import { extractSection, parseSuccessCriteria } from './requirement-acceptance.mjs';
import { buildAcceptanceContext } from './acceptance-executor.mjs';

export function selectMergedAgentIssues({ issueNumbers, issues, stage, targetSha, runId }) {
  if (!['staging', 'post-merge'].includes(stage)) throw new Error('unsupported merged Agent stage');
  if (!/^[0-9a-f]{40}$/i.test(targetSha)) throw new Error('merged Agent target must be exact 40-character SHA');
  if (!Number.isSafeInteger(runId) || runId <= 0) throw new Error('invalid merged Agent run ID');
  if (!Array.isArray(issueNumbers) || !Array.isArray(issues)) throw new Error('Issues must be arrays');
  return issueNumbers.filter((number) => {
    const issue = issues.find((item) => Number(item.number) === number);
    if (!issue) throw new Error('missing trusted Requirement contract #' + number);
    if (acceptancePlanSection(issue.body) === null) return false;
    const context = buildAcceptanceContext(issue, stage, {
      targetRef: targetSha, runId, method: 'agent',
    });
    // Only outstanding criteria need another Agent invocation. Never repeat
    // an already-projected Pass/N/A merely because a duplicate merge wake ran.
    const checklist = parseSuccessCriteria(extractSection(issue.body, 'Success Criteria')).criteria;
    return context.criteria.some(row => {
      const checked = checklist.get(row.criterion)?.checked === true;
      return !checked || !['pass', 'n/a'].includes(String(row.current_result).toLowerCase());
    });
  });
}

function fixturePlan() {
  const f = String.fromCharCode(96).repeat(3);
  return ['## Success Criteria',
    '- [ ] SC-01 merged staging Agent',
    '- [ ] SC-02 merged staging Case',
    '- [ ] SC-03 merged main Agent',
    '- [ ] SC-04 deployed Case',
    '', '## Acceptance Report', '| Criterion | Stage | Result | Evidence |',
    '|---|---|---|---|',
    '| SC-01 | staging | Pending | awaiting proof |',
    '| SC-02 | staging | Pending | awaiting proof |',
    '| SC-03 | post-merge | Pending | awaiting proof |',
    '| SC-04 | post-merge | Pending | awaiting production |',
    '', '## Acceptance Plan', f + 'yaml',
    'acceptance:',
    '  SC-01:', '    when: merged', '    branch: staging', '    method: agent',
    '  SC-02:', '    when: merged', '    branch: staging', '    method: case',
    '  SC-03:', '    when: merged', '    branch: main', '    method: agent',
    '  SC-04:', '    when: deployed', '    environment: production', '    method: case',
    f, '## Product alignment', '- [x] aligned', '**Status:** Approved',
  ].join('\n');
}

async function selfTest() {
  const issue = { number: 42, title: 'Requirement: fixture', body: fixturePlan() };
  const base = { issueNumbers: [42], issues: [issue], targetSha: 'a'.repeat(40), runId: 10 };
  assert.deepEqual(selectMergedAgentIssues({ ...base, stage: 'staging' }), [42]);
  assert.deepEqual(selectMergedAgentIssues({ ...base, stage: 'post-merge' }), [42]);
  assert.deepEqual(selectMergedAgentIssues({ ...base, stage: 'post-merge',
    issues: [{ ...issue, state: 'closed', state_reason: 'completed' }] }), [42],
  'a briefly closed merge snapshot must retain outstanding main SCs');
  const acceptedMain = issue.body
    .replace('- [ ] SC-03', '- [x] SC-03')
    .replace('| SC-03 | post-merge | Pending |', '| SC-03 | post-merge | Pass |');
  assert.deepEqual(selectMergedAgentIssues({ ...base, stage: 'post-merge',
    issues: [{ ...issue, body: acceptedMain }] }), [],
  'already accepted main SCs must not launch duplicate model work');
  assert.deepEqual(selectMergedAgentIssues({ ...base, stage: 'staging',
    issues: [{ ...issue, body: issue.body.replace('method: agent', 'method: case') }] }), []);
  assert.deepEqual(selectMergedAgentIssues({ ...base, stage: 'staging',
    issues: [{ ...issue, body: issue.body.split('## Acceptance Plan')[0] }] }), []);
  assert.throws(() => selectMergedAgentIssues({ ...base, stage: 'deployed' }), /unsupported/);
  assert.throws(() => selectMergedAgentIssues({ ...base, stage: 'staging', targetSha: 'main' }), /exact/);
  assert.throws(() => selectMergedAgentIssues({ ...base, stage: 'staging', issues: [] }), /missing trusted/);
  const repository = 'BestNathan/nession';
  const source = 'f'.repeat(40);
  const sha = '12a09763af606d640eb58606e492b7eb80013766';
  const tag = 'v1.4.3';
  const repoIdentity = {full_name:repository};
  const releaseRun = {id:48067996876,run_attempt:1,
    path:'.github/workflows/release-production.yml',event:'push',head_branch:'main',
    head_sha:sha,status:'completed',conclusion:'success',
    repository:repoIdentity,head_repository:repoIdentity};
  const jobs = ['reserve-release-source','promote-production','create-release'].map(name =>
    ({name,run_id:releaseRun.id,run_attempt:1,head_sha:sha,status:'completed',conclusion:'success'}));
  const prefix = '/repos/' + repository;
  const attemptPath = '/actions/runs/' + releaseRun.id + '/attempts/1';
  const responses = new Map([
    ['/git/commits/' + sha,{sha,parents:[{sha:base.targetSha},{sha:source}],
      message:'Merge pull request #5183 from BestNathan/chore/release-1.4.3\n\n' +
        'chore(release): bump version to 1.4.3 (#5095, #5096)'}],
    ['/compare/' + sha + '...main?per_page=1',{base_commit:{sha},merge_base_commit:{sha},
      behind_by:0,status:'ahead'}],
    ['/commits/' + sha + '/pulls?per_page=10',[{number:5183,merged_at:'2026-12-08',
      merge_commit_sha:sha,head:{sha:source,repo:repoIdentity},base:{ref:'main',repo:repoIdentity}}]],
    ['/git/ref/tags/' + tag,{ref:'refs/tags/' + tag,object:{type:'commit',sha}}],
    ['/releases/tags/' + tag,{tag_name:tag,draft:false,prerelease:false}],
    [attemptPath,releaseRun],
    [attemptPath + '/jobs?per_page=100',{total_count:jobs.length,jobs}],
  ]);
  const get = async path => responses.get(path.slice(prefix.length));
  const request = {repository,sha,get,source:releaseRun,issues:['5095','5096','9999']};
  assert.deepEqual(await selectReleaseAgentIssues({...request,source:{...releaseRun,
    status:'in_progress',conclusion:null}}), [],
  'prior evaluation completed while the same source release was still running');
  assert.deepEqual(await selectReleaseAgentIssues(request), ['5095','5096'],
    'settled evidence at the same SHA wakes both linked Issues');
  assert.deepEqual(await selectReleaseAgentIssues({...request,
    sha:'ae00ad10a2799828ec2f8cb569feec277c023177'}), [],
  'wrong implementing merge never substitutes for the release');
  for (const [path, tampered] of [
    ['/git/ref/tags/' + tag,{ref:'refs/tags/' + tag,object:{type:'commit',sha:source}}],
    ['/compare/' + sha + '...main?per_page=1',{base_commit:{sha},merge_base_commit:{sha:source}}],
    [attemptPath,{...releaseRun,run_attempt:2}],
    [attemptPath + '/jobs?per_page=100',{total_count:jobs.length,jobs:jobs.slice(1)}],
    ['/releases/tags/' + tag,null],
  ]) {
    const original = responses.get(path);
    responses.set(path,tampered);
    assert.deepEqual(await selectReleaseAgentIssues(request), [], path);
    responses.set(path,original);
  }
  console.log('merged Agent SC selection: exact SHA, method filtering, deployed exclusion, legacy compatibility passed');
}

export async function selectReleaseAgentIssues({repository, sha, get, source, issues}) {
  const merge = await readIssueReleaseMerge({repository, sha, get});
  if (!merge || !await readProductionRelease({
    repository, sha, tag:merge.tag, get, source,
  })) return [];
  return issues.filter(issue => merge.issues.includes(Number(issue)));
}

async function main() {
  const mode = process.argv[2];
  if (mode === 'release-issues') {
    const [sha, sourceFile, issueList] = process.argv.slice(3);
    const repository = process.env.GITHUB_REPOSITORY;
    const {getJson: get} = createTrustedReadContext();
    const source = JSON.parse(fs.readFileSync(sourceFile, 'utf8'));
    const issues = JSON.parse(issueList);
    console.log(JSON.stringify(await selectReleaseAgentIssues({repository, sha, get, source, issues})));
    return;
  }
  if (mode === 'self-test') return selfTest();
  if (mode !== 'select') throw new Error('usage: select-merged-agents.mjs <self-test|select ISSUE_JSON_DIR>');
  const issueDir = process.argv[3];
  if (!issueDir) throw new Error('Issue contract directory is required');
  const issueNumbers = JSON.parse(process.env.ISSUE_NUMBERS ?? '[]').map(Number);
  const issues = issueNumbers.map(number =>
    JSON.parse(fs.readFileSync(path.join(issueDir, number + '.json'), 'utf8')));
  console.log(JSON.stringify(selectMergedAgentIssues({
    issueNumbers, issues,
    stage: process.env.ACCEPTANCE_STAGE,
    targetSha: process.env.TARGET_SHA,
    runId: Number(process.env.GITHUB_RUN_ID),
  })));
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch(err => { console.error(err); process.exitCode = 1; });
}
