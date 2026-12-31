import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import test from 'node:test';
import {readSuite} from '../../gates/lib/catalog.mjs';
import {qualityProfiles} from './quality-scope.mjs';
import {approvedGroupSteps,scheduleGateJobs} from './quality-execution.mjs';
import {digest} from '../../gates/lib/impact.mjs';
import {comparePolicies, gateConsumers, inlineObligations, qualifyPlans, qualityShadow,workflow} from './quality-impact.mjs';
import {verifyGateResults,verifyLegacyQuality} from './quality-impact-receipts.mjs';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)),'../..');
const yaml = fs.readFileSync(path.join(root,workflow),'utf8');
const fixture = {mode:'loose',inputs:['src/**'],requires:['bash','node']};
const gate = (id, changes={}) => ({...fixture,id,...changes});
const policy = (gates,suites) => ({gates,suites,consumers:[{job:'tooling-check',suites:['tools'],ids:[]}]});
const old = policy([gate('alpha'),gate('beta')],{tools:['alpha','beta']});

const maxJobTimeoutMinutes = 60;

function assertQualityJobTimeouts(source) {
  const lines = source.split(/\r?\n/);
  const jobSection = lines.indexOf('jobs:');
  assert.ok(jobSection >= 0, 'CI Quality jobs section is missing');

  const jobs = [];
  for (const line of lines.slice(jobSection + 1)) {
    if (!line.trim() || line.trimStart().startsWith('#')) continue;
    if (!line.startsWith(' ')) break;

    if (/^ {2}\S/.test(line)) {
      const header = /^ {2}([a-zA-Z_][\w-]*):\s*(?:#.*)?$/.exec(line);
      assert.ok(header, `Unrecognized CI Quality job declaration: ${line.trim()}`);
      jobs.push({id: header[1], timeouts: []});
      continue;
    }
    const declaration = /^ {4}timeout-minutes:\s*([^#]*)(?:#.*)?$/.exec(line);
    if (declaration) jobs.at(-1)?.timeouts.push(declaration[1].trim());
  }

  assert.ok(jobs.length, 'CI Quality declares no jobs');
  for (const {id, timeouts} of jobs) {
    const [minutes] = timeouts;
    assert.ok(timeouts.length === 1 && /^[1-9]\d*$/.test(minutes) && Number(minutes) <= maxJobTimeoutMinutes,
      `${id} must declare one integer job timeout between 1 and ${maxJobTimeoutMinutes} minutes`);
  }
}

test('all CI Quality jobs have an explicit bounded job timeout', () => {
  assertQualityJobTimeouts(yaml);
});

test('the job timeout check rejects missing, excessive and dynamic matrix budgets', () => {
  const matrixWorkflow = declaration => `jobs:
  scope:
    timeout-minutes: 10
  gate:
${declaration}
    strategy:
      matrix:
        runner: [ubuntu-24.04, macos-15]
    steps:
      - run: echo bounded step
        timeout-minutes: 1
`;
  assert.doesNotThrow(() => assertQualityJobTimeouts(matrixWorkflow('    timeout-minutes: 45')));
  for (const invalid of [
    '',
    '    timeout-minutes: 0',
    '    timeout-minutes: 360',
    '    timeout-minutes: ${{ matrix.budget }}',
    '    timeout-minutes: 10\n    timeout-minutes: 20',
  ]) {
    assert.throws(() => assertQualityJobTimeouts(matrixWorkflow(invalid)), /gate must declare one integer job timeout/);
  }
});

test('the hosted Quality planning shell parses with YAML block indentation removed',() => {
  const step = yaml.split('      - name: Plan exact-source Quality Gates and producers\n')[1].split('      - name:')[0];
  const shell = step.split('        run: |\n')[1].replace(/^ {10}/gm,'');
  assert.ok(shell.includes('scripts/ci/quality-plan.mjs'));
  execFileSync('bash',['-n'],{input:shell,stdio:['pipe','pipe','pipe']});
});

test('ci-quality-policy-preflight retires duplicate heavy workload execution in favor of single-pipeline CI Quality',() => {
  const preflight = fs.readFileSync(path.join(root,'.github/workflows/ci-quality-policy-preflight.yml'),'utf8');
  assert.ok(!/^  workload:\s*$/m.test(preflight),'retired duplicate workload job must not return');
  assert.ok(!preflight.includes('qualify-workload') && !preflight.includes('qualify-native-workload'),
    'preflight must not invoke duplicate Gate workload runners');
  assert.ok(preflight.includes('quality-plan-qualification.mjs --contract-only'),
    'preflight must authenticate contract-only qualification without heavy Gate execution');
});

test('a skipped matrix ancestor does not suppress required Quality lanes or Web dist',() => {
  for (const [job,flag] of Object.entries({'instruction-check':'instruction','workflow-check':'workflow','tooling-check':'tooling','web-tests':'web'})) {
    const header=yaml.split('  '+job+':\n')[1].split('    runs-on:')[0];
    assert.ok(header.includes('!cancelled()') && header.includes("needs.scope.result == 'success'") &&
      header.includes("needs.atomic-receipts.result == 'success'") && header.includes("needs.scope.outputs."+flag+" == 'true'"),job);
  }
  const dist=yaml.split('  web-dist:\n')[1].split('    runs-on:')[0];
  assert.ok(dist.includes('!cancelled()') && dist.includes("needs.web-check.result == 'success'"));
});

test('receipt authentication waits only on the planned matrix and no standalone native executor',() => {
  const receipts = yaml.split('  atomic-receipts:\n')[1].split('    runs-on:')[0];
  assert.match(receipts, /^    needs: \[scope, gate\]$/m);
  assert.ok(receipts.includes("!cancelled() && needs.scope.result == 'success'"));
  assert.ok(!/^  native-macos-check:/m.test(yaml));
  const aggregate = yaml.split('  web-check:\n')[1].split('  web-dist:\n')[0];
  assert.ok(!aggregate.includes('native-macos-check'));
  assert.ok(aggregate.includes('atomic-receipts'));
});

test('quality-lightweight.sh retains only prepare/execute for lightweight Gate groups and retires heavy preflight workloads',() => {
  const shell = fs.readFileSync(path.join(root,'scripts/ci/quality-lightweight.sh'),'utf8');
  assert.match(shell, /^  prepare\)$/m);
  assert.match(shell, /^  execute\)$/m);
  for (const retired of ['prepare-workload)', 'qualify-plan)', 'qualify-workload)', 'qualify-native-workload)']) {
    assert.ok(!shell.includes(retired), 'retired heavy preflight subcommand returned: ' + retired);
  }
});

test('canonical CI Quality owns all Gate capabilities without duplicate preflight provisioning',() => {
  const preflight = fs.readFileSync(path.join(root,'.github/workflows/ci-quality-policy-preflight.yml'),'utf8');
  assert.ok(!/^  workload:\s*$/m.test(preflight),'preflight must not define a duplicate workload matrix');
  for (const cap of ['actionlint','analytics-deps','analytics-tools']) {
    assert.ok(yaml.includes(`contains(matrix.requires, '${cap}')`), 'ci-quality missing capability setup: '+cap);
    assert.ok(!preflight.includes(`contains(matrix.requires, '${cap}')`), 'preflight must not duplicate capability setup: '+cap);
  }
});

test('migrated #5230 Gate scripts fail closed (exit 2) on wrong OS or missing prerequisites', t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-5230-neg-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  // Stub uname returning Linux x86_64 to prove Darwin arm64 Gates fail closed with exit 2.
  const fakeBin = path.join(dir, 'bin');
  fs.mkdirSync(fakeBin);
  fs.writeFileSync(path.join(fakeBin, 'uname'), '#!/bin/sh\necho "Linux x86_64"\n', { mode: 0o755 });
  for (const script of [
    'scripts/native-macos-process-stress.sh',
    'scripts/native-macos-runtime-gate.sh',
    'scripts/check-workflow-actionlint.sh',
    'scripts/repository-analytics/check-verification.sh',
    'scripts/check-ws-runtime-baseline.sh',
  ]) {
    execFileSync('bash', ['-n', path.join(root, script)], { stdio: ['ignore', 'pipe', 'pipe'] });
  }
  for (const script of ['scripts/native-macos-process-stress.sh', 'scripts/native-macos-runtime-gate.sh']) {
    let status = 0;
    try {
      execFileSync('bash', [path.join(root, script)], {
        cwd: root,
        env: { PATH: `${fakeBin}:/usr/bin:/bin`, HOME: dir },
        stdio: ['ignore', 'pipe', 'pipe'],
      });
    } catch (err) { status = err.status; }
    assert.equal(status, 2, script + ' must exit 2 on non-Darwin-arm64');
  }
  // Missing actionlint exits 2.
  let actionlintStatus = 0;
  try {
    execFileSync('bash', [path.join(root, 'scripts/check-workflow-actionlint.sh')], {
      cwd: root,
      env: { PATH: `${fakeBin}:/usr/bin:/bin`, HOME: dir },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  } catch (err) { actionlintStatus = err.status; }
  assert.equal(actionlintStatus, 2, 'check-workflow-actionlint.sh must exit 2 when actionlint is absent');

  // Invalid QUALITY_BASE_SHA exits 2 even when actionlint is present.
  fs.writeFileSync(path.join(fakeBin, 'actionlint'), '#!/bin/sh\nexit 0\n', { mode: 0o755 });
  let badShaStatus = 0;
  try {
    execFileSync('bash', [path.join(root, 'scripts/check-workflow-actionlint.sh')], {
      cwd: root,
      env: { PATH: `${fakeBin}:/usr/bin:/bin`, HOME: dir, QUALITY_BASE_SHA: 'not-a-sha', QUALITY_HEAD_SHA: 'also-bad' },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
  } catch (err) { badShaStatus = err.status; }
  assert.equal(badShaStatus, 2, 'check-workflow-actionlint.sh must exit 2 on invalid SHAs');
});

test('ordinary lightweight Gates reuse one verified exact-SHA read-only checkout while preserving sandbox isolation',t => {
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'quality-single-gate-'));
  t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const control=path.join(dir,'control');
  fs.mkdirSync(path.join(control,'gates/lib'),{recursive:true});
  for (const file of ['gates/run','gates/lib/common.sh']) {
    fs.copyFileSync(path.join(root,file),path.join(control,file));
    fs.chmodSync(path.join(control,file),0o755);
  }
  const git=(...args)=>execFileSync('git',args,{cwd:dir,stdio:['ignore','pipe','pipe'],encoding:'utf8'}).trim();
  git('init','-q','control');
  git('-C','control','add','gates');
  git('-C','control','-c','user.name=Fixture','-c','user.email=fixture@example.invalid',
    'commit','-qm','Runner fixture');
  const sha=git('-C','control','rev-parse','HEAD');
  git('clone','-q','control','source');
  fs.writeFileSync(path.join(dir,'quality-lightweight-image'),'sha256:'+'a'.repeat(64));
  fs.writeFileSync(path.join(dir,'docker'),[
    '#!/bin/sh',
    '[ "$1" = run ] || exit 91',
    'stage=""',
    'prev=""',
    'for arg in "$@"; do',
    '  if [ "$prev" = --mount ]; then',
    '    case "$arg" in *,target=/stage) stage="${arg#type=bind,source=}"; stage="${stage%,target=/stage}" ;; esac',
    '  fi',
    '  prev="$arg"',
    'done',
    'if [ -n "$stage" ]; then',
    '  printf "%s\\n" "$@" > "$RUNNER_TEMP/materialize-args"',
    '  printf "m\\n" >> "$RUNNER_TEMP/calls"',
    '  if [ "${FAIL_MATERIALIZE:-0}" = 1 ]; then',
    '    printf "materialize failure\\n"',
    '    exit 19',
    '  fi',
    '  mkdir -p "$stage/repo/.git"',
    '  exit 0',
    'fi',
    'printf "%s\\n" "$@" > "$RUNNER_TEMP/execute-args"',
    'printf "e\\n" >> "$RUNNER_TEMP/calls"',
    'printf "::notice::candidate output\\n"',
    'exit 23',
    '',
  ].join('\n'),{mode:0o755});
  const shell=path.join(root,'scripts/ci/quality-lightweight.sh');
  const env={...process.env,PATH:dir+':'+process.env.PATH,RUNNER_TEMP:dir,GITHUB_WORKSPACE:dir,
    EXACT_HEAD:sha,REQUIRED_CAPABILITIES:'bash'};
  // Failed materialization leaves no verified head receipt.
  assert.throws(()=>execFileSync('bash',[shell,'execute','fixture-gate'],{cwd:dir,
    env:{...env,FAIL_MATERIALIZE:'1'},stdio:['ignore','pipe','pipe'],encoding:'utf8'}),error=>{
    assert.equal(error.status,19,error.stderr);
    return true;
  });
  assert.ok(!fs.existsSync(path.join(dir,'quality-lightweight-source/head')));
  fs.writeFileSync(path.join(dir,'calls'),'');
  // First execution materializes once; second execution reuses the verified read-only checkout.
  for (const id of ['fixture-gate','second-gate']) {
    assert.throws(()=>execFileSync('bash',[shell,'execute',id],{cwd:dir,env,
      stdio:['ignore','pipe','pipe'],encoding:'utf8'}),error=>{
      assert.equal(error.status,23,error.stderr);
      assert.match(error.stdout,/::stop-commands::([0-9a-f]{48})\n::notice::candidate output\n\n::\1::/);
      return true;
    });
  }
  assert.equal(fs.readFileSync(path.join(dir,'calls'),'utf8'),'m\ne\ne\n');
  for (const argsFile of ['materialize-args','execute-args']) {
    const args=fs.readFileSync(path.join(dir,argsFile),'utf8');
    assert.match(args,/--read-only\n/);
    assert.match(args,/--network\nnone\n/);
    assert.match(args,/--user\n65534:65534\n/);
    assert.match(args,/--cap-drop\nALL\n/);
    assert.match(args,/--security-opt\nno-new-privileges\n/);
    assert.ok(args.includes('source='+path.join(dir,'source','.git','objects')+',target=/objects,readonly'));
  }
  const execArgs=fs.readFileSync(path.join(dir,'execute-args'),'utf8');
  assert.ok(execArgs.includes('source='+path.join(dir,'quality-lightweight-source/work/repo')+',target=/workspace,readonly'));
  assert.ok(execArgs.includes('GIT_OPTIONAL_LOCKS=0'));
  assert.ok(execArgs.includes('test "$(git rev-parse HEAD)" = "$1"'));
  assert.deepEqual(execArgs.split('\n').slice(-6,-1),['bash',sha,'second-gate','bash','']);
  // Tampered head receipt forces re-materialization instead of mounting an unverified SHA.
  fs.writeFileSync(path.join(dir,'quality-lightweight-source/head'),'0'.repeat(40)+'\n');
  assert.throws(()=>execFileSync('bash',[shell,'execute','third-gate'],{cwd:dir,env,
    stdio:['ignore','pipe','pipe'],encoding:'utf8'}),error=>error.status===23);
  assert.equal(fs.readFileSync(path.join(dir,'calls'),'utf8'),'m\ne\ne\nm\ne\n');
  assert.equal(fs.readFileSync(path.join(dir,'quality-lightweight-source/head'),'utf8'),sha+'\n');
});

test('the isolated image preparer caches reusable layers, preserves bounded diagnostics and rejects corrupt caches',t => {
  const dir=fs.mkdtempSync(path.join(os.tmpdir(),'quality-prepare-'));
  t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const bin=path.join(dir,'bin');
  const cacheDir=path.join(dir,'image-cache');
  fs.mkdirSync(bin);
  const image=path.join(dir,'quality-lightweight-image');
  const script=path.join(root,'scripts/ci/quality-lightweight.sh');
  const id='sha256:'+'a'.repeat(64);
  const docker=({buildLines,inspectId='',loadOk=true,saveOk=true})=>{
    fs.writeFileSync(path.join(bin,'docker'),[
      '#!/bin/sh',
      'sub="$1"',
      'case "$sub" in',
      '  inspect|image)',
      '    if [ -n "${INSPECT_ID:-}" ] && [ -f "$RUNNER_TEMP/daemon-has-image" ]; then',
      '      printf "%s\\n" "$INSPECT_ID"; exit 0',
      '    fi',
      '    exit 1',
      '    ;;',
      '  load)',
      '    printf "load\\n" >> "$RUNNER_TEMP/docker-calls"',
      '    cat >/dev/null',
      loadOk ? '    printf "ok" > "$RUNNER_TEMP/daemon-has-image"; exit 0' : '    exit 1',
      '    ;;',
      '  save)',
      '    printf "save\\n" >> "$RUNNER_TEMP/docker-calls"',
      saveOk ? '    printf "fake-image-tar\\n"; exit 0' : '    exit 1',
      '    ;;',
      '  build)',
      '    printf "build\\n" >> "$RUNNER_TEMP/docker-calls"',
      '    printf "%s\\n" "$@" > "$RUNNER_TEMP/docker-arguments"',
      '    cat >/dev/null',
      '    iid=""',
      '    while [ $# -gt 0 ]; do',
      '      if [ "$1" = --iidfile ]; then iid=$2; shift 2; continue; fi',
      '      shift',
      '    done',
      ...buildLines,
      '    ;;',
      'esac',
      '',
    ].join('\n'),{mode:0o755});
  };
  const run=(extraEnv={})=>execFileSync('bash',[script,'prepare'],{cwd:dir,encoding:'utf8',
    env:{...process.env,PATH:bin+':'+process.env.PATH,RUNNER_TEMP:dir,REQUIRED_CAPABILITIES:'bash node',...extraEnv},
    stdio:['ignore','pipe','pipe']});
  // Uncached build publishes receipt and tags image.
  docker({buildLines:[`printf "${id}\\n" > "$iid"`]});
  assert.equal(run(),'');
  assert.equal(fs.readFileSync(image,'utf8'),id+'\n');
  const args=fs.readFileSync(path.join(dir,'docker-arguments'),'utf8');
  assert.ok(args.includes('PACKAGES=git ca-certificates diffutils findutils grep sed gawk tar gzip\n'));
  assert.match(args,/--tag\nquality-lightweight:[a-f0-9]{24}\n/);
  assert.ok(!args.includes('--quiet'));
  // Cache miss builds and saves compressed image + id.
  fs.writeFileSync(path.join(dir,'docker-calls'),'');
  assert.equal(run({QUALITY_LIGHTWEIGHT_IMAGE_CACHE:cacheDir}),'');
  assert.equal(fs.readFileSync(path.join(dir,'docker-calls'),'utf8'),'build\nsave\n');
  const cached=fs.readdirSync(cacheDir);
  const tarName=cached.find(name=>name.endsWith('.tar.gz'));
  assert.ok(tarName && cached.some(name=>name.endsWith('.id')));
  // Cache hit via tarball load skips docker build completely.
  fs.writeFileSync(path.join(dir,'docker-calls'),'');
  docker({buildLines:['exit 99'],inspectId:id});
  assert.equal(run({QUALITY_LIGHTWEIGHT_IMAGE_CACHE:cacheDir,INSPECT_ID:id}),'');
  assert.equal(fs.readFileSync(path.join(dir,'docker-calls'),'utf8'),'load\n');
  assert.equal(fs.readFileSync(image,'utf8'),id+'\n');
  // Local daemon hit skips both load and build.
  fs.writeFileSync(path.join(dir,'docker-calls'),'');
  assert.equal(run({QUALITY_LIGHTWEIGHT_IMAGE_CACHE:cacheDir,INSPECT_ID:id}),'');
  assert.equal(fs.readFileSync(path.join(dir,'docker-calls'),'utf8'),'');
  // Corrupt cache tarball falls back cleanly to docker build.
  fs.rmSync(path.join(dir,'daemon-has-image'),{force:true});
  fs.writeFileSync(path.join(cacheDir,tarName),'not-gzip');
  fs.writeFileSync(path.join(dir,'docker-calls'),'');
  docker({buildLines:[`printf "${id}\\n" > "$iid"`],loadOk:false});
  assert.equal(run({QUALITY_LIGHTWEIGHT_IMAGE_CACHE:cacheDir,INSPECT_ID:id}),'');
  assert.equal(fs.readFileSync(path.join(dir,'docker-calls'),'utf8'),'build\nsave\n');
  // Failed build emits bounded diagnostics and leaves no stale image receipt.
  docker({buildLines:[
    'i=0',
    'while [ "$i" -lt 2000 ]; do printf "step %s downloading and unpacking\\n" "$i"; i=$((i+1)); done',
    "printf 'E: Failed to fetch http://archive.ubuntu.com/ubuntu/pool/main/g/git/git_2.43.0-1ubuntu7_amd64.deb  502  Bad Gateway\\n'",
    "printf '::error::package output must stay data\\n'",
    'exit 100',
  ]});
  let failure;
  assert.throws(()=>run(),error=>{failure=error;return true;});
  assert.equal(failure.status,100);
  assert.match(failure.stdout,/E: Failed to fetch http:\/\/archive\.ubuntu\.com\/[^\n]*502  Bad Gateway/);
  assert.match(failure.stdout,/::stop-commands::([0-9a-f]{48})\n[\s\S]*\n::\1::/);
  const marker=failure.stdout.match(/::stop-commands::([0-9a-f]{48})/)[1];
  const hostile=failure.stdout.indexOf('::error::');
  assert.ok(hostile>failure.stdout.indexOf('::stop-commands::'+marker));
  assert.ok(hostile<failure.stdout.indexOf('::'+marker+'::'));
  assert.ok(failure.stdout.length<70000);
  assert.ok(!fs.existsSync(image));
});

test('the atomic candidate inventory includes every live CI suite and direct invocation',() => {
  const ids=new Set(qualityProfiles.flatMap(name=>readSuite(root,name)));
  for (const id of ['instruction-contract','workflow-conventions','web-test-unit',
    'design-token-boundary-selftest','pre-push-diff-base-selftest','acceptance-executor-selftest',
    'acceptance-agent-selftest','web-build-artifact-selftest']) assert.ok(ids.has(id),id);
  const worker=yaml.split('  gate:\n')[1].split('  atomic-receipts:\n')[0];
  assert.ok(worker.includes('strategy:') && worker.includes('fail-fast: false'));
  assert.ok(worker.includes('Execute Gate ${{ matrix.id }}') && worker.includes('./gates/run "$GATE_ID"'));
  for (const step of ['Install Web dependencies','Set up Rust','Install tmux','Install Cargo coverage tool']) {
    assert.ok(worker.includes('- name: '+step+'\n        if: contains(matrix.requires,'),step);
  }
  assert.ok(yaml.includes('working-directory: source'));
  assert.ok(yaml.includes('working-directory: trusted'));
  assert.ok(yaml.includes('node scripts/ci/quality-plan.mjs ../source'));
  assert.ok(yaml.includes('quality-impact-${{ github.run_id }}-${{ github.run_attempt }}'));
});

test('bounded compatible groups reuse setup, qualify new Gates independently and reject altered static commands',() => {
  const ids=[...approvedGroupSteps()].slice(0,25);
  const planned=scheduleGateJobs([{os:'linux',requires:['node'],ids:[...ids,'new-gate']},
    {os:'linux',requires:['cargo'],ids:['rust-coverage']}],new Set(ids));
  const groups=planned.include.filter(row=>row.kind==='group');
  assert.deepEqual(groups.map(group=>group.ids.length),[12,12]);
  const singles=planned.include.filter(row=>row.kind==='gate');
  assert.deepEqual(singles.map(job=>job.id).sort(),[ids.at(-1),'new-gate','rust-coverage'].sort());
  assert.deepEqual(planned.include.flatMap(row=>row.ids).sort(),[...ids,'new-gate','rust-coverage'].sort());
  assert.throws(()=>approvedGroupSteps(yaml.replace('run: trusted/scripts/ci/quality-lightweight.sh execute '+ids[0],
    'run: echo fake-pass')),/unexpected static Gate command/);
});

test('a rerun reuses the first protected policy SHA via immutable Attempt 1 API and rejects missing, foreign or non-ancestor pins', t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(),'quality-policy-pin-'));
  t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const pin = yaml.match(/- name: Pin protected Main policy for the Quality run[\s\S]*?run: \|\n([\s\S]*?)(?=      - name:)/)[1];
  const output = path.join(dir,'out');
  const first='1'.repeat(40),other='2'.repeat(40),head='4'.repeat(40);
  fs.writeFileSync(path.join(dir,'gh'),`#!/bin/sh
case "$*" in
  *git/ref/heads/main*) printf "%s\\n" "$TEST_MAIN_SHA" ;;
  *compare/*) printf "%s\\n" "$TEST_ANCESTOR_SHA" ;;
  *attempts/1/jobs*) printf "%s\\n" "$TEST_ATTEMPT1_JOBS" ;;
  *attempts/1*) printf "%s\\n" "$TEST_ATTEMPT1_RUN" ;;
  *) echo "unexpected gh call: $*" >&2; exit 9 ;;
esac
`,{mode:0o755});
  const makeRun = (overrides = {}) => {
    const r = { id: '777', run_attempt: '1', repo: 'example/nession', event: 'pull_request', head_sha: head, path: '.github/workflows/ci-quality.yml', ...overrides };
    return `${r.id}|${r.run_attempt}|${r.repo}|${r.event}|${r.head_sha}|${r.path}`;
  };
  const makeJobs = (pins = [first], { runId = '777', headSha = head } = {}) =>
    pins.length === 0 ? `${runId}|${headSha}|` : `${runId}|${headSha}|${pins.join(',')}`;
  const activate = (attempt, main, { event='pull_request', ancestor=main, attempt1Run=makeRun(), attempt1Jobs=makeJobs() } = {}) => {
    fs.writeFileSync(output,'');
    execFileSync('bash',['-c',pin],{stdio:'pipe',env:{...process.env,PATH:dir+':'+process.env.PATH,
      RUNNER_TEMP:dir,GITHUB_OUTPUT:output,GITHUB_EVENT_NAME:event,GITHUB_RUN_ATTEMPT:attempt,
      GITHUB_RUN_ID:'777',PR_HEAD_SHA:head,
      GITHUB_SHA:'3'.repeat(40),GITHUB_REPOSITORY:'example/nession',
      TEST_MAIN_SHA:main,TEST_ANCESTOR_SHA:ancestor,
      TEST_ATTEMPT1_RUN:attempt1Run,TEST_ATTEMPT1_JOBS:attempt1Jobs}});
    return fs.readFileSync(output,'utf8').trim();
  };
  // Attempt 1 pull_request pins protected main and records plan_attempt=1.
  assert.equal(activate('1', first), `sha=${first}\nplan_attempt=1`);
  // Attempt 2 full rerun recovers immutable Attempt 1 pin from Attempts API (no artifact required).
  assert.equal(activate('2', other, { ancestor: first }), `sha=${first}\nplan_attempt=2`);
  // Negative: non-ancestor pin fails closed.
  assert.throws(() => activate('2', other, { ancestor: other }));
  // Negative: Attempt 1 missing Bind protected Quality policy step fails closed.
  assert.throws(() => activate('2', first, { attempt1Jobs: makeJobs([]) }));
  // Negative: Attempt 1 foreign head_sha fails closed.
  assert.throws(() => activate('2', first, { attempt1Run: makeRun({ head_sha: other }) }));
  // Negative: duplicate Bind protected Quality policy steps fail closed.
  assert.throws(() => activate('2', first, { attempt1Jobs: makeJobs([first, other]) }));
  // Negative: duplicate Attempt 1 scope jobs fail closed.
  assert.throws(() => activate('2', first, { attempt1Jobs: `${makeJobs([first])}\n${makeJobs([first])}` }));
  // A push run pins its own protected Main SHA on attempt 1 and any full rerun,
  // with zero artifact dependency.
  assert.equal(activate('1', other, { event: 'push' }), `sha=${'3'.repeat(40)}\nplan_attempt=1`);
  assert.equal(activate('2', other, { event: 'push' }), `sha=${'3'.repeat(40)}\nplan_attempt=2`);
});

