// Rust workspace dependency-closure and target-precision scoper (#5777 M3).
//
// Invariants:
// - Normal/build reverse deps are transitive; `dev-dependencies` reverse deps
//   are strictly 1-hop so a dev cycle cannot blow up blast radius.
// - When any `crates/*/Cargo.toml` changes and `base` is provided, unions the
//   base and head dependency graphs so a PR cannot narrow its own checks.
// - Edits strictly under `crates/<P>/tests/<target>.rs` (or `tests/<target>/**`
//   belonging to `tests/<target>/main.rs`) route `rust-test-unit` to
//   `scoped_empty` and `rust-test-integration` to `-p P --test <target>`.
// - Non-crate embedded assets use one explicit map; unmapped assets and global
//   build/config/runner inputs fail closed to `mode: "full"`.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { matchesPattern } from './catalog.mjs';
import { repositoryGit } from './impact.mjs';

// Read TARGET_EXCLUSIONS keys from `scripts/rust-test-route.mjs` without
// importing its full transitive dependency graph at module load time.
// `scripts/rust-test-route.mjs` remains the single canonical owner.
export function loadTargetExclusions(sourceRoot) {
  const routePath = path.join(sourceRoot, 'scripts/rust-test-route.mjs');
  if (!fs.existsSync(routePath)) return new Set();
  const text = fs.readFileSync(routePath, 'utf8');
  const start = text.indexOf('export const TARGET_EXCLUSIONS = new Map([');
  if (start < 0) return new Set();
  const end = text.indexOf(']);', start);
  if (end < 0) return new Set();
  const keys = new Set();
  for (const m of text.slice(start, end).matchAll(/\[\s*'([^']+:[A-Za-z0-9_]+)'/g)) {
    keys.add(m[1]);
  }
  return keys;
}

export const RUST_GLOBAL_FULL_PATTERNS = Object.freeze([
  'Cargo.toml',
  'Cargo.lock',
  'rust-toolchain',
  'rust-toolchain.toml',
  '.cargo/**',
  '**/clippy.toml',
  '**/.clippy.toml',
  'scripts/rustc-wrapper.sh',
  'scripts/filtered-test.sh',
  'scripts/rust-test-route.mjs',
  'scripts/rust-test-target-runner.sh',
  'scripts/test-runtime.sh',
  'scripts/tmux-run-socket.sh',
  'scripts/check-coverage.sh',
  'scripts/repository-health-gate.sh',
  'scripts/collect-repo-health.mjs',
  'scripts/repository-health-applicability.mjs',
  'gates/lib/scope-rust.mjs',
  'gates/checks/rust-clippy.sh',
  'gates/checks/rust-test-unit.sh',
  'gates/checks/rust-test-integration.sh',
  'gates/checks/rust-coverage.sh',
]);

// Audited against `include_str!` / `include_bytes!` / `CARGO_MANIFEST_DIR` reads
// in `crates/`. Any non-crate Rust input outside this table fails closed to full.
export const RUST_ASSET_CRATE_MAP = Object.freeze([
  { pattern: 'skills/nession/**', crates: ['nession-mcp'] },
  { pattern: 'plugins/product/nession/metadata.json', crates: ['nession-cli'] },
  { pattern: 'README.md', crates: ['nession-cli'] },
  { pattern: 'scripts/install.sh', crates: ['nession-cli'] },
  { pattern: 'deploy/entrypoint-agent.sh', crates: ['nession-agent'] },
]);

const RUST_NON_GLOBAL_WATCH_PATTERNS = Object.freeze([
  'crates/**',
  ...RUST_ASSET_CRATE_MAP.map(entry => entry.pattern),
]);

function toPosix(rel) {
  return rel.split(path.sep).join('/');
}

