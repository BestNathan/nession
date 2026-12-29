import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import {
  authenticateOrdinarySource,
  reconstructOrdinaryNativePlan,
  verifyOrdinaryNativePlan,
  withCandidateSourceWorktree,
} from './ordinary-admission.mjs';
import { planFromRevisions } from '../quality-plan.mjs';
import { repositoryGit } from '../../../gates/lib/impact.mjs';
import { contract } from '../../evidence/chrome-native-contract.mjs';

const policy = 'a'.repeat(40), head = 'b'.repeat(40), base = 'c'.repeat(40), digest = 'd'.repeat(64);
const expected = {event:'pull_request',runId:'17',attempt:'1',base,head,policySha:policy,digest};
const job = {kind:'gate',id:contract.gate,ids:[contract.gate],requires:['linux','native-chrome-linux'],runsOn:'ubuntu-24.04'};
const report = {schemaVersion:1,enforcement:'atomic',repo:contract.repository,event:'pull_request',
  runId:'17',attempt:'1',base,head,policySha:policy,reportDigest:digest,selectedIds:[contract.gate],matrix:{include:[job]}};

test('the ordinary native matrix must match protected reconstruction', () => {
  assert.deepEqual(verifyOrdinaryNativePlan(report,expected,()=>report),job);
  for (const changed of [
    {...report,head:'e'.repeat(40)}, {...report,policySha:'e'.repeat(40)}, {...report,reportDigest:'e'.repeat(64)},
    {...report,selectedIds:[]}, {...report,matrix:{include:[{...job,runsOn:'ubuntu-latest'}]}},
    {...report,matrix:{include:[{...job,kind:'group'}]}}, {...report,matrix:{include:[job,job]}},
    {...report,matrix:{include:[{...job,requires:['linux']}]}},
  ]) {
    assert.throws(()=>verifyOrdinaryNativePlan(changed,expected,()=>report));
    assert.throws(()=>verifyOrdinaryNativePlan(changed,expected,()=>changed));
  }
});

const repository = {full_name:contract.repository};
const run = {id:17,run_attempt:1,repository,head_repository:repository,event:'pull_request',head_sha:head,
  status:'in_progress',path:'.github/workflows/ci-quality.yml',pull_requests:[{head:{sha:head},base:{ref:'main',sha:base}}]};
const scope = {id:18,name:'scope',run_id:17,run_attempt:1,head_sha:head,status:'completed',conclusion:'success',
  started_at:'2026-12-01T12:00:00Z',completed_at:'2026-12-01T12:01:00Z',steps:[
  'Bind protected Quality policy ['+policy+']','Plan exact-source Quality Gates and producers',
  'Preserve exact-source Quality plan ['+digest+']','Assert single live Quality pipeline',
].map(name=>({name,status:'completed',conclusion:'success'}))};

function reader(overrides={}) {
  const oid=n=>n.toString(16).padStart(40,'0');
  const directory=(path,n)=>({path,sha:oid(n),type:'tree',mode:'040000'});
  const file=(path,n)=>({path,sha:oid(n),type:'blob',mode:'100644'});
  const objects=new Map([
    [policy,[directory('.github',1),directory('gates',2)]],
    [head,[directory('.github',overrides.changedWorkflow?5:1),directory('gates',2)]],
    [base,[directory('.github',1),directory('gates',2)]],
    [oid(1),[directory('workflows',3)]], [oid(2),[directory('lib',4),file('run',11)]],
    [oid(3),[file('ci-quality.yml',12)]], [oid(4),[file('common.sh',13)]],
    [oid(5),[directory('workflows',6)]], [oid(6),[file('ci-quality.yml',14)]],
  ]);
  return {async getJson(endpoint) {
    if (endpoint.endsWith('/branches/main')) return {protected:overrides.protected??true};
    if (endpoint.includes('/git/trees/')) return {truncated:false,tree:objects.get(endpoint.split('/').at(-1))};
    if (endpoint.includes('/compare/')) return {merge_base_commit:{sha:overrides.ancestor??policy}};
    if (endpoint.endsWith('/actions/runs/17')) return overrides.run??run;
    if (endpoint.includes('/attempts/1/jobs?')) return {total_count:1,jobs:[overrides.priorScope??overrides.scope??scope]};
    if (endpoint.includes('/jobs?')) return {total_count:1,jobs:[overrides.scope??scope]};
    throw Error('unexpected endpoint '+endpoint);
  }};
}

test('the ordinary source must come from an authenticated protected run and successful scope', async () => {
  assert.deepEqual(await authenticateOrdinarySource(expected,reader(),()=>base),run);
  for (const overrides of [{protected:false},{ancestor:head},{changedWorkflow:true},{run:{...run,head_repository:{full_name:'foreign/repo'}}},
    {run:{...run,head_sha:policy}},{run:{...run,event:'workflow_dispatch'}},{run:{...run,pull_requests:[]}},
    {scope:{...scope,steps:scope.steps.slice(0,2)}},{scope:{...scope,conclusion:'failure'}}]) {
    await assert.rejects(authenticateOrdinarySource(expected,reader(overrides),()=>base));
  }
  await assert.rejects(authenticateOrdinarySource(expected,reader(),()=>head));
});