test('narrowing, removal, capability changes and new gates never subtract trusted work',() => {
  const target = policy([
    gate('alpha',{mode:'strict',inputs:['narrow/**'],requires:['bash']}),
    gate('new-gate'),gate('unregistered'),
  ],{tools:['new-gate']});
  const compare=comparePolicies(old,target);
  for (const reason of ['removed-capability','removed-gate','removed-suite-obligation',
    'unregistered-new-gate','removed-quality-consumer']) assert.ok(compare.blockers.some(b => b.reason === reason));
  const baseline = {selectedIds:['alpha','beta'],decisions:old.gates};
  const candidate = {selectedIds:[],decisions:[]};
  const qualified = qualifyPlans(baseline,candidate,compare,target);
  assert.deepEqual(qualified.selectedIds,['alpha','beta','new-gate','unregistered']);
  assert.deepEqual(qualified.groups,[{os:'linux',requires:['bash','node'],ids:qualified.selectedIds}]);
  const addedMembership = comparePolicies(old,policy(old.gates,{tools:['alpha','beta'],extra:['beta']}));
  assert.deepEqual(addedMembership.changes,[{id:'beta',suite:'extra',reason:'added-suite-obligation'}]);
  target.gates[0].requires=['unknown'];
  assert.throws(() => qualifyPlans(baseline,candidate,compare,target),/unknown Gate setup/);
});