export function readCoverageThresholdCrates(sourceRoot) {
  const scriptPath = path.join(sourceRoot, 'scripts/check-coverage.sh');
  if (!fs.existsSync(scriptPath)) return [];
  const text = fs.readFileSync(scriptPath, 'utf8');
  const crates = [];
  for (const match of text.matchAll(/\["([^"]+)"\]=(\d+)/g)) {
    crates.push(match[1]);
  }
  return [...new Set(crates)].sort();
}

export function loadCargoWorkspaceGraph(sourceRoot) {
  const result = spawnSync('cargo', ['metadata', '--no-deps', '--format-version', '1'], {
    cwd: sourceRoot,
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  });
  if (result.error) throw new Error(`cargo metadata failed: ${result.error.message}`);
  if (result.status !== 0) {
    throw new Error(`cargo metadata exit ${result.status}: ${(result.stderr || '').trim()}`);
  }
  const metadata = JSON.parse(result.stdout);
  const members = new Set(metadata.workspace_members);
  const wsPackages = metadata.packages.filter(pkg => members.has(pkg.id));
  const names = new Set(wsPackages.map(pkg => pkg.name));

  const packages = [];
  const byDir = new Map();
  const byName = new Map();
  for (const pkg of wsPackages) {
    const manifestDir = path.dirname(pkg.manifest_path);
    const relDir = toPosix(path.relative(sourceRoot, manifestDir));
    const normDeps = [];
    const devDeps = [];
    for (const dep of pkg.dependencies ?? []) {
      if (!names.has(dep.name)) continue;
      if (dep.kind === 'dev') devDeps.push(dep.name);
      else normDeps.push(dep.name); // null (normal) or 'build'
    }
    const targets = (pkg.targets ?? []).map(t => ({
      name: t.name,
      kind: t.kind,
      test: t.test !== false,
      relSrcPath: toPosix(path.relative(manifestDir, t.src_path)),
    }));
    const entry = {
      name: pkg.name,
      relDir,
      normDeps: [...new Set(normDeps)].sort(),
      devDeps: [...new Set(devDeps)].sort(),
      targets,
    };
    packages.push(entry);
    byDir.set(relDir, entry);
    byName.set(pkg.name, entry);
  }
  packages.sort((a, b) => a.name.localeCompare(b.name));
  return { packages, byDir, byName };
}

// Parse workspace-member dependency edges from a Cargo.toml string without
// shelling out or requiring an external TOML package.
export function parseCargoTomlDeps(tomlText, knownNames) {
  const normDeps = new Set();
  const devDeps = new Set();
  let section = null;
  for (const rawLine of String(tomlText).split(/\r?\n/)) {
    const line = rawLine.replace(/#.*$/, '').trim();
    if (!line) continue;
    const header = /^\[([^\]]+)\]$/.exec(line);
    if (header) {
      const name = header[1].trim();
      if (name === 'dependencies' || name === 'build-dependencies' ||
          /\.(?:dependencies|build-dependencies)$/.test(name)) {
        section = 'norm';
      } else if (name === 'dev-dependencies' || /\.dev-dependencies$/.test(name)) {
        section = 'dev';
      } else {
        section = null;
      }
      continue;
    }
    if (!section) continue;
    const eq = /^([A-Za-z0-9_-]+)\s*=/.exec(line);
    if (!eq) continue;
    const key = eq[1];
    const pkgMatch = /\bpackage\s*=\s*"([^"]+)"/.exec(line);
    const depName = pkgMatch ? pkgMatch[1] : key;
    if (knownNames.has(depName)) {
      if (section === 'dev') devDeps.add(depName);
      else normDeps.add(depName);
    }
  }
  return { normDeps: [...normDeps].sort(), devDeps: [...devDeps].sort() };
}

