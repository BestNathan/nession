import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import {classifyRunStorePath,validateRunStoreChange,auditStagedRunStore,
  auditAnchoredRunStore,RUN_STORE_REFS} from './run-store-integrity.mjs';
import {verifyRepositoryMetricsTrustedSource} from './lib/metrics-repository-contract.mjs';

function run(root,...args){
  return execFileSync('git',['-C',root,...args],{encoding:'utf8',stdio:['ignore','pipe','pipe']}).trim();
}
function makeRepo() {
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'nession-run-integrity-'));
  run(root,'init','-q');
  run(root,'config','user.name','Nession Integrity Fixture');
  run(root,'config','user.email','fixture@example.invalid');
  return root;
}
function write(root,name,content) {
  const dest=path.join(root,name);
  fs.mkdirSync(path.dirname(dest),{recursive:true});
  fs.writeFileSync(dest,content);
}
function commit(root,msg){
  run(root,'add','-A');run(root,'commit','-qm',msg);return run(root,'rev-parse','HEAD');
}
// A writable Store publisher cannot safely accept workflow_dispatch from an
// arbitrary ref. No YAML job-level if can protect a modified workflow version
// selected from the attacker-controlled ref, so disable manual dispatch until
// server-enforced trusted writer identity/Rulesets are provisioned (#1690).
// The structural contract lives in its shared owner; this file keeps only fixtures.
const repoMetricsYml=fs.readFileSync('.github/workflows/metrics-repository.yml','utf8');
assert.equal(verifyRepositoryMetricsTrustedSource(repoMetricsYml),true);
assert.throws(()=>verifyRepositoryMetricsTrustedSource(
  repoMetricsYml.replace(/^  repository_dispatch:/m,'  workflow_dispatch:\n  repository_dispatch:')
),/attested-only/);
assert.throws(()=>verifyRepositoryMetricsTrustedSource(
  repoMetricsYml.replace('  contents: read','  contents: write')
),/read-only/);
assert.throws(()=>verifyRepositoryMetricsTrustedSource(
  repoMetricsYml.replace("needs.authorize-replay.result == 'success' && github.ref",
    "github.event_name == 'workflow_dispatch' && github.ref")
),/unsafe Metrics source/);
assert.throws(()=>verifyRepositoryMetricsTrustedSource(
  repoMetricsYml.replace('  publish:\n','  publish:\n    permissions:\n      contents: write\n')
),/unsafe Metrics source|scoped to publish/);
assert.throws(()=>verifyRepositoryMetricsTrustedSource(
  repoMetricsYml.replace('node "${GITHUB_WORKSPACE}/scripts/run-store-integrity.mjs" staged metrics "${GITHUB_WORKSPACE}/metrics-store"',
    'echo "skip staged audit"')
),/omitted staged Run Store integrity/);
// #1789 review 2026-10-17: the verifier must ENUMERATE triggers, jobs and
// per-job permissions. These fixtures are the ones a name-matching check could
// not have caught: an added trigger it never looked for, an added job, and a
// widened permission scope.
for(const [label,mutation] of [
  ['push trigger',yml=>yml.replace(/^  repository_dispatch:/m,'  push:\n  repository_dispatch:')],
  ['pull_request_target trigger',yml=>yml.replace(/^  repository_dispatch:/m,'  pull_request_target:\n  repository_dispatch:')],
  ['extra job',yml=>yml.replace(/^  publish:\s*$/m,'  quiet-writer:\n    runs-on: ubuntu-latest\n  publish:')],
  ['write permission on the collector',yml=>yml.replace(
    /^(  collect:[\s\S]*?)\n    steps:/m,'$1\n    permissions:\n      contents: write\n    steps:')],
  ['extra permission key on the publisher',yml=>yml.replace(
    '      contents: write\n','      contents: write\n      packages: write\n')],
  ['duplicate publisher permission block',yml=>yml.replace(
    /^(  publish:[\s\S]*?)    steps:/m,'$1    permissions:\n      contents: read\n    steps:')],
]){
  assert.throws(()=>verifyRepositoryMetricsTrustedSource(mutation(repoMetricsYml)),
    /attested-only|unsafe Metrics source|scoped to publish/,label+' must be rejected');
}
assert.throws(()=>verifyRepositoryMetricsTrustedSource(repoMetricsYml.replace(
  'run: node scripts/generate-repo-metrics.mjs','run: cargo test --workspace')),
  /consumer must not execute/);
