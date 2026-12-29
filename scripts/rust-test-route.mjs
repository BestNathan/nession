#!/usr/bin/env node
// Canonical Rust test-route selection and contract (#4064).
//
// Invariant: the required PR Rust Quality route executes the unit tests of
// every test-bearing lib/bin target and every integration test target of the
// workspace. Coverage thresholds are coverage policy, never an execution
// selector.
//
// One owner chooses the route: this module turns the workspace metadata
// (`cargo metadata`) into cargo arguments, an inventory of the selected
// targets and the explicit exclusions. `scripts/filtered-test.sh --route`
// executes exactly that selection. `./gates/run rust-test-route-contract`
// proves the suite still contains the two test Gates and that the selection
// still covers every test-capable target; a narrow reintroduction (for example
// `--test integration` alone) and a removed Gate both fail the contract.
//
// Subcommands (used by scripts/filtered-test.sh and the Gate):
//   --cargo-args <unit|integration> [--manifest-path <path>] [--packages <csv>] [--targets <pkg:target,...>]
//   --cargo-invocations <unit|integration> [--manifest-path <path>] [--packages <csv>] [--targets <pkg:target,...>]
//   --inventory <unit|integration> [--manifest-path <path>] [--packages <csv>] [--targets <pkg:target,...>]
//   --validate
//   --selftest
import {spawnSync} from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {analyzeCargoStructuredReport, parseCargoStructuredReport} from './collect-repo-health.mjs';
import {loadCargoWorkspaceGraph, verifyWorkspaceGraphAcyclic} from '../gates/lib/scope-rust.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const SUITE_PATH = path.join(ROOT, 'gates/suites/quality-rust.gates');
const UNIT_GATE_PATH = path.join(ROOT, 'gates/checks/rust-test-unit.sh');
const INTEGRATION_GATE_PATH = path.join(ROOT, 'gates/checks/rust-test-integration.sh');
const FILTERED_TEST_PATH = path.join(ROOT, 'scripts/filtered-test.sh');
const COVERAGE_PATH = path.join(ROOT, 'scripts/check-coverage.sh');

export const INVENTORY_SCHEMA = 'nession.rust-test-route.v1';
export const REQUIRED_SUITE_GATES = [
  'rust-test-unit',
  'rust-test-integration',
  'rust-test-route-contract'
];

// An exclusion is a package-level, explicitly justified exception. Empty by
// construction: no workspace crate is currently exempt from the route.
export const PACKAGE_EXCLUSIONS = new Map([
  // 'crate-name' => 'why the crate cannot run in this route'
]);

// An excluded integration target is never silently dropped: the inventory
// names it and the reason. A target can only be excluded by its unique cargo
// target name, so a shared name that also matches another package is refused.
export const TARGET_EXCLUSIONS = new Map([
  [
    'nession-sandbox:linux_runtime',
    'requires bwrap, mkfs.erofs, erofsfuse, fusermount3, fuse-overlayfs and /dev/fuse; ' +
      'the native runtime proof runs in the provisioned Acceptance Case lane (e2e/acceptance/cases/2681)'
  ]
]);


class ContractError extends Error {}

function fail(message) {
  throw new ContractError(message);
}

function parseCsvList(raw, flagName) {
  if (typeof raw !== 'string') fail(`${flagName} requires a comma-separated value`);
  const items = raw.split(',').map(s => s.trim()).filter(Boolean);
  if (!items.length) fail(`${flagName} must not be empty`);
  return [...new Set(items)].sort();
}

function parseTargetList(raw) {
  const entries = parseCsvList(raw, '--targets');
  return entries.map(entry => {
    const sep = entry.indexOf(':');
    if (sep <= 0 || sep === entry.length - 1) {
      fail(`invalid --targets entry ${entry}; expected <package>:<target>`);
    }
    return {package: entry.slice(0, sep), target: entry.slice(sep + 1)};
  });
}