function unionBaseGraph(sourceRoot, base, headGraph) {
  const knownNames = new Set(headGraph.packages.map(p => p.name));
  const merged = new Map();
  for (const pkg of headGraph.packages) {
    merged.set(pkg.name, {
      normDeps: new Set(pkg.normDeps),
      devDeps: new Set(pkg.devDeps),
    });
  }
  for (const pkg of headGraph.packages) {
    const manifestRel = `${pkg.relDir}/Cargo.toml`;
    let text;
    try {
      text = repositoryGit(sourceRoot, ['show', `${base}:${manifestRel}`]).toString('utf8');
    } catch {
      // Newly added crate in HEAD does not exist in base — nothing to union.
      continue;
    }
    const parsed = parseCargoTomlDeps(text, knownNames);
    const entry = merged.get(pkg.name);
    for (const d of parsed.normDeps) entry.normDeps.add(d);
    for (const d of parsed.devDeps) entry.devDeps.add(d);
  }
  return headGraph.packages.map(pkg => ({
    name: pkg.name,
    relDir: pkg.relDir,
    normDeps: [...merged.get(pkg.name).normDeps].sort(),
    devDeps: [...merged.get(pkg.name).devDeps].sort(),
    targets: pkg.targets,
  }));
}

// Compute transitive normal/build reverse deps + strictly 1-hop dev reverse deps.
export function computeRustClosure(packages, seedCrates) {
  const revNorm = new Map();
  const revDev = new Map();
  const known = new Set(packages.map(p => p.name));
  for (const pkg of packages) {
    revNorm.set(pkg.name, new Set());
    revDev.set(pkg.name, new Set());
  }
  for (const pkg of packages) {
    for (const d of pkg.normDeps) {
      if (revNorm.has(d)) revNorm.get(d).add(pkg.name);
    }
    for (const d of pkg.devDeps) {
      if (revDev.has(d)) revDev.get(d).add(pkg.name);
    }
  }

  const normClosure = new Set();
  const queue = [];
  for (const seed of seedCrates) {
    if (!known.has(seed)) continue;
    if (!normClosure.has(seed)) {
      normClosure.add(seed);
      queue.push(seed);
    }
  }
  while (queue.length) {
    const cur = queue.shift();
    for (const dependent of revNorm.get(cur) ?? []) {
      if (!normClosure.has(dependent)) {
        normClosure.add(dependent);
        queue.push(dependent);
      }
    }
  }

  const fullClosure = new Set(normClosure);
  for (const member of normClosure) {
    for (const devDependent of revDev.get(member) ?? []) {
      fullClosure.add(devDependent);
    }
  }
  return {
    normClosure: [...normClosure].sort(),
    packages: [...fullClosure].sort(),
  };
}

// Detect cycles in the combined workspace normal/build + dev dependency graph.
// Used by M5b / `rust-test-route-contract` to guarantee acyclicity.
export function verifyWorkspaceGraphAcyclic(packages) {
  const adj = new Map();
  const known = new Set(packages.map(p => p.name));
  for (const pkg of packages) {
    const deps = new Set();
    for (const d of pkg.normDeps ?? []) if (known.has(d)) deps.add(d);
    for (const d of pkg.devDeps ?? []) if (known.has(d)) deps.add(d);
    adj.set(pkg.name, [...deps].sort());
  }

  const state = new Map(); // 0 = unvisited, 1 = visiting, 2 = done
  const stack = [];
  const cycles = [];

  const dfs = (node) => {
    state.set(node, 1);
    stack.push(node);
    for (const next of adj.get(node) ?? []) {
      const s = state.get(next) ?? 0;
      if (s === 1) {
        const start = stack.indexOf(next);
        cycles.push([...stack.slice(start), next]);
      } else if (s === 0) {
        dfs(next);
      }
    }
    stack.pop();
    state.set(node, 2);
  };

  for (const pkg of [...packages].sort((a, b) => a.name.localeCompare(b.name))) {
    if ((state.get(pkg.name) ?? 0) === 0) dfs(pkg.name);
  }
  return { acyclic: cycles.length === 0, cycles };
}

function hasUnitTarget(pkg) {
  return pkg.targets.some(t =>
    t.test && (t.kind.includes('lib') || t.kind.includes('proc-macro') || t.kind.includes('bin')));
}