test('ordinary admission waits boundedly for queued -> in_progress propagation using fresh reads and still rejects persistent queued or completed runs', async () => {
  const sleeps = [];
  const sleep = async ms => { sleeps.push(ms); };
  const freshResponses = [{...run,status:'queued'}, run];
  let freshCalls = 0;
  const admitted = await authenticateOrdinarySource(
    expected,
    reader({run:{...run,status:'queued'}}),
    ()=>base,
    {
      readRun: async () => freshResponses[freshCalls++],
      maxStatusAttempts: 4,
      retryDelayMs: 5,
      sleep,
    },
  );
  assert.deepEqual(admitted, run);
  assert.equal(freshCalls, 2);
  assert.deepEqual(sleeps, [5, 5]);

  const persistentSleeps = [];
  await assert.rejects(authenticateOrdinarySource(
    expected,
    reader({run:{...run,status:'queued'}}),
    ()=>base,
    {
      readRun: async () => ({...run,status:'queued'}),
      maxStatusAttempts: 3,
      retryDelayMs: 5,
      sleep: async ms => { persistentSleeps.push(ms); },
    },
  ), /'queued'.*'in_progress'|ERR_ASSERTION/);
  assert.deepEqual(persistentSleeps, [5, 5]);

  const completedSleeps = [];
  await assert.rejects(authenticateOrdinarySource(
    expected,
    reader({run:{...run,status:'completed'}}),
    ()=>base,
    {
      readRun: async () => { throw Error('must not retry completed run'); },
      maxStatusAttempts: 3,
      retryDelayMs: 5,
      sleep: async ms => { completedSleeps.push(ms); },
    },
  ));
  assert.deepEqual(completedSleeps, []);
});

test('ordinary native admission authenticates failed-jobs rerun with cloned prior scope and rejects tampered planAttempt (#5529)', async () => {
  const rerunExpected = {...expected, attempt:'2', planAttempt:'1'};
  const rerunRun = {...run, run_attempt:2};
  const clonedScope = {...scope, id:28, run_attempt:2};
  assert.deepEqual(verifyOrdinaryNativePlan(report, rerunExpected, () => report), job);
  assert.deepEqual(
    await authenticateOrdinarySource(rerunExpected, reader({run:rerunRun, scope:clonedScope, priorScope:scope}), () => base),
    rerunRun,
  );
  // Negative: future planAttempt > attempt fails closed.
  assert.throws(() => verifyOrdinaryNativePlan(report, {...expected, attempt:'1', planAttempt:'2'}, () => report));
  await assert.rejects(
    authenticateOrdinarySource({...expected, attempt:'1', planAttempt:'2'}, reader(), () => base),
    /plan attempt exceeds run attempt/);
  // Negative: priorScope timestamp mismatch fails closed.
  await assert.rejects(
    authenticateOrdinarySource(
      rerunExpected,
      reader({run:rerunRun, scope:clonedScope, priorScope:{...scope, started_at:'2026-12-01T11:00:00Z'}}),
      () => base,
    ),
    /cloned scope started_at does not match/);
});

const REPO_ROOT = fileURLToPath(new URL('../../../', import.meta.url));

