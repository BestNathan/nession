import assert from 'node:assert/strict';
import test from 'node:test';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {readCatalog} from '../../gates/lib/catalog.mjs';
import {selectImpact} from '../../gates/lib/impact.mjs';
import {selectQualityFamilies as choose} from './quality-scope.mjs';
const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'../..');

test('compatibility flags project Gate decisions and independent producer inputs',()=>{
  const heavy = paths => { const s=choose(paths); return [s.rust,s.web,s.native]; };
  for(const paths of [
    ['e2e/fixtures/agent-development/qwen-repair-source.md'],
    ['scripts/ci/seal-gitops-secret.mjs','scripts/ci/seal-gitops-secret.test.mjs'],
    ['scripts/new-checker.sh'], ['unknown/new-file'], ['docs/AGENTS.md'],
  ]) assert.deepEqual(heavy(paths),[false,false,false],JSON.stringify(paths));
  assert.deepEqual(heavy(['crates/nession-agent/src/lib.rs']),[true,false,true]);
  assert.deepEqual(heavy(['web/src/App.tsx']),[false,true,false]);
  assert.deepEqual(heavy(['skills/nession/SKILL.md']),[true,false,true]);
  assert.deepEqual(heavy(['crates/nession-protocol/src/contracts/v1.rs']),[true,true,true]);
  assert.deepEqual(heavy(['crates/nession-agent/src/lib.rs','web/src/App.tsx']),[true,true,true]);
  for(const paths of [[],null,['../invalid']]) assert.deepEqual(heavy(paths),[true,true,true]);
  assert.equal(choose(['.github/actions/install-regctl/action.yml']).workflow,true);
  assert.equal(choose(['docs/AGENTS.md']).instruction,true);
  assert.equal(choose(['scripts/evidence/providers/ci-actions.mjs']).tooling,true);
  assert.equal(choose(['crates/nession-agent/src/lib.rs']).ws_baseline,false);
  assert.equal(choose(['crates/nession-runtime/assets/ws-runtime-dashboards.json']).ws_baseline,true);
  assert.equal(choose(['.github/workflows/ci-quality.yml']).actionlint,true);
});

test('native macOS runtime family selects native-binary crates and their CI owners (#4584)',()=>{
  // Positive: the native runtime crates and the two workflows that own the
  // native job select native proof.
  for(const p of [
    'crates/nession-agent/src/session/process_discovery/macos.rs',
    'crates/nession-cli/src/commands/agent/start.rs',
    'crates/nession-server/src/main.rs',
    'crates/nession-common/src/config.rs',
    'crates/nession-runtime/src/lib.rs',
    'crates/nession-tmux/src/process.rs',
    'crates/nession-sandbox/src/lib.rs',
    'crates/nession-protocol/src/contracts/session/v1.rs',
    'crates/nession-erofs/src/lib.rs',
    'crates/nession-git/src/lib.rs',
    'crates/nession-github/src/lib.rs',
    'crates/nession-mcp/src/lib.rs',
    'crates/nession-claude-code/src/lib.rs',
    'crates/nession-coding-agent/src/lib.rs',
    'crates/nession-agy/src/lib.rs',
    'crates/nession-codex/src/lib.rs',
    'crates/nession-client/src/lib.rs',
    'Cargo.lock', '.cargo/config.toml',
    'scripts/native-macos-runtime-check.sh', 'scripts/lib/native-macos-runtime-driver.mjs',
    '.github/workflows/ci-quality.yml',
    '.github/workflows/release-production.yml',
  ])assert.equal(choose([p]).native,true,'expected native for '+p);
  // Negative: codegen-only, Web and docs do not select native proof.
  for(const p of [
    'crates/nession-protocol-codegen/src/main.rs',
    'crates/nession-persistence-probes/src/lib.rs',
    'web/src/product/terminal/index.tsx',
    'docs/architecture/agent-process-discovery.md',
  ])assert.equal(choose([p]).native,false,'expected no native for '+p);
});
test('Case Smoke selects before build, no-case PR skips runtime, main runs generic',()=>{
  const y=fs.readFileSync(path.join(root,'.github/workflows/acceptance-case-smoke.yml'),'utf8');
  const select=y.indexOf('- name: Select PR-linked Case-method proofs (trusted main policy)');
  assert.ok(select>0);
  for(const s of ['- uses: actions-rust-lang/setup-rust-toolchain@v1','- uses: actions/cache@v4','- name: Build runtime'])
    assert.ok(y.indexOf(s)>select,'expensive setup precedes selection: '+s);
  assert.ok(y.includes("if: steps.select.outputs.has_cases == 'true'"));
  assert.ok(y.includes("if: steps.select.outputs.needs_browser == 'true'"));
  assert.ok(y.includes('Select representative Case verifier classes'));
  assert.ok(y.includes('workflow_dispatch:'));
  assert.equal(y.includes('  schedule:'), false);
  assert.ok(y.includes('Not Required: no eligible source-aligned Cases'));
});