test('retired inline obligations are owned by canonical Gates, not duplicate workflow execution',() => {
  const on = {workflow:true,rust:true,native:true,tooling:true,analytics:true,web:true};
  const required = inlineObligations(on,'push',() => true);
  assert.deepEqual(required.map(item=>item.id),['actionlint','controller-negative-contracts',
    'ws-runtime-baseline','native-runtime','analytics-grammars','analytics-verification',
    'web-aggregate','main-web-dist']);
  const suite = name => readSuite(root,name);
  for (const id of ['workflow-actionlint','controller-dispatch-selftest','dispatch-intent-selftest',
    'worker-preflight-selftest','controller-request-selftest','controller-bug-dispatch-selftest']) {
    assert.ok(suite('quality-workflow-ci').includes(id),'missing workflow Gate owner '+id);
  }
  assert.ok(suite('quality-rust').includes('ws-runtime-baseline'));
  assert.ok(suite('quality-tooling').includes('repository-analytics-grammar'));
  assert.ok(suite('quality-tooling').includes('repository-analytics-verification'));
  for (const id of ['native-macos-compile','native-macos-process-discovery',
    'native-macos-process-stress','native-macos-runtime']) {
    assert.ok(suite('quality-native').includes(id),'missing native Gate owner '+id);
  }
  // The pre-cutover planner data stays readable; family jobs keep only genuine
  // aggregate/artifact/evidence actions (#5315's run-store-inventory requires
  // the trusted-main grammar evidence in tooling-check). The Gate verdict and
  // every Gate command stay in the matrix.
  const gateOwned = new Set(['actionlint','controller-negative-contracts','native-runtime',
    'analytics-verification','ws-runtime-baseline']);
  for (const {id,job,steps} of required) {
    const start = yaml.indexOf('  '+job+':\n');
    if (start < 0) { assert.equal(job,'native-macos-check','missing producer job '+job); continue; }
    const body = yaml.slice(start).split(/\n  [a-z0-9-]+:\n/)[0];
    assert.ok(!body.includes('./gates/run'),job+' must not execute Gate commands');
    if (gateOwned.has(id)) {
      for (const name of steps) assert.ok(!body.includes('- name: '+name+'\n'),id+' / '+name);
    } else {
      for (const name of steps) assert.ok(body.includes('- name: '+name+'\n'),id+' / '+name);
    }
  }
  assert.ok(!/^  native-macos-check:/m.test(yaml));
  const onPr = inlineObligations(on,'pull_request',() => false);
  assert.deepEqual(onPr.filter(o => o.decision === 'not_applicable').map(o => o.id),
    ['analytics-grammars','analytics-verification','main-web-dist']);
  assert.deepEqual(inlineObligations({},'push',() => true).filter(o=>o.decision==='required').map(o=>o.id),['web-aggregate']);
});