function nonExcludedIntegrationTargets(pkg, excludedTargets) {
  return pkg.targets
    .filter(t => t.test && t.kind.includes('test'))
    .filter(t => !excludedTargets.has(`${pkg.name}:${t.name}`))
    .map(t => ({ package: pkg.name, target: t.name }));
}

// If `relWithinCrate` strictly belongs to a single integration test target
// (`tests/<target>.rs` or `tests/<target>/**` with target src `tests/<target>/main.rs`),
// return its target info; otherwise return null (falls back to crate closure).
function matchIntegrationTarget(pkg, relWithinCrate) {
  if (!relWithinCrate.startsWith('tests/')) return null;
  const sub = relWithinCrate.slice('tests/'.length);
  const testTargets = pkg.targets.filter(t => t.test && t.kind.includes('test'));

  // Exact match: `tests/foo.rs`
  for (const t of testTargets) {
    if (t.relSrcPath === relWithinCrate) return { package: pkg.name, target: t.name };
  }
  // Directory match: `tests/foo/...` where target src is `tests/foo/main.rs`
  const slash = sub.indexOf('/');
  if (slash > 0) {
    const dir = sub.slice(0, slash);
    const mainRel = `tests/${dir}/main.rs`;
    for (const t of testTargets) {
      if (t.relSrcPath === mainRel) return { package: pkg.name, target: t.name };
    }
  }
  return null;
}

function fullRustScope(reason, matchedFiles = []) {
  return {
    mode: 'full',
    reason,
    matchedFiles: [...new Set(matchedFiles)].sort().slice(0, 50),
    changedCrates: null,
    targetOnly: false,
    clippyPackages: null,
    unitPackages: null,
    unitEmpty: false,
    integrationMode: 'full',
    integrationPackages: null,
    integrationTargets: null,
    coverageCrates: null,
  };
}

function isRustRelevant(file) {
  return (
    RUST_GLOBAL_FULL_PATTERNS.some(p => matchesPattern(p, file)) ||
    RUST_NON_GLOBAL_WATCH_PATTERNS.some(p => matchesPattern(p, file))
  );
}