test('Web dist proof does not treat no-artifact as a failed attestation',()=>{
  const y=fs.readFileSync(path.join(root,'.github/workflows/ci-web-dist-reuse-proof.yml'),'utf8');
  assert.ok(y.includes('- name: Report authenticated Web dist Not Required'));
  assert.ok(y.includes("if: steps.producer.outputs.applicable == 'false'"));
  for(const title of [
    'Checkout attested main source SHA', 'Install Web preview dependencies',
    'Download exact producer artifact', 'Restore verified exact-SHA dist',
    'Verify restored runnable Web preview parity',
    'Report bounded producer-consumer evidence'
  ]) {
    assert.ok(y.includes('- name: '+title+"\n        if: steps.producer.outputs.applicable == 'true'"),
      'inapplicable Main push must not execute '+title);
  }
  assert.ok(y.includes("printf -- '- Exact source SHA: "));
});


test('Cargo manifest path dependencies remain inside positive Rust input boundary',()=>{
  const workspace=fs.readFileSync(path.join(root,'Cargo.toml'),'utf8');
  const members=workspace.match(/\bmembers\s*=\s*\[([\s\S]*?)\]/);
  assert.ok(members,'workspace member declaration');
  for(const [,member] of members[1].matchAll(/"([^"]+)"/g)){
    assert.ok(choose([member+'/Cargo.toml']).rust,'unregistered workspace member '+member);
    const manifest=fs.readFileSync(path.join(root,member,'Cargo.toml'),'utf8');
    for(const [,input] of manifest.matchAll(/\bpath\s*=\s*"([^"]+)"/g)){
      const resolved=path.relative(root,path.resolve(root,member,input)).split(path.sep).join('/');
      assert.ok(resolved && !resolved.startsWith('../'),'external manifest path '+input);
      // A local dependency directory is represented by its manifest; an
      // explicit source file is already a changed-path fact.
      const actual=resolved.endsWith('.rs')?resolved:resolved+'/Cargo.toml';
      assert.ok(choose([actual]).rust,'unregistered Cargo path dependency '+actual);
      // Every workspace manifest can affect Cargo resolution; native source closure
      // applies specifically to the crates compiled into the native binaries.
      if(choose([member+'/src/lib.rs']).native)
        assert.ok(choose([actual]).native,'unregistered native transitive input '+actual);
    }
  }
});

test('repository README is a real Rust CLI test input, not ordinary docs',()=>{
  assert.equal(choose(['README.md']).rust,true);
  assert.equal(choose(['docs/architecture/ordinary.md']).rust,false);
});