test('shadow reads exact Git blobs and ignores candidate code and dirty files', t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(),'quality-impact-test-'));
  t.after(()=>fs.rmSync(dir,{recursive:true,force:true}));
  const repository = name => path.join(dir,name);
  const git = (cwd,...args) => execFileSync('git',['-c','user.name=Fixture','-c','user.email=fixture@example.invalid',
    '-C',cwd,...args],{encoding:'utf8'}).trim();
  const trusted=repository('trusted'), source=repository('source'), sentinel=repository('executed');
  fs.mkdirSync(trusted);
  git(trusted,'init','-q');
  for (const subdir of ['gates/checks','gates/suites','.github/workflows']) fs.mkdirSync(path.join(trusted,subdir),{recursive:true});
  const gateText = (id,mode,inputs) => `#!/usr/bin/env bash
set -euo pipefail
GATE_DIR="$(cd "$(dirname "${'\${BASH_SOURCE[0]}'}")" && pwd -P)"
source "${'\${GATE_DIR}'}/../lib/common.sh"
GATE_ID='${id}'
GATE_NAME='fixture'
GATE_COMMAND='fixture'
GATE_SUCCESS='pass'
GATE_FAILURE='fail'
GATE_REPAIR='repair'
GATE_OWNER='fixture'
GATE_MATCH_MODE='${mode}'
GATE_INPUTS=('${inputs}')
GATE_REQUIRES=('node')
gate_check() {
  touch "${sentinel}"
}
gate_main "$@"
`;
  fs.writeFileSync(path.join(trusted,'gates/checks/proof.sh'),gateText('proof','loose','input/**'),{mode:0o755});
  fs.writeFileSync(path.join(trusted,'gates/suites/fixture.gates'),'proof\n');
  const consumer = Object.keys({'rust-check':1,'web-tests':1,'tooling-check':1,'workflow-check':1,'instruction-check':1})
    .map(job => '  '+job+':\n      run: ./gates/run --suite fixture').join('\n');
  fs.writeFileSync(path.join(trusted,workflow),consumer);
  git(trusted,'add','.');git(trusted,'commit','-qm','trusted');
  const base=git(trusted,'rev-parse','HEAD');
  git(dir,'clone','--quiet',trusted,source);
  const write = (file,content) => fs.writeFileSync(path.join(source,file),content);
  write('gates/checks/proof.sh',gateText('proof','strict','new/**'));
  write('gates/checks/new.sh',gateText('new','strict','new/**'));fs.chmodSync(path.join(source,'gates/checks/new.sh'),0o755);
  write('gates/suites/fixture.gates','new\n');
  git(source,'add','.');git(source,'commit','-qm','candidate');
  const head=git(source,'rev-parse','HEAD');
  write('gates/suites/fixture.gates','dirty-untracked-policy\n');
  const scope = {policy:base,base,head,rust:'false',web:'false',tooling:'true',workflow:'false',
    instruction:'false',native:'false',analytics:'false'};
  const input = {policyRoot:trusted,sourceRoot:source,repo:'nession/fixture',event:'pull_request',runId:'4',attempt:'1',scope};
  const report=qualityShadow(input);
  assert.equal(report.shadowStatus,'migration-blocked',report.error);
  assert.equal(report.baseline.policySha,base);
  assert.equal(report.candidate.policySha,head);
  assert.deepEqual(report.qualified.selectedIds,['new','proof']);
  assert.deepEqual(report.legacyIds,['new']);
  assert.deepEqual(report.shadowOnly,['proof']);
  assert.deepEqual(report,qualityShadow(input));
  assert.equal(fs.existsSync(sentinel),false);
  write('gates/suites/fixture.gates','new\n');
  write(workflow,consumer+'\n      # proposed change to an inline producer\n');
  git(source,'add','.');git(source,'commit','-qm','workflow change');
  const alteredProducer=qualityShadow({...input,scope:{...scope,head:git(source,'rev-parse','HEAD')}});
  assert.ok(alteredProducer.comparison.blockers.some(b => b.file===workflow && b.reason==='changed-quality-producer'));

  write('gates/checks/proof.sh','candidate syntax cannot be evaluated\n');
  git(source,'add','.');git(source,'commit','-qm','unavailable');
  const unavailable=qualityShadow({...input,scope:{...scope,head:git(source,'rev-parse','HEAD')}});
  assert.equal(unavailable.shadowStatus,'candidate-unavailable');
  assert.deepEqual(unavailable.baseline.selectedIds,['proof']);
  assert.equal(unavailable.legacyIds,undefined);
  assert.throws(()=>qualityShadow(input),/source checkout moved/);
});