function parseFlags(argv) {
  const options = {
    mode: null,
    subcommand: null,
    manifestPath: null,
    packages: null,
    targets: null,
    validate: false,
    selftest: false
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === '--cargo-args' || arg === '--inventory' || arg === '--cargo-invocations') {
      options.subcommand = arg.slice(2);
      options.mode = argv[index + 1];
      index += 1;
    } else if (arg === '--manifest-path') {
      options.manifestPath = argv[index + 1];
      index += 1;
    } else if (arg === '--packages') {
      options.packages = parseCsvList(argv[index + 1], '--packages');
      index += 1;
    } else if (arg === '--targets') {
      options.targets = parseTargetList(argv[index + 1]);
      index += 1;
    } else if (arg === '--validate') {
      options.validate = true;
    } else if (arg === '--selftest') {
      options.selftest = true;
    } else {
      fail(`unknown argument ${arg}`);
    }
  }
  if (options.packages && options.targets) {
    fail('--packages and --targets are mutually exclusive');
  }
  if (options.subcommand) {
    if (options.mode !== 'unit' && options.mode !== 'integration') {
      fail(`--${options.subcommand} requires <unit|integration>`);
    }
    if (options.targets && options.mode !== 'integration') {
      fail('--targets is only supported for integration routes');
    }
  } else if (!options.validate && !options.selftest) {
    fail('usage: rust-test-route.mjs <--cargo-args|--cargo-invocations|--inventory> <unit|integration> | --validate | --selftest');
  }
  return options;
}

export function loadWorkspace(manifestPath = null) {
  const args = ['metadata', '--no-deps', '--format-version', '1'];
  if (manifestPath) args.push('--manifest-path', manifestPath);
  const result = spawnSync('cargo', args, {cwd: ROOT, encoding: 'utf8'});
  if (result.error) fail(`cannot run cargo metadata: ${result.error.message}`);
  if (result.status !== 0) {
    fail(`cargo metadata failed (exit ${result.status}): ${(result.stderr || '').trim()}`);
  }
  let metadata;
  try {
    metadata = JSON.parse(result.stdout);
  } catch (error) {
    fail(`cargo metadata is not JSON: ${error.message}`);
  }
  const members = new Set(metadata.workspace_members);
  const packages = metadata.packages
    .filter(pkg => members.has(pkg.id))
    .map(pkg => {
      const manifestDir = path.dirname(pkg.manifest_path);
      return {
        name: pkg.name,
        manifestDir,
        targets: pkg.targets.map(target => ({
          name: target.name,
          kind: target.kind,
          test: target.test !== false,
          srcPath: target.src_path,
          relSrcPath: path.relative(manifestDir, target.src_path).replaceAll('\\', '/')
        }))
      };
    })
    .sort((left, right) => left.name.localeCompare(right.name));
  if (!packages.length) fail('cargo metadata reported no workspace members');
  return {packages};
}

function kindOf(target) {
  return target.kind.join(',');
}

function targetKey(target) {
  return `${target.package}\u0000${target.target}\u0000${target.kind}`;
}

export function allTestTargets(workspace, mode) {
  const wanted = mode === 'unit'
    ? target => target.kind.includes('lib') || target.kind.includes('proc-macro') ||
        target.kind.includes('bin')
    : target => target.kind.includes('test');
  const targets = [];
  for (const pkg of workspace.packages) {
    for (const target of pkg.targets) {
      if (!target.test || !wanted(target)) continue;
      targets.push({
        package: pkg.name,
        target: target.name,
        kind: kindOf(target),
        ...(target.relSrcPath ? {src_path: target.relSrcPath} : {})
      });
    }
  }
  return targets.sort((left, right) => targetKey(left).localeCompare(targetKey(right)));
}

function excludedPackages() {
  return new Set(PACKAGE_EXCLUSIONS.keys());
}

function excludedTargets() {
  return new Set(TARGET_EXCLUSIONS.keys());
}

function targetId(target) {
  return `${target.package}:${target.target}`;
}