// A bounded guard for statically discoverable source inputs. Rust macros and
// manifest-relative literals can refer outside the workspace crate subtree.
// Arbitrary dynamic paths cannot be proven by this scanner: the external
// input registration rule and owner review still apply.
function sourceInputReferences(file,text){
  const crate=file.split('/').slice(0,2).join('/');
  const out=[];
  const append=(value,relativeTo,kind)=>{
    const target=path.posix.normalize(path.posix.join(relativeTo,value.replace(/^\/+/,'')));
    out.push({target,kind});
  };
  for(const m of text.matchAll(/\binclude(?:_str|_bytes)?!\s*\(\s*(?:r#*)?"([^"\n]+)"/g))
    append(m[1],path.posix.dirname(file),'include');
  for(const m of text.matchAll(/#\s*\[\s*path\s*=\s*"([^"\n]+)"/g))
    append(m[1],path.posix.dirname(file),'include');
  for(const m of text.matchAll(/\bconcat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*"([^"\n]+)"/g)){
    const embedded=/\binclude(?:_str|_bytes)?!\s*\(\s*$/.test(text.slice(0,m.index));
    append(m[1],crate,embedded?'include':'manifest-relative');
  }
  return out;
}
function unregisteredSourceInputs(file,text){
  return sourceInputReferences(file,text).filter(({target,kind})=>{
    // The WS baseline and the Git capability baseline explicitly write their
    // report to this ignored output directory; it is not a checked-in test
    // input. Keep the exception source-bound.
    if((file==='crates/nession-runtime/tests/ws_runtime_baseline.rs' ||
        file==='crates/nession-agent/tests/integration/git_telemetry.rs') &&
       target==='target' && kind==='manifest-relative')return false;
    if(target==='..' || target.startsWith('../'))return true;
    if(!choose([target]).rust)return true;
    // Native builds can consume embedded resources outside the crate tree.
    // Do not require Native for Rust-only runtime test reads (e.g. CLI README).
    return kind==='include' && choose([file]).native && !choose([target]).native;
  });
}
test('external literal source input guard detects unregistered paths',()=>{
  const file='crates/nession-cli/tests/integration/cli_contract.rs';
  assert.deepEqual(unregisteredSourceInputs(file,'read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"))'),[]);
  assert.deepEqual(unregisteredSourceInputs(file,'read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../new-area/settings.json"))'),[
    {target:'new-area/settings.json',kind:'manifest-relative'}
  ]);
  assert.deepEqual(unregisteredSourceInputs('crates/nession-agent/src/lib.rs','include_bytes!("../../../new-area/payload.bin")'),[
    {target:'new-area/payload.bin',kind:'include'}
  ]);
  assert.deepEqual(unregisteredSourceInputs('crates/nession-runtime/src/metrics.rs','include_str!("../assets/ws-runtime-dashboards.json")'),[]);
  // A registered Rust-only path is still insufficient for a native build input.
  assert.deepEqual(unregisteredSourceInputs('crates/nession-agent/src/lib.rs','include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"))'),[
    {target:'README.md',kind:'include'}
  ]);
  assert.deepEqual(unregisteredSourceInputs('crates/nession-agent/src/lib.rs','#[path = "../../../new-area/module.rs"] mod external;'),[
    {target:'new-area/module.rs',kind:'include'}
  ]);
});
test('tracked Rust sources register statically discoverable build and test inputs',()=>{
  const failures=[];
  function visit(dir){
    for(const ent of fs.readdirSync(path.join(root,dir),{withFileTypes:true})){
      const rel=dir+'/'+ent.name;
      if(ent.isDirectory()){
        if(ent.name!=='target' && ent.name!=='.git')visit(rel);
      } else if(ent.isFile() && rel.endsWith('.rs')){
        const content=fs.readFileSync(path.join(root,rel),'utf8');
        for(const input of unregisteredSourceInputs(rel,content))
          failures.push(rel+' -> '+input.target+' ('+input.kind+')');
      }
    }
  }
  visit('crates');
  assert.deepEqual(failures,[],'register the actual Rust/native source input boundary');
  // This guard must execute when Rust source changes, not only on Tooling diffs.
  for(const suite of ['quality-rust','quality-tooling']){
    const contents=fs.readFileSync(path.join(root,'gates/suites/'+suite+'.gates'),'utf8');
    assert.ok(contents.split('\n').includes('ci-pr-routing-selftest'),'missing '+suite+' source-input guard');
  }
});

test('product plugin inputs select package and native Gates without Web fan-out', () => {
  const declared = readCatalog(root).gates.filter(gate => gate.id.startsWith('agent-plugin-'));
  assert.equal(declared.length, 2);
  for (const file of ['plugins/product/nession/metadata.json', 'skills/nession/SKILL.md',
    'crates/nession-agy/skills/nession-agy/SKILL.md']) {
    assert.ok(selectImpact(declared, [file]).every(gate => gate.decision === 'required'));
    assert.equal(choose([file]).web, false);
  }
  assert.ok(selectImpact(declared, ['web/src/App.tsx']).every(gate => gate.decision !== 'required'));
});

test('native Linux Chrome selects directly consumed runtime and extension inputs', () => {
  const gates = readCatalog(root).gates.filter(gate => gate.id === 'chrome-native-linux');
  assert.equal(gates.length,1);
  for (const file of ['crates/nession-agent/src/main.rs', 'crates/nession-agent/src/extension.rs',
    'crates/nession-common/src/config.rs', 'crates/nession-chrome/src/manager.rs',
    'crates/nession-chrome-bridge/src/endpoint.rs', 'extensions/chrome/test/browser.test.mjs']) {
    assert.equal(selectImpact(gates,[file])[0].decision,'required',file);
  }
  assert.equal(selectImpact(gates,['docs/README.md'])[0].decision,'not_applicable');
  assert.equal(selectImpact(gates,['web/src/App.tsx'])[0].decision,'not_applicable');
});

test('migrated #5230 Gates select dependency-aware native, actionlint, analytics and WS obligations', () => {
  const catalog = readCatalog(root).gates;
  const byIds = ids => catalog.filter(gate => ids.includes(gate.id));
  const requiredIds = (ids, paths, opts) => selectImpact(byIds(ids), paths, opts)
    .filter(decision => decision.decision === 'required').map(decision => decision.id).sort();
  const nativeIds = ['native-macos-compile', 'native-macos-process-discovery', 'native-macos-process-stress', 'native-macos-runtime'];
  const migratedIds = [...nativeIds, 'workflow-actionlint', 'repository-analytics-grammar',
    'repository-analytics-verification', 'ws-runtime-baseline'];

  // Docs and pure Web avoid native, actionlint, analytics and WS baseline.
  assert.deepEqual(requiredIds(migratedIds, ['docs/README.md']), []);
  assert.deepEqual(requiredIds(migratedIds, ['web/src/App.tsx']), []);

  // CLI-only change selects compile + runtime, excluding agent process_discovery tests.
  assert.deepEqual(requiredIds(nativeIds, ['crates/nession-cli/src/main.rs']),
    ['native-macos-compile', 'native-macos-runtime']);

  // Process discovery change selects all 4 native Gates.
  assert.deepEqual(requiredIds(nativeIds, ['crates/nession-agent/src/session/process_discovery.rs']),
    nativeIds);

  // Runtime change selects WS baseline and native closure.
  assert.deepEqual(requiredIds(migratedIds, ['crates/nession-runtime/src/lib.rs']),
    [...nativeIds, 'ws-runtime-baseline'].sort());

  // Cargo lockfile/toolchain conservatively selects native + WS baseline.
  assert.deepEqual(requiredIds(migratedIds, ['Cargo.lock']),
    [...nativeIds, 'ws-runtime-baseline'].sort());

  // Workflow change selects workflow-actionlint without native/analytics/WS.
  assert.deepEqual(requiredIds(migratedIds, ['.github/workflows/ci-pages.yml']),
    ['workflow-actionlint']);

  // Analytics change selects both analytics Gates without native/WS/actionlint.
  assert.deepEqual(requiredIds(migratedIds, ['scripts/repository-analytics/semantic.mjs']),
    ['repository-analytics-grammar', 'repository-analytics-verification']);

  // Unverified diff (null) and empty integration fail closed to all migrated Gates.
  assert.deepEqual(requiredIds(migratedIds, null), [...migratedIds].sort());
  assert.deepEqual(requiredIds(migratedIds, [], {emptyIntegration: true}), [...migratedIds].sort());
  assert.deepEqual(requiredIds(migratedIds, [], {emptyIntegration: false}), []);
});