// Positive counterexample: the real workflow still passes after the hardening.
assert.equal(verifyRepositoryMetricsTrustedSource(repoMetricsYml),true);

const A='acceptance-results',T='task-results',M='metrics',S='agent-store';
assert.deepEqual(RUN_STORE_REFS,[A,T,M,S]);
assert.equal(classifyRunStorePath(M,'raw/workflows/canary/2026-10-13/1-1.json'),'immutable');
assert.equal(classifyRunStorePath(M,'agent-metrics.json'),'projection');
const daily='repository/daily/2026/12/01/inventory-history-preview-v1.json';
assert.equal(classifyRunStorePath(M,daily),'immutable');
assert.throws(()=>validateRunStoreChange(M,'M',daily),/forbidden/);
assert.throws(()=>validateRunStoreChange(M,'D',daily),/forbidden/);
assert.throws(()=>validateRunStoreChange(M,'A','repository/daily/2026/12/01/other.json'),/forbidden/);
assert.equal(classifyRunStorePath(S,'roles/developer/dev-qwen-01/issues/1664/head.json'),'cas-pointer');
assert.equal(classifyRunStorePath(S,'workflows/issues/1664/states/00000001.json'),'immutable');
assert.equal(classifyRunStorePath(S,'workflows/issues/1664/results/33-1-'+'a'.repeat(64)+'.json'),'immutable');
assert.equal(classifyRunStorePath(S,'workflows/issues/1664/producer-results-v2/33-1-'+'a'.repeat(64)+'.json'),'immutable');
assert.throws(()=>classifyRunStorePath(S,'workflows/issues/1664/producer-results-v2/../secrets'),/unsafe/);
assert.equal(classifyRunStorePath(S,'roles/developer/dev-qwen-01/issues/1664/checkpoints/00000001.json'),'immutable');
assert.equal(classifyRunStorePath(S,'roles/developer/dev-qwen-01/issues/1664/runs/33-1.json'),'immutable');
assert.equal(classifyRunStorePath(S,'e2e-failures/'+'a'.repeat(64)+'/states/00000001.json'),'immutable');
assert.equal(classifyRunStorePath(S,'e2e-failures/'+'a'.repeat(64)+'/head.json'),'cas-pointer');
assert.equal(classifyRunStorePath(S,'e2e-failure-observations/501-1-'+'a'.repeat(64)+'.json'),'immutable');
assert.throws(()=>validateRunStoreChange(S,'M','e2e-failures/'+'a'.repeat(64)+'/states/00000001.json'),/forbidden/);
assert.equal(validateRunStoreChange(S,'M','e2e-failures/'+'a'.repeat(64)+'/head.json').kind,'cas-pointer');
assert.equal(classifyRunStorePath(S,'roles/developer/dev-qwen-01/issues/1664/.head-1.json'),'unclassified');
assert.throws(()=>classifyRunStorePath(M,'raw/workflows/../../secrets'),/unsafe/);
assert.throws(()=>classifyRunStorePath(M,'raw\\workflows\\secret'),/unsafe/);
assert.throws(()=>classifyRunStorePath('unknown','metrics.json'),/unclassified run store/);
assert.throws(()=>validateRunStoreChange(M,'M','raw/workflows/a.json'),/forbidden/);
assert.throws(()=>validateRunStoreChange(M,'D','agent-metrics.json'),/forbidden/);
assert.throws(()=>validateRunStoreChange(A,'A','unexpected.txt'),/forbidden/);
assert.throws(()=>validateRunStoreChange(S,'T','roles/developer/dev-qwen-01/issues/1664/head.json'),/forbidden/);
assert.equal(validateRunStoreChange(M,'M','metrics.json').kind,'projection');