export function planRustScope({ sourceRoot, base = null, paths, workspaceGraph = null, thresholdCrates = null }) {
  const relevant = [...new Set(paths)].filter(isRustRelevant).sort();
  if (!relevant.length) {
    return {
      mode: 'scoped',
      reason: 'no-rust-changes',
      matchedFiles: [],
      changedCrates: [],
      targetOnly: false,
      clippyPackages: [],
      unitPackages: [],
      unitEmpty: true,
      integrationMode: 'empty',
      integrationPackages: [],
      integrationTargets: [],
      coverageCrates: [],
    };
  }

  // Documentation-only edits inside `crates/` or mapped assets do not affect Rust code
  // unless an explicit asset (like `skills/nession/**` or `README.md`) is mapped.
  const globalHits = relevant.filter(p =>
    RUST_GLOBAL_FULL_PATTERNS.some(pattern => matchesPattern(pattern, p)));
  if (globalHits.length) {
    return fullRustScope(`global-rust-input:${globalHits[0]}`, globalHits);
  }

  const headGraph = workspaceGraph ?? loadCargoWorkspaceGraph(sourceRoot);
  const manifestChanged = relevant.some(p => /^crates\/[^/]+\/Cargo\.toml$/.test(p));
  let packages = headGraph.packages;
  if (manifestChanged && !workspaceGraph) {
    if (!base || !/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(base)) {
      return fullRustScope('manifest-change-without-base', relevant);
    }
    try {
      packages = unionBaseGraph(sourceRoot, base, headGraph);
    } catch (error) {
      return fullRustScope(`manifest-union-failed:${error.message.slice(0, 80)}`, relevant);
    }
  }

  const byDir = headGraph.byDir ?? new Map(packages.map(p => [p.relDir, p]));
  const byName = new Map(packages.map(p => [p.name, p]));
  const thresholds = new Set(thresholdCrates ?? readCoverageThresholdCrates(sourceRoot));
  const excludedTargets = loadTargetExclusions(sourceRoot);

  const changedCrates = new Set();
  const matchedTargets = [];
  let allTargetOnly = true;

  for (const file of relevant) {
    // 1. Check explicit non-crate embedded asset map
    const assetMatch = RUST_ASSET_CRATE_MAP.find(entry => matchesPattern(entry.pattern, file));
    if (assetMatch) {
      allTargetOnly = false;
      for (const crate of assetMatch.crates) changedCrates.add(crate);
      continue;
    }

    // 2. Crate path: `crates/<dir>/...`
    const crateMatch = /^(crates\/[^/]+)\/(.+)$/.exec(file);
    if (!crateMatch) {
      return fullRustScope(`unmapped-rust-asset:${file}`, [file]);
    }
    const [, relDir, relWithin] = crateMatch;
    const pkg = byDir.get(relDir);
    if (!pkg) {
      return fullRustScope(`unknown-crate-dir:${relDir}`, [file]);
    }
    changedCrates.add(pkg.name);

    // Markdown files inside crates/ (other than skills/ which are already handled)
    // still trigger crate check conservatively if not in tests/, unless it's pure README.
    const targetHit = matchIntegrationTarget(pkg, relWithin);
    if (targetHit) {
      matchedTargets.push(targetHit);
    } else {
      allTargetOnly = false;
    }
  }

  const sortedChanged = [...changedCrates].sort();
  if (!sortedChanged.length) {
    return fullRustScope('no-resolved-crates', relevant);
  }

  // Case A: edits strictly limited to integration test targets.
  if (allTargetOnly && matchedTargets.length > 0) {
    const uniqueTargets = [];
    const seenTargets = new Set();
    for (const t of matchedTargets) {
      const id = `${t.package}:${t.target}`;
      if (excludedTargets.has(id)) continue;
      if (!seenTargets.has(id)) {
        seenTargets.add(id);
        uniqueTargets.push(t);
      }
    }
    uniqueTargets.sort((a, b) =>
      a.package.localeCompare(b.package) || a.target.localeCompare(b.target));
    const coverageCrates = sortedChanged.filter(c => thresholds.has(c));
    return {
      mode: 'scoped',
      reason: 'integration-target-only',
      matchedFiles: relevant.slice(0, 50),
      changedCrates: sortedChanged,
      targetOnly: true,
      clippyPackages: sortedChanged,
      unitPackages: [],
      unitEmpty: true,
      integrationMode: uniqueTargets.length ? 'targets' : 'empty',
      integrationPackages: [...new Set(uniqueTargets.map(t => t.package))].sort(),
      integrationTargets: uniqueTargets,
      coverageCrates,
    };
  }

  // Case B: source/manifest/asset edits -> norm/build transitive + 1-hop dev closure.
  const closure = computeRustClosure(packages, sortedChanged);
  const closurePkgs = closure.packages.map(name => byName.get(name)).filter(Boolean);
  const unitPackages = closurePkgs.filter(hasUnitTarget).map(p => p.name).sort();
  const integrationPackages = closurePkgs
    .filter(p => nonExcludedIntegrationTargets(p, excludedTargets).length > 0)
    .map(p => p.name)
    .sort();
  const coverageCrates = closure.packages.filter(c => thresholds.has(c));

  return {
    mode: 'scoped',
    reason: manifestChanged ? 'manifest-base-head-union-closure' : 'norm-transitive-plus-1hop-dev',
    matchedFiles: relevant.slice(0, 50),
    changedCrates: sortedChanged,
    targetOnly: false,
    clippyPackages: closure.packages,
    unitPackages,
    unitEmpty: unitPackages.length === 0,
    integrationMode: integrationPackages.length ? 'packages' : 'empty',
    integrationPackages,
    integrationTargets: null,
    coverageCrates,
  };
}