// The route's expected coverage: every test-capable target that is not an
// explicitly justified exception. When `scope` specifies `packages` or
// `targets`, narrows expected targets strictly to that verified scope.
export function expectedTargets(workspace, mode, scope = null) {
  const packages = excludedPackages();
  const targets = excludedTargets();
  const all = allTestTargets(workspace, mode).filter(target =>
    !packages.has(target.package) && !targets.has(targetId(target)));
  if (!scope || (!scope.packages && !scope.targets)) return all;
  if (scope.targets) {
    const wanted = new Set(scope.targets.map(t => `${t.package}:${t.target}`));
    const known = new Set(all.map(targetId));
    const missing = [...wanted].filter(id => !known.has(id));
    if (missing.length) {
      fail(`scoped target(s) not found or excluded: ${missing.join(', ')}`);
    }
    return all.filter(target => wanted.has(targetId(target)));
  }
  const wantedPkgs = new Set(scope.packages);
  const wsNames = new Set(workspace.packages.map(p => p.name));
  const unknownPkgs = [...wantedPkgs].filter(p => !wsNames.has(p));
  if (unknownPkgs.length) {
    fail(`scoped package(s) not in workspace: ${unknownPkgs.join(', ')}`);
  }
  return all.filter(target => wantedPkgs.has(target.package));
}

export function routeArgs(workspace, mode, scope = null) {
  if (!scope || (!scope.packages && !scope.targets)) {
    if (mode === 'unit') {
      const args = ['--lib', '--bins'];
      for (const pkg of PACKAGE_EXCLUSIONS.keys()) args.push('--exclude', pkg);
      return args;
    }
    const names = [...new Set(expectedTargets(workspace, mode).map(target => target.target))].sort();
    if (!names.length) fail('the workspace has no integration test targets; refusing an empty route');
    const args = [];
    for (const name of names) args.push('--test', name);
    for (const pkg of PACKAGE_EXCLUSIONS.keys()) args.push('--exclude', pkg);
    return args;
  }

  const expected = expectedTargets(workspace, mode, scope);
  if (!expected.length) fail('the scoped selection has no runnable test targets; refusing an empty route');
  if (mode === 'unit') {
    const pkgs = [...new Set(expected.map(t => t.package))].sort();
    const args = [];
    for (const pkg of pkgs) args.push('-p', pkg);
    args.push('--lib', '--bins');
    return args;
  }
  const names = [...new Set(expected.map(t => t.target))].sort();
  const pkgs = [...new Set(expected.map(t => t.package))].sort();
  const args = [];
  for (const pkg of pkgs) args.push('-p', pkg);
  for (const name of names) args.push('--test', name);
  return args;
}

// Return one or more exact `cargo test` argument vectors. Full mode always
// returns a single `--workspace` invocation (#4064); scoped integration mode
// groups by package when exclusions or target-level selection prevent a single
// multi-`-p` `--test` invocation.
export function routeInvocations(workspace, mode, scope = null) {
  if (!scope || (!scope.packages && !scope.targets)) {
    return [['--workspace', ...routeArgs(workspace, mode)]];
  }
  const expected = expectedTargets(workspace, mode, scope);
  if (!expected.length) fail('the scoped selection has no runnable test targets; refusing an empty route');
  if (mode === 'unit') {
    const pkgs = [...new Set(expected.map(t => t.package))].sort();
    return [[...pkgs.flatMap(pkg => ['-p', pkg]), '--lib', '--bins']];
  }
  if (scope.targets) {
    const byPkg = new Map();
    for (const t of expected) {
      const list = byPkg.get(t.package) ?? [];
      list.push(t.target);
      byPkg.set(t.package, list);
    }
    return [...byPkg.keys()].sort().map(pkg => [
      '-p', pkg,
      ...[...new Set(byPkg.get(pkg))].sort().flatMap(name => ['--test', name]),
    ]);
  }
  // Scoped integration by packages: packages without excluded targets can run
  // together with `--tests`; packages with excluded targets run with explicit `--test`.
  const declared = excludedTargets();
  const cleanPkgs = [];
  const partialInvocations = [];
  const pkgs = [...new Set(expected.map(t => t.package))].sort();
  const allInt = allTestTargets(workspace, 'integration');
  for (const pkg of pkgs) {
    const hasExcluded = allInt.some(t => t.package === pkg && declared.has(targetId(t)));
    if (hasExcluded) {
      const names = [...new Set(expected.filter(t => t.package === pkg).map(t => t.target))].sort();
      partialInvocations.push(['-p', pkg, ...names.flatMap(name => ['--test', name])]);
    } else {
      cleanPkgs.push(pkg);
    }
  }
  const invocations = [];
  if (cleanPkgs.length) {
    invocations.push([...cleanPkgs.flatMap(pkg => ['-p', pkg]), '--tests']);
  }
  invocations.push(...partialInvocations);
  return invocations;
}