const roots=[];
try {
  const r=makeRepo();roots.push(r);
  write(r,'README.md','baseline');const baseline=commit(r,'baseline (historical records not attested)');
  write(r,'runs/2026-10-13/100-1/SC-01.json','{"pass":true}\n');
  write(r,'indexes/by-sha/'+'a'.repeat(40)+'/SC-01.json','{}\n');
  assert.equal(auditStagedRunStore(r,A).checked_changes,0);
  run(r,'add','-A');
  assert.equal(auditStagedRunStore(r,A).checked_changes,2);
  const c1=commit(r,'append two records');
  write(r,'runs/2026-10-13/101-1/SC-02.json','{"pass":true}\n');
  const c2=commit(r,'append another');
  const valid=auditAnchoredRunStore(r,A,baseline,c2);
  assert.equal(valid.checked_commits,2);
  assert.equal(valid.checked_changes,3);
  assert.equal(valid.anchor_source,'caller-supplied');
  assert.equal(auditAnchoredRunStore(r,A,c2,c2).checked_commits,0);
  assert.throws(()=>auditAnchoredRunStore(r,A,c2,c1),/checkout HEAD|ancestor/);
  // An ordinary fast-forward is NOT immutable: rewriting a prior record
  // creates a new commit that remains descendant of the initial baseline.
  write(r,'runs/2026-10-13/100-1/SC-01.json','{"pass":false}\n');
  run(r,'add','-A');
  assert.throws(()=>auditStagedRunStore(r,A),/forbidden acceptance-results M/);
  const malicious=commit(r,'fast-forward overwrite old historical result');
  assert.throws(()=>auditAnchoredRunStore(r,A,baseline,malicious),/forbidden acceptance-results M/);
  // A narrower baseline is not an independent anchor: the auditor can prove
  // ancestry only from the supplied commit; deployment MUST control it.
  assert.throws(()=>auditAnchoredRunStore(r,A,'f'.repeat(40),malicious),/Git operation failed/);
  run(r,'reset','--hard',c1);
  write(r,'runs/2026-10-13/102-1/SC-03.json','{}\n');
  const replacement=commit(r,'replacement history');
  assert.throws(()=>auditAnchoredRunStore(r,A,c2,replacement),/not ancestor/);

  const rm=makeRepo();roots.push(rm);
  write(rm,'README.md','baseline');write(rm,'metrics.json','{}\n');
  const mb=commit(rm,'baseline');
  write(rm,'raw/workflows/agent-provider-smoke/2026-10-13/run.json','{}\n');
  const ma=commit(rm,'add immutable metrics');
  write(rm,'metrics.json','{"runs":1}\n');
  write(rm,'agent-metrics-light.svg','<svg/>\n');
  const mp=commit(rm,'update metrics projections');
  assert.equal(auditAnchoredRunStore(rm,M,mb,mp).checked_commits,2);
  write(rm,'raw/workflows/agent-provider-smoke/2026-10-13/run.json','{"rewritten":true}\n');
  run(rm,'add','-A');
  assert.throws(()=>auditStagedRunStore(rm,M),/forbidden metrics M/);
  run(rm,'reset','--hard',mp);
  fs.unlinkSync(path.join(rm,'raw/workflows/agent-provider-smoke/2026-10-13/run.json'));
  run(rm,'add','-A');
  assert.throws(()=>auditStagedRunStore(rm,M),/forbidden metrics D/);
  run(rm,'reset','--hard',mp);
  write(rm,'raw/other/test.json','not classified');
  run(rm,'add','-A');
  assert.throws(()=>auditStagedRunStore(rm,M),/forbidden metrics A/);
  run(rm,'reset','--hard',mp);
  // Rename is treated as remove+append; removing history is forbidden.
  run(rm,'mv','metrics.json','renamed.json');
  assert.throws(()=>auditStagedRunStore(rm,M),/forbidden metrics/);
  run(rm,'reset','--hard',mp);
  const symlink='raw/workflows/agent-provider-smoke/2026-10-13/symlink.json';
  fs.symlinkSync('/etc/passwd',path.join(rm,symlink));
  run(rm,'add','-A');
  assert.throws(()=>auditStagedRunStore(rm,M),/nonregular or untrusted Git blob mode/);
  const symlinkCommit=commit(rm,'malicious append a Git symlink as record');
  assert.throws(()=>auditAnchoredRunStore(rm,M,mp,symlinkCommit),/nonregular or untrusted Git blob mode/);
  run(rm,'reset','--hard',mp);
  const executable='raw/workflows/agent-provider-smoke/2026-10-13/script.json';
  write(rm,executable,'not executable JSON\n');
  fs.chmodSync(path.join(rm,executable),0o755);
  run(rm,'add','-A');
  assert.throws(()=>auditStagedRunStore(rm,M),/nonregular or untrusted Git blob mode/);
  run(rm,'reset','--hard',mp);
  write(rm,'raw/workflows/agent-provider-smoke/2026-10-13/malicious.json','fake');
  run(rm,'add','-A');
  const okAddition=auditStagedRunStore(rm,M);
  assert.equal(okAddition.checked_changes,1);
  run(rm,'reset','--hard',mp);

  const rs=makeRepo();roots.push(rs);
  write(rs,'README.md','migration-only baseline');const sb=commit(rs,'baseline');
  const cp='roles/developer/dev-qwen-01/issues/1664/';
  write(rs,cp+'checkpoints/00000001.json','{"ciphertext":"only"}\n');
  write(rs,cp+'runs/33-1.json','{}\n');
  write(rs,cp+'head.json','{"version":1}\n');
  const s1=commit(rs,'append encrypted checkpoint');
  write(rs,cp+'head.json','{"version":2}\n');
  write(rs,cp+'checkpoints/00000002.json','{"ciphertext":"only"}\n');
  const s2=commit(rs,'CAS move after new immutable record');
  assert.equal(auditAnchoredRunStore(rs,S,sb,s2).checked_changes,5);
  write(rs,cp+'checkpoints/00000001.json','{"changed":"forbidden"}\n');
  run(rs,'add','-A');
  assert.throws(()=>auditStagedRunStore(rs,S),/forbidden agent-store M/);
  run(rs,'reset','--hard',s2);
  write(rs,'workflows/issues/1664/head.json','{"version":1}\n');
  assert.equal(auditStagedRunStore(rs,S).checked_changes,0);
  run(rs,'add','-A');
  assert.equal(auditStagedRunStore(rs,S).checked_changes,1);
  // Even a permitted head mutation does not prove proper CAS authorization.
  assert.equal(auditAnchoredRunStore(rs,S,sb,s2).checked_commits,2);

  const rt=makeRepo();roots.push(rt);
  write(rt,'README.md','migration-only baseline');const tb=commit(rt,'baseline');
  write(rt,'sources/1664/source.json','{}\n');
  write(rt,'runs/1664/run.json','{}\n');
  const t1=commit(rt,'append sources');
  assert.equal(auditAnchoredRunStore(rt,T,tb,t1).checked_changes,2);
  fs.unlinkSync(path.join(rt,'sources/1664/source.json'));run(rt,'add','-A');
  assert.throws(()=>auditStagedRunStore(rt,T),/forbidden task-results D/);
  console.log('run-store Git ancestry/delta audit: append, projections, CAS, overwrite, deletion, reset, path injection fixtures passed');
} finally {
  for(const root of roots)fs.rmSync(root,{recursive:true,force:true});
}