test('per-Gate readback rejects missing, duplicated, failed or misbound results',() => {
  const hash='a'.repeat(64);
  const log=JSON.stringify({reportDigest:hash,id:'alpha',exitCode:0});
  const line='2026-12-03T00:00:00Z GATE_RESULT_V1 '+log;
  assert.deepEqual(verifyGateResults(['alpha'],line,hash),['alpha']);
  for (const bad of ['',line+'\n'+line,line.replace('alpha','beta'),line.replace(hash,'b'.repeat(64)),
    line.replace('"exitCode":0','"exitCode":1'),line.replace('"exitCode":0','"exitCode":2')]) {
    assert.throws(()=>verifyGateResults(['alpha'],bad,hash));
  }
  assert.throws(()=>verifyGateResults([],line,hash));
});

test('readback authenticates run, job, scope digest, per-Gate result and artifact attempt',async() => {
  const head='1'.repeat(40), policySha='2'.repeat(40);
  const repo='nession/fixture';
  const report={schemaVersion:1,enforcement:'legacy',producerChanges:[],shadowStatus:'compared',
    repo,event:'pull_request',runId:'100',attempt:'2',head,base:policySha,policySha,
    legacyJobs:[{job:'tooling-check',required:true,ids:['alpha']}],
    inline:[{id:'ws-runtime-baseline',job:'rust-check',decision:'required',steps:['Publish baseline']}]};
  const reportDigest=digest(report),expectedReport={...report,reportDigest};
  const run={id:100,run_attempt:2,repository:{full_name:repo},event:'pull_request',path:workflow,
    head_sha:head,status:'completed',conclusion:'success'};
  const job=(name,id,steps)=>({id,name,run_id:100,run_attempt:2,head_sha:head,status:'completed',conclusion:'success',
    started_at:'2026-12-03T01:00:00Z',completed_at:'2026-12-03T01:10:00Z',
    steps:steps.map(name=>({name,conclusion:'success'}))});
  const jobs={total_count:3,jobs:[
    job('scope',1,['Classify the exact PR or main-push change','Compare atomic Gate plan with enforced Quality lanes',
      'Preserve exact-source Quality plan']),
    job('tooling-check',2,[]), job('rust-check',3,['Publish baseline'])]};
  const artifacts={total_count:2,artifacts:['quality-impact-100-2','ws-runtime-baseline-'+head].map((name,i)=>({
    id:i+40,name,expired:false,size_in_bytes:24,digest:'sha256:'+'a'.repeat(64),
    workflow_run:{id:100,head_sha:head},created_at:'2026-12-03T01:07:00Z'}))};
  const verify=(options={})=>verifyLegacyQuality({expectedReport,run,jobs,artifacts,protectedBase:policySha,readBlobId:()=>head,
    readJobLog:id=>id===1 ? 'Quality impact shadow: '+JSON.stringify({digest:reportDigest,head,policy:policySha,status:'compared'}) :
      'GATE_RESULT_V1 '+JSON.stringify({reportDigest,id:'alpha',exitCode:0}),...options});
  assert.equal((await verify()).jobs[0].ids[0],'alpha');
  for (const mutate of [j=>j.conclusion='skipped',j=>j.conclusion='cancelled',j=>j.run_attempt=1,
    j=>j.head_sha=policySha,j=>j.run_id=99]) {
    const altered=structuredClone(jobs);mutate(altered.jobs[1]);
    await assert.rejects(verify({jobs:altered}));
  }
  for(const mutate of [a=>a.artifacts.shift(),a=>a.artifacts[1].created_at='2026-12-03T00:59:00Z',
    a=>a.artifacts[1].workflow_run.id=99]) {
    const changed=structuredClone(artifacts);mutate(changed);
    await assert.rejects(verify({artifacts:changed}));
  }
  await assert.rejects(verify({run:{...run,head_sha:policySha}}));
  await assert.rejects(verify({readBlobId:sha=>sha}));
  await assert.rejects(verify({protectedBase:head}));
  await assert.rejects(verify({readJobLog:()=>''}));
  await assert.rejects(verify({expectedReport:{...expectedReport,base:head}}));
});