function makeAdmissionRepoFixture(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-ord-adm-test-'));
  const scopeSource = path.join(dir, 'scope-source');
  const policyRoot = path.join(dir, 'policy');
  fs.mkdirSync(policyRoot, { recursive: true });
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const write = (rel, content) => {
    const dest = path.join(policyRoot, rel);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.writeFileSync(dest, content);
  };
  const copy = rel => {
    const dest = path.join(policyRoot, rel);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.cpSync(path.join(REPO_ROOT, rel), dest, { recursive: true });
  };
  for (const rel of [
    'gates/checks',
    'gates/suites',
    'gates/lib/catalog.mjs',
    'gates/lib/impact.mjs',
    'gates/lib/scope.mjs',
    'gates/lib/scope-rust.mjs',
    'gates/lib/scope-web.mjs',
    'gates/lib/scope-e2e.mjs',
    'scripts/e2e-full-applicability.mjs',
    'gates/lib/common.sh',
    'gates/run',
    '.github/workflows/ci-quality.yml',
  ]) {
    copy(rel);
  }
  write('web/vite.config.ts', 'export default { test: { coverage: { exclude: ["**/*.test.ts"] } } };\n');
  write('web/tsconfig.json', '{ "compilerOptions": { "paths": { "@/*": ["./src/*"] } } }\n');
  write('web/src/App.tsx', 'export function App() { return null; }\n');

  const git = (root, ...args) => repositoryGit(root, args).toString('utf8').trim();
  git(policyRoot, 'init', '-q');
  git(policyRoot, 'config', 'user.name', 'Test');
  git(policyRoot, 'config', 'user.email', 'test@example.invalid');
  git(policyRoot, 'add', '.');
  git(policyRoot, 'commit', '-qm', 'baseline');
  const policySha = git(policyRoot, 'rev-parse', 'HEAD');

  write('web/src/app/fixture/fixtureWork.ts', 'export const fixtureValue = 42;\n');
  write('web/src/app/fixture/fixtureWork.test.ts', 'import { fixtureValue } from "./fixtureWork";\nexport const ok = fixtureValue === 42;\n');
  git(policyRoot, 'add', '.');
  git(policyRoot, 'commit', '-qm', 'add fixtureWork');
  const candidateSha = git(policyRoot, 'rev-parse', 'HEAD');

  // Leave policyRoot checked out at baseline (without fixtureWork.ts on disk),
  // matching the trusted policy checkout in CI Gate chrome-native-linux.
  git(policyRoot, 'checkout', '-q', '--detach', policySha);
  // Materialize a separate source checkout at candidateSha, matching the CI scope job.
  git(policyRoot, 'worktree', 'add', '-q', '--detach', scopeSource, candidateSha);
  t.after(() => {
    try {
      git(policyRoot, 'worktree', 'remove', '--force', scopeSource);
    } catch {
      // ignore if already removed
    }
  });

  return { policyRoot, scopeSource, policySha, candidateSha, write, git };
}

test('reconstructOrdinaryNativePlan evaluates candidate HEAD sourceRoot instead of policy checkout (#5777/#5774)', t => {
  const { policyRoot, scopeSource, policySha, candidateSha, git } = makeAdmissionRepoFixture(t);
  const input = {
    repo: contract.repository,
    event: 'pull_request',
    runId: '42',
    attempt: '1',
    base: policySha,
    head: candidateSha,
    policySha,
  };

  const scopePlan = planFromRevisions({ ...input, policyRoot, sourceRoot: scopeSource });
  assert.equal(scopePlan.executionScopes.domains.web.mode, 'scoped');

  // Reproduce the regression: passing policyRoot as sourceRoot falsely reports deleted-web-source.
  const buggyPlan = planFromRevisions({ ...input, policyRoot, sourceRoot: policyRoot });
  assert.equal(
    buggyPlan.executionScopes.domains.web.reason,
    'deleted-web-source:web/src/app/fixture/fixtureWork.ts',
  );
  assert.notEqual(buggyPlan.reportDigest, scopePlan.reportDigest);

  // Verify the fix matches the scope job plan byte-for-byte without mutating policyRoot.
  const reconstructed = reconstructOrdinaryNativePlan({
    policyRoot,
    expected: { ...input, digest: scopePlan.reportDigest },
    planAttempt: '1',
  });
  assert.deepEqual(reconstructed, scopePlan);
  assert.equal(reconstructed.scopeDigest, scopePlan.scopeDigest);
  assert.equal(reconstructed.reportDigest, scopePlan.reportDigest);

  assert.equal(git(policyRoot, 'rev-parse', 'HEAD'), policySha);
  assert.equal(fs.existsSync(path.join(policyRoot, 'web/src/app/fixture/fixtureWork.ts')), false);
  const worktrees = git(policyRoot, 'worktree', 'list', '--porcelain').split('\n').filter(l => l.startsWith('worktree '));
  assert.equal(worktrees.length, 2, 'only main policyRoot and fixture scopeSource should remain');
});

test('withCandidateSourceWorktree uses fast path when HEAD matches and cleans up worktree on throw', t => {
  const { policyRoot, policySha, candidateSha, git } = makeAdmissionRepoFixture(t);
  const initialCount = git(policyRoot, 'worktree', 'list', '--porcelain').split('\n').filter(l => l.startsWith('worktree ')).length;

  const fastPathRoot = withCandidateSourceWorktree(policyRoot, policySha, dir => dir);
  assert.equal(fastPathRoot, policyRoot);

  let createdDir = null;
  assert.throws(
    () => withCandidateSourceWorktree(policyRoot, candidateSha, dir => {
      createdDir = dir;
      assert.notEqual(dir, policyRoot);
      assert.equal(fs.existsSync(path.join(dir, 'web/src/app/fixture/fixtureWork.ts')), true);
      throw new Error('simulated reconstruction failure');
    }),
    /simulated reconstruction failure/,
  );
  assert.ok(createdDir && !fs.existsSync(createdDir), 'temporary source worktree must be removed');
  const afterCount = git(policyRoot, 'worktree', 'list', '--porcelain').split('\n').filter(l => l.startsWith('worktree ')).length;
  assert.equal(afterCount, initialCount, 'no git worktree registration may leak after error');
});