// The targets cargo actually selects from the emitted arguments. This is the
// seam the validator compares against the full metadata set, so a hardcoded or
// narrowed argument list cannot hide behind a correct-looking inventory.
export function selectedTargets(workspace, mode, args) {
  const included = new Set();
  const excluded = new Set();
  const libNames = new Set();
  const binNames = new Set();
  const testNames = new Set();
  let allLibs = false;
  let allBins = false;
  let allTests = false;
  for (let index = 0; index < args.length; index += 1) {
    const arg = args[index];
    if (arg === '--workspace') continue;
    else if (arg === '-p' || arg === '--package') included.add(args[++index]);
    else if (arg === '--lib') allLibs = true;
    else if (arg === '--bins') allBins = true;
    else if (arg === '--tests') allTests = true;
    else if (arg === '--exclude') excluded.add(args[++index]);
    else if (arg === '--test') testNames.add(args[++index]);
    else fail(`unsupported route argument ${arg}`);
  }
  const declared = excludedTargets();
  return allTestTargets(workspace, mode).filter(target => {
    if (included.size && !included.has(target.package)) return false;
    if (excluded.has(target.package) || declared.has(targetId(target))) return false;
    if (mode === 'integration') return allTests || testNames.has(target.target);
    if (target.kind.includes('lib') || target.kind.includes('proc-macro')) {
      return allLibs || libNames.has(target.target);
    }
    if (target.kind.includes('bin')) return allBins || binNames.has(target.target);
    return false;
  });
}

export function selectedTargetsFromInvocations(workspace, mode, invocations) {
  const seen = new Set();
  const result = [];
  for (const args of invocations) {
    for (const target of selectedTargets(workspace, mode, args)) {
      const key = targetKey(target);
      if (!seen.has(key)) {
        seen.add(key);
        result.push(target);
      }
    }
  }
  return result.sort((left, right) => targetKey(left).localeCompare(targetKey(right)));
}

