import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {createHash, randomBytes} from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';

const args = JSON.parse(process.env.TASK_ARGS_JSON);
const repo = 'https://github.com/BestNathan/nession.git';
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-5029-candidate-'));
const checkout = path.join(dir, 'checkout');
const verifier = fileURLToPath(new URL('./protected-merge-audit.mjs', import.meta.url));
const env = {...process.env, GIT_TERMINAL_PROMPT: '0', CARGO_TARGET_DIR: path.join(dir, 'target')};
const result = {
  pull_request: args.pull_request,
  requested: {base:args.base, head:args.head, candidate:args.candidate, tree:args.tree},
  verifier_sha256: createHash('sha256').update(fs.readFileSync(verifier)).digest('hex'),
  receipts: [],
};

function run(command, argv, cwd = checkout, timeout = 180_000) {
  return spawnSync(command, argv, {cwd, env, timeout, encoding:'utf8', maxBuffer:8*1024*1024});
}

function disclose(output) {
  const marker = randomBytes(24).toString('hex');
  console.log('::stop-commands::' + marker);
  console.log(output.slice(-12_000));
  console.log('::' + marker + '::');
}

function checked(command, argv, cwd = checkout) {
  const child = run(command, argv, cwd);
  if (child.status !== 0) {
    disclose((child.stdout || '') + (child.stderr || ''));
    throw Error(command + ' failed: ' + (child.error?.message || child.status));
  }
  return child.stdout.trim();
}

function verify(candidate, base, head, tree) {
  return run(process.execPath, [verifier,'verify-candidate-checkout',candidate,base,head,tree]);
}

function observeLiveRefs() {
  const rows = checked('git',['ls-remote',repo,'refs/heads/main',
    `refs/pull/${args.pull_request}/head`,`refs/pull/${args.pull_request}/merge`]);
  const refs = Object.fromEntries(rows.split('\n').map(row => row.split('\t').reverse()));
  return {base:refs['refs/heads/main'],head:refs[`refs/pull/${args.pull_request}/head`],
    candidate:refs[`refs/pull/${args.pull_request}/merge`]};
}

function compile(name, command, argv, cwd) {
  const started = Date.now();
  const child = run(command,argv,cwd,720_000);
  const output = (child.stdout || '') + (child.stderr || '');
  result.receipts.push({name,command,argv,status:child.status,
    output_sha256:createHash('sha256').update(output).digest('hex'),
    duration_ms:Date.now()-started});
  disclose(output);
  if (child.status !== 0) throw Error(name + ' failed: ' + (child.error?.message || child.status));
}

try {
  for (const key of ['base','head','candidate','tree','stale_base','stale_head','stale_candidate','stale_tree'])
    assert.match(args[key], /^[a-f0-9]{40}$/);
  for (const key of ['pull_request','stale_pull_request']) assert.ok(Number.isSafeInteger(args[key]) && args[key]>0);
  checked('git',['init','--quiet',checkout],dir);
  result.live_before = observeLiveRefs();
  assert.deepEqual(result.live_before,{base:args.base,head:args.head,candidate:args.candidate});
  checked('git',['fetch','--no-tags','--depth=1',repo,args.candidate,args.stale_candidate]);

  checked('git',['checkout','--quiet','--detach',args.stale_candidate]);
  const old = verify(args.stale_candidate,args.stale_base,args.stale_head,args.stale_tree);
  assert.equal(old.status,0,old.stderr);
  const stale = verify(args.stale_candidate,result.live_before.base,args.stale_head,args.stale_tree);
  assert.notEqual(stale.status,0);
  assert.match(stale.stderr,/EXACT_MERGE_CANDIDATE_CHECKOUT_REQUIRED/);
  result.stale = {pull_request:args.stale_pull_request,historical:JSON.parse(old.stdout),
    current_base:result.live_before.base,rejected:true};

  checked('git',['checkout','--quiet','--detach',args.candidate]);
  const positive = verify(args.candidate,args.base,args.head,args.tree);
  assert.equal(positive.status,0,positive.stderr);
  result.checkout = JSON.parse(positive.stdout);
  const wrongTree = verify(args.candidate,args.base,args.head,args.stale_tree);
  assert.notEqual(wrongTree.status,0);
  assert.match(wrongTree.stderr,/UNEXPECTED_MERGE_CANDIDATE_TREE/);
  result.wrong_tree_rejected = true;
  result.cargo = checked('cargo',['--version']);
  compile('rust-mcp-all-targets','cargo',['check','--locked','-p','nession-mcp','--all-targets'],checkout);
  result.live_after = observeLiveRefs();
  result.current_after = JSON.stringify(result.live_before) === JSON.stringify(result.live_after);
} catch (error) {
  result.error = error.message;
  process.exitCode = 1;
} finally {
  fs.writeFileSync(process.env.TASK_RESULT_PATH, JSON.stringify(result, null, 2));
}