export function coverageTestSkips(scriptText) {
  const skips = [];
  const pattern = /--skip\s+([^\s"']+)/g;
  let match;
  while ((match = pattern.exec(scriptText)) !== null) skips.push(match[1]);
  if (scriptText.includes('SKIP_FLAGS') && !skips.length) {
    fail('scripts/check-coverage.sh declares SKIP_FLAGS without a parseable --skip contract');
  }
  return [...new Set(skips)].sort();
}

export function buildInventory(workspace, mode, args, skips, scope = null) {
  const isScoped = Boolean(scope && (scope.packages || scope.targets));
  const selected = Array.isArray(args[0])
    ? selectedTargetsFromInvocations(workspace, mode, args)
    : selectedTargets(workspace, mode, args);
  return {
    schema: INVENTORY_SCHEMA,
    mode,
    execution_scope: isScoped ? 'scoped' : 'full',
    cargo_args: Array.isArray(args[0]) ? args.flat() : args,
    ...(isScoped ? { scope_filter: { packages: scope.packages ?? null, targets: scope.targets ?? null } } : {}),
    packages: isScoped ? [...new Set(selected.map(t => t.package))].sort() : workspace.packages.map(pkg => pkg.name),
    target_count: selected.length,
    targets: selected,
    package_exclusions: [...PACKAGE_EXCLUSIONS].map(([pkg, reason]) => ({package: pkg, reason})),
    target_exclusions: [...TARGET_EXCLUSIONS]
      .filter(([key]) => allTestTargets(workspace, 'unit')
        .concat(allTestTargets(workspace, 'integration'))
        .some(entry => targetId(entry) === key))
      .map(([key, reason]) => {
        const [pkg, target] = key.split(':');
        return {package: pkg, target, reason};
      }),
    coverage_test_skips: skips.map(test => ({owner: 'scripts/check-coverage.sh', test}))
  };
}

export function parseSuite(suiteText) {
  return suiteText
    .split('\n')
    .map(line => line.replace(/#.*/, '').trim())
    .filter(Boolean);
}

export function validateSuite(suiteIds, required = REQUIRED_SUITE_GATES) {
  const present = new Set(suiteIds);
  const missing = required.filter(id => !present.has(id));
  if (missing.length) {
    fail(`gates/suites/quality-rust.gates omits required Rust test route Gate(s): ${missing.join(', ')}`);
  }
}

export function validateInventory(expected, inventory, label) {
  if (inventory.schema !== INVENTORY_SCHEMA) {
    fail(`${label}: unexpected inventory schema ${inventory.schema}`);
  }
  const got = new Set(inventory.targets.map(targetKey));
  const want = new Set(expected.map(targetKey));
  const missing = [...want].filter(key => !got.has(key));
  const extra = [...got].filter(key => !want.has(key));
  if (missing.length) {
    fail(`${label}: the route omits ${missing.length} test-capable target(s): ${missing.map(k => k.split('\u0000').join(':')).join(', ')}`);
  }
  if (extra.length) {
    fail(`${label}: the route selects ${extra.length} target(s) that are not test-capable: ${extra.map(k => k.split('\u0000').join(':')).join(', ')}`);
  }
}

export function validateExclusions(workspace, options = {}) {
  const packageExclusions = options.packageExclusions ?? PACKAGE_EXCLUSIONS;
  const targetExclusions = options.targetExclusions ?? TARGET_EXCLUSIONS;
  const knownPackages = new Set(workspace.packages.map(pkg => pkg.name));
  for (const [pkg, reason] of packageExclusions) {
    if (!knownPackages.has(pkg)) fail(`stale package exclusion ${pkg}: no such workspace member`);
    if (!reason || !String(reason).trim()) fail(`package exclusion ${pkg} has no justification`);
  }
  const unit = allTestTargets(workspace, 'unit');
  const integration = allTestTargets(workspace, 'integration');
  const known = new Map(unit.concat(integration).map(target => [targetId(target), target]));
  for (const [key, reason] of targetExclusions) {
    const target = known.get(key);
    if (!target) fail(`stale target exclusion ${key}: no such test-capable target`);
    if (!reason || !String(reason).trim()) fail(`target exclusion ${key} has no justification`);
    if (!target.kind.includes('test')) {
      fail(`target exclusion ${key} is not an integration target; unit targets must stay in the route`);
    }
    const ambiguous = integration.filter(entry =>
      entry.target === target.target && targetId(entry) !== key);
    if (ambiguous.length) {
      fail(`target exclusion ${key} shares its cargo target name with ${ambiguous.map(targetId).join(', ')}; ` +
        'a name-level exclusion cannot isolate it');
    }
  }
}

function validateGateScripts() {
  const unit = fs.readFileSync(UNIT_GATE_PATH, 'utf8');
  const integration = fs.readFileSync(INTEGRATION_GATE_PATH, 'utf8');
  const filtered = fs.readFileSync(FILTERED_TEST_PATH, 'utf8');
  if (!unit.includes('--route unit')) {
    fail('gates/checks/rust-test-unit.sh no longer executes the canonical `--route unit` selection');
  }
  if (!integration.includes('--route integration')) {
    fail('gates/checks/rust-test-integration.sh no longer executes the canonical `--route integration` selection');
  }
  if (!filtered.includes('--route')) {
    fail('scripts/filtered-test.sh no longer owns the `--route` selection entrypoint');
  }
}

function validateAcyclicWorkspace() {
  const graph = loadCargoWorkspaceGraph(ROOT);
  const result = verifyWorkspaceGraphAcyclic(graph.packages);
  if (!result.acyclic) {
    const sample = result.cycles.slice(0, 5).map(c => c.join(' -> ')).join('; ');
    fail(`workspace dependency/dev-dependency graph contains cycle(s): ${sample}`);
  }
}

function validateContract() {
  const workspace = loadWorkspace();
  const suite = parseSuite(fs.readFileSync(SUITE_PATH, 'utf8'));
  validateSuite(suite);
  validateGateScripts();
  const skips = coverageTestSkips(fs.readFileSync(COVERAGE_PATH, 'utf8'));
  validateExclusions(workspace);
  validateAcyclicWorkspace();
  for (const mode of ['unit', 'integration']) {
    const args = routeArgs(workspace, mode);
    const inventory = buildInventory(workspace, mode, args, skips);
    validateInventory(expectedTargets(workspace, mode), inventory, `${mode} route`);
  }
  console.log(`✓ rust test route contract: ${workspace.packages.length} packages, ` +
    `${allTestTargets(workspace, 'unit').length} unit target(s), ` +
    `${allTestTargets(workspace, 'integration').length} integration target(s), ` +
    `${skips.length} declared coverage test skip(s), acyclic workspace graph`);
}

function expectRejected(label, action) {
  try {
    action();
  } catch (error) {
    if (error instanceof ContractError) {
      console.log(`  ✓ rejects ${label}: ${error.message.split('\n')[0]}`);
      return;
    }
    throw error;
  }
  fail(`selftest: ${label} was accepted but must be rejected`);
}

function run(command, args, options) {
  return spawnSync(command, args, {encoding: 'utf8', ...options});
}

function writeFixture(root) {
  const crate = path.join(root, 'omitted-crate');
  fs.mkdirSync(path.join(crate, 'src'), {recursive: true});
  fs.mkdirSync(path.join(crate, 'tests'), {recursive: true});
  fs.writeFileSync(path.join(root, 'Cargo.toml'),
    '[workspace]\nmembers = ["omitted-crate"]\nresolver = "2"\n');
  fs.writeFileSync(path.join(crate, 'Cargo.toml'),
    '[package]\nname = "omitted-crate"\nversion = "0.1.0"\nedition = "2021"\n');
  fs.writeFileSync(path.join(crate, 'src/lib.rs'), 'pub fn healthy() {}\n');
  // A bin target makes the `--bins` half of the unit route observable, so a
  // route narrowed to `--lib` is rejected by the same contract.
  fs.writeFileSync(path.join(crate, 'src/main.rs'), 'fn main() {}\n');
  fs.writeFileSync(path.join(crate, 'tests/custom_target.rs'),
    '#[test]\nfn route_fixture() {\n' +
    '    if std::env::var_os("NSESSION_ROUTE_FIXTURE_FAIL").is_some() {\n' +
    '        panic!("controlled failing test in a crate outside the coverage thresholds");\n' +
    '    }\n' +
    '    if std::env::var_os("NSESSION_ROUTE_FIXTURE_NESTED").is_some() {\n' +
    '        let status = std::process::Command::new(std::env::current_exe().unwrap())\n' +
    '            .args(["--ignored", "--exact", "nested_probe_child", "--nocapture"])\n' +
    '            .status()\n' +
    '            .expect("spawn nested probe");\n' +
    '        assert!(status.success());\n' +
    '    }\n' +
    '}\n' +
    '#[test]\n#[ignore = "spawned by nested fixture"]\nfn nested_probe_child() {}\n');
}

function selftest() {
  const suite = parseSuite(fs.readFileSync(SUITE_PATH, 'utf8'));
  expectRejected('a suite without rust-test-unit',
    () => validateSuite(suite.filter(id => id !== 'rust-test-unit')));
  expectRejected('a suite without rust-test-integration',
    () => validateSuite(suite.filter(id => id !== 'rust-test-integration')));

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-rust-route-selftest.'));
  try {
    writeFixture(tmp);
    const manifestPath = path.join(tmp, 'Cargo.toml');
    const fixture = loadWorkspace(manifestPath);

    const unitArgs = routeArgs(fixture, 'unit');
    validateInventory(expectedTargets(fixture, 'unit'),
      buildInventory(fixture, 'unit', unitArgs, []), 'fixture unit route');
    expectRejected('a unit route without --bins', () => {
      const narrowed = unitArgs.filter(arg => arg !== '--bins');
      validateInventory(expectedTargets(fixture, 'unit'),
        buildInventory(fixture, 'unit', narrowed, []), 'fixture unit route');
    });
    expectRejected('an integration route narrowed to `--test integration`', () => {
      validateInventory(allTestTargets(fixture, 'integration'),
        buildInventory(fixture, 'integration', ['--test', 'integration'], []), 'fixture integration route');
    });
    expectRejected('an exclusion without a justification', () => {
      validateExclusions(fixture, {packageExclusions: new Map([['omitted-crate', '']])});
    });
    expectRejected('a target exclusion without a justification', () => {
      validateExclusions(fixture, {
        targetExclusions: new Map([['omitted-crate:custom_target', '']])
      });
    });
    expectRejected('a stale target exclusion', () => {
      validateExclusions(fixture, {
        targetExclusions: new Map([['omitted-crate:missing_target', 'stale']])
      });
    });

    const inventory = run(process.execPath,
      [fileURLToPath(import.meta.url), '--inventory', 'integration', '--manifest-path', manifestPath],
      {cwd: ROOT});
    if (inventory.status !== 0) fail(`fixture inventory failed: ${inventory.stderr}`);
    const parsed = JSON.parse(inventory.stdout);
    const coversFixture = parsed.targets.some(target =>
      target.package === 'omitted-crate' && target.target === 'custom_target');
    if (!coversFixture) fail('the fixture inventory does not list the controlled integration target');

    const route = path.join(ROOT, 'scripts/filtered-test.sh');
    const failing = run('bash', [route, '--route', 'integration', '--manifest-path', manifestPath],
      {cwd: ROOT, env: {...process.env, NSESSION_ROUTE_FIXTURE_FAIL: '1'}});
    const failingOutput = `${failing.stdout}\n${failing.stderr}`;
    if (failing.status === 0) fail('a failing test in the fixture crate did not fail the canonical route');
    if (!failingOutput.includes('route_fixture') || !failingOutput.includes('FAILED')) {
      fail(`the failing fixture run did not report the failing target:\n${failingOutput}`);
    }
    console.log('  ✓ a failing test in a crate outside the coverage thresholds fails the canonical route');

    const passing = run('bash', [route, '--route', 'integration', '--manifest-path', manifestPath],
      {cwd: ROOT, env: Object.fromEntries(Object.entries(process.env)
        .filter(([key]) => key !== 'NSESSION_ROUTE_FIXTURE_FAIL' && key !== 'NSESSION_ROUTE_FIXTURE_NESTED'))});
    const passingOutput = `${passing.stdout}\n${passing.stderr}`;
    if (passing.status !== 0) fail(`the positive fixture run failed:\n${passingOutput}`);
    if (!passingOutput.includes('route_fixture')) {
      fail(`the positive fixture run did not execute the target:\n${passingOutput}`);
    }
    console.log('  ✓ the same fixture crate passes when its test passes');

    // Structured per-target report proof (#5357 SC-01): real single-invocation
    // execution captures exact counts and rejects nested filtered child output.
    const cleanEnv = Object.fromEntries(Object.entries(process.env)
      .filter(([key]) => !key.startsWith('NSESSION_ROUTE_FIXTURE_')));
    const okReportDir = path.join(tmp, 'report-ok');
    const okInvPath = path.join(tmp, 'inv-ok.json');
    const okRun = run('bash', [route, '--route', 'integration', '--manifest-path', manifestPath],
      {cwd: ROOT, env: {...cleanEnv, NSESSION_RUST_TEST_REPORT_DIR: okReportDir, NSESSION_RUST_TEST_INVENTORY: okInvPath}});
    if (okRun.status !== 0) fail(`structured report positive run failed: ${okRun.stderr}`);
    const okParsed = parseCargoStructuredReport(okReportDir, JSON.parse(fs.readFileSync(okInvPath, 'utf8')), okRun.status);
    if (okParsed.value.passed !== 1 || okParsed.value.failed !== 0 || okParsed.value.skipped !== 1) {
      fail(`unexpected structured report counts: ${JSON.stringify(okParsed.value)}`);
    }
    console.log('  ✓ structured per-target report captures exact passed/ignored counts in one invocation');

    const nestedReportDir = path.join(tmp, 'report-nested');
    const nestedInvPath = path.join(tmp, 'inv-nested.json');
    const nestedRun = run('bash', [route, '--route', 'integration', '--manifest-path', manifestPath],
      {cwd: ROOT, env: {...cleanEnv, NSESSION_ROUTE_FIXTURE_NESTED: '1',
        NSESSION_RUST_TEST_REPORT_DIR: nestedReportDir, NSESSION_RUST_TEST_INVENTORY: nestedInvPath}});
    if (nestedRun.status !== 0) fail(`nested probe fixture unexpectedly failed cargo: ${nestedRun.stderr}`);
    const nestedAnalysis = analyzeCargoStructuredReport(
      nestedReportDir, JSON.parse(fs.readFileSync(nestedInvPath, 'utf8')), nestedRun.status);
    if (nestedAnalysis.ok || nestedAnalysis.diagnostic.reason !== 'ambiguous_target_summary' ||
        !nestedAnalysis.diagnostic.ambiguous_targets.includes('omitted-crate:test:custom_target') ||
        !nestedAnalysis.diagnostic.filtered_targets.includes('omitted-crate:test:custom_target')) {
      fail(`nested child libtest summary was not rejected with target identity: ${JSON.stringify(nestedAnalysis.diagnostic)}`);
    }
    console.log('  ✓ nested filtered child libtest summary is rejected with exact offending target identity');

    // Scoped route contract proof (#5777 SC-03): scoped package/target routes
    // must match their declared selection exactly, rejecting omitted targets.
    const scopedScope = { targets: [{ package: 'omitted-crate', target: 'custom_target' }] };
    const scopedInv = buildInventory(fixture, 'integration',
      routeInvocations(fixture, 'integration', scopedScope), [], scopedScope);
    if (scopedInv.execution_scope !== 'scoped') fail('scoped inventory did not mark execution_scope=scoped');
    validateInventory(expectedTargets(fixture, 'integration', scopedScope), scopedInv, 'fixture scoped target route');
    expectRejected('a scoped integration route omitting a selected target', () => {
      validateInventory(
        expectedTargets(fixture, 'integration', scopedScope),
        { ...scopedInv, target_count: 0, targets: [] },
        'fixture omitted scoped target',
      );
    });
    expectRejected('a scoped route naming an unknown package', () => {
      expectedTargets(fixture, 'unit', { packages: ['nonexistent-crate'] });
    });
    const scopedUnit = routeInvocations(fixture, 'unit', { packages: ['omitted-crate'] });
    if (scopedUnit.length !== 1 || scopedUnit[0].includes('--workspace') || !scopedUnit[0].includes('-p')) {
      fail(`unexpected scoped unit invocation: ${JSON.stringify(scopedUnit)}`);
    }
    console.log('  ✓ scoped package/target route contract validates exact equality and rejects omissions');

    expectRejected('a cyclic workspace dev-dependency graph', () => {
      const check = verifyWorkspaceGraphAcyclic([
        { name: 'crate-a', normDeps: [], devDeps: ['crate-b'] },
        { name: 'crate-b', normDeps: [], devDeps: ['crate-a'] },
      ]);
      if (!check.acyclic) {
        fail(`workspace dependency/dev-dependency graph contains cycle(s): ${check.cycles[0].join(' -> ')}`);
      }
    });
  } finally {
    fs.rmSync(tmp, {recursive: true, force: true});
  }
  console.log('✓ rust test route selftest passed');
}

function main() {
  try {
    const options = parseFlags(process.argv.slice(2));
    const scope = (options.packages || options.targets)
      ? { packages: options.packages, targets: options.targets }
      : null;
    if (options.subcommand === 'cargo-args') {
      const workspace = loadWorkspace(options.manifestPath);
      for (const arg of routeArgs(workspace, options.mode, scope)) console.log(arg);
    } else if (options.subcommand === 'cargo-invocations') {
      const workspace = loadWorkspace(options.manifestPath);
      console.log(JSON.stringify(routeInvocations(workspace, options.mode, scope)));
    } else if (options.subcommand === 'inventory') {
      const workspace = loadWorkspace(options.manifestPath);
      const skips = options.manifestPath
        ? []
        : coverageTestSkips(fs.readFileSync(COVERAGE_PATH, 'utf8'));
      console.log(JSON.stringify(
        buildInventory(workspace, options.mode, routeInvocations(workspace, options.mode, scope), skips, scope)));
    } else {
      if (options.validate) validateContract();
      if (options.selftest) selftest();
    }
  } catch (error) {
    if (error instanceof ContractError) {
      console.error(`[ERROR] rust-test-route: ${error.message}`);
      process.exit(1);
    }
    console.error(`[ERROR] rust-test-route: ${error.stack || error.message}`);
    process.exit(2);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
