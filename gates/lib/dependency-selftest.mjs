import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { dirname, join, posix } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { matchesPattern, readCatalog } from './catalog.mjs';

import { repositoryGit } from './impact.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const catalog = readCatalog(root);
const files = new Set(repositoryGit(root, ['ls-files', '-z']).toString('utf8').split('\0').filter(Boolean));
const source = file => readFileSync(join(root, file), 'utf8');
const rustBuilds = ['rust-clippy', 'rust-test-unit', 'rust-test-integration', 'rust-coverage'];
const webProjects = ['web-typecheck', 'web-test-unit', 'web-test-integration', 'web-coverage'];

function gate(id) {
  const result = catalog.gates.find(item => item.id === id);
  assert.ok(result, 'missing Gate ' + id);
  return result;
}

function registered(check, paths) {
  for (const file of paths) {
    assert.ok(check.inputs.some(pattern => matchesPattern(pattern, file)),
      check.id + ' must register ' + file);
  }
}

function fromFile(owner, dependency) {
  return posix.normalize(posix.join(dirname(owner), dependency));
}

test('Cargo workspace members, local targets, manifests and literal Rust inclusions are registered', () => {
  const manifest = source('Cargo.toml').replace(/#[^\n]*/g, '');
  const members = manifest.match(/^members\s*=\s*\[([^\]]+)\]/m);
  assert.ok(members, 'workspace members missing');
  const queue = new Set(['Cargo.toml']);
  for (const [, pattern] of members[1].matchAll(/["']([^"']+)["']/g)) {
    const matches = [...files].filter(file => matchesPattern(pattern + '/Cargo.toml', file));
    assert.ok(matches.length, 'workspace member ' + pattern + ' has no manifest');
    for (const file of matches) queue.add(file);
  }
  const targets = new Set();
  for (const file of queue) {
    // The workspace root is virtual. Each member also owns Cargo's inferred
    // lib/bin/test/bench/example targets and build.rs.
    if (file !== 'Cargo.toml') {
      const prefix = dirname(file) + '/';
      for (const memberFile of files) {
        if (memberFile.startsWith(prefix) && memberFile.endsWith('.rs')) targets.add(memberFile);
      }
    }
    const toml = source(file).replace(/#[^\n]*/g, '');
    for (const [, relative] of toml.matchAll(/\b(?:path|build)\s*=\s*["']([^"']+)["']/g)) {
      const local = fromFile(file, relative);
      if (local.endsWith('.rs')) targets.add(local);
      else if (files.has(local + '/Cargo.toml')) queue.add(local + '/Cargo.toml');
    }
  }
  const assets = new Set();
  for (const file of targets) {
    assert.ok(files.has(file), 'untracked Cargo target ' + file);
    const text = source(file);
    for (const [, relative] of text.matchAll(/\binclude(?:_bytes|_str)?!\s*\(\s*"([^"]+)"/g)) {
      const asset = fromFile(file, relative);
      assert.ok(files.has(asset), 'untracked Rust include ' + asset);
      assets.add(asset);
      if (asset.endsWith('.rs')) targets.add(asset);
    }
    for (const [, relative] of text.matchAll(/#\[path\s*=\s*"([^"]+)"\]/g)) {
      targets.add(fromFile(file, relative));
    }
  }
  for (const id of ['rust-format', ...rustBuilds]) registered(gate(id), [...queue, ...targets]);
  for (const id of rustBuilds) registered(gate(id), assets);
});

function relativeImports(owner) {
  const relatives = new Set();
  for (const match of source(owner).matchAll(/(?:\bfrom\s*|\bimport\s*(?:\(\s*)?|\brequire\s*\(\s*|@import\s*)["'](\.[^"']+)["']/g)) {
    const base = fromFile(owner, match[1].split('?')[0]);
    const resolved = [base, ...['.ts', '.tsx', '.js', '.mjs', '.json', '/index.ts', '/index.tsx'].map(ext => base + ext)]
      .find(file => files.has(file));
    if (resolved) relatives.add(resolved);
  }
  return relatives;
}

function importClosure(seeds) {
  const closure = new Set(seeds);
  for (const file of closure) {
    if (/\.(?:ts|tsx|js|jsx|mjs|css)$/.test(file)) {
      for (const dependency of relativeImports(file)) closure.add(dependency);
    }
  }
  return closure;
}

test('Web source, Vite and ESLint retain registered first-party imports across tree boundaries', () => {
  const seeds = [...files].filter(file => file.startsWith('web/src/') &&
    /\.(?:ts|tsx|js|css)$/.test(file));
  for (const id of webProjects) {
    registered(gate(id), importClosure([...seeds, 'web/vite.config.ts']));
    registered(gate(id), ['web/package.json', 'web/pnpm-lock.yaml', 'web/tsconfig.json', 'web/tsconfig.node.json']);
  }
  const lintInputs = importClosure(['web/eslint.config.js']);
  lintInputs.add('design/generated/lint-metadata.json');
  lintInputs.add('design/contracts/visual-token-debt.json');
  for (const id of ['web-eslint', 'design-system-fast', 'design-system-full', 'design-token-boundary-selftest']) {
    registered(gate(id), lintInputs);
  }
});

test('removing actual embedded, imported, package or negative-fixture inputs is rejected', () => {
  for (const [id, input] of [
    ['rust-clippy', 'skills/nession/SKILL.md'],
    ['rust-test-integration', 'scripts/install.sh'],
    ['rust-test-integration', 'deploy/entrypoint-agent.sh'],
    ['rust-test-integration', 'README.md'],
    ['web-eslint', 'design/generated/lint-metadata.json'],
    ['web-typecheck', 'design/generated/terminal.ts'],
    ['web-coverage', 'web/vite.config.ts'],
    ['design-token-boundary-selftest', 'scripts/check-design-tokens-selftest.sh'],
    ['tmux-socket-isolation-selftest', 'scripts/check-tmux-socket.mjs'],
    ['protocol-integrity-selftest', 'crates/nession-client/src/wire.rs'],
  ]) {
    const check = gate(id);
    registered(check, [input]);
    const narrowed = check.inputs.filter(pattern => !matchesPattern(pattern, input));
    assert.throws(() => registered({ ...check, inputs: narrowed }, [input]), /must register/);
  }
});

test('test-isolation-selftest covers its owner files and excludes unrelated business code while test-isolation retains full coverage', () => {
  const selftest = gate('test-isolation-selftest');
  assert.equal(selftest.mode, 'strict');
  registered(selftest, [
    'scripts/check-test-isolation.sh',
    'scripts/check-test-isolation.mjs',
    'scripts/check-test-isolation-selftest.sh',
    'scripts/test-runtime.sh',
    'scripts/sweep-test-sessions.sh',
    'scripts/test-runtime-inventory.mjs',
    'scripts/tmux-run-socket.sh',
    'e2e/acceptance/shared/control-mode-cases.cjs',
    'docs/engineering/test-runtime-inventory.json',
  ]);
  for (const unrelated of ['crates/nession-cli/src/main.rs', 'web/src/App.tsx']) {
    assert.ok(!selftest.inputs.some(pattern => matchesPattern(pattern, unrelated)),
      'test-isolation-selftest must exclude unrelated business path ' + unrelated);
  }
  const checker = gate('test-isolation');
  assert.equal(checker.mode, 'strict');
  registered(checker, [
    'crates/nession-cli/src/main.rs',
    'web/src/App.tsx',
    'scripts/check-test-isolation.mjs',
    'docs/engineering/test-runtime-inventory.json',
  ]);
});

test('SC-01 selftest/contract Gates exclude unrelated business code while retaining checker, fixture, and contract inputs', () => {
  const unrelated = ['crates/nession-cli/src/main.rs', 'web/src/App.tsx'];
  const sc01 = {
    'gate-runtime-contract': ['gates/run', 'scripts/gate-router-selftest.mjs', 'Cargo.toml', 'web/eslint.config.js'],
    'test-isolation-selftest': ['scripts/check-test-isolation-selftest.sh', 'scripts/check-test-isolation.mjs', 'docs/engineering/test-runtime-inventory.json'],
    'tmux-socket-isolation-selftest': ['scripts/check-tmux-socket-selftest.sh', 'scripts/check-tmux-socket.sh', 'scripts/check-tmux-socket.mjs'],
    'design-token-boundary-selftest': ['scripts/check-design-tokens-selftest.sh', 'web/eslint-plugin-nession/index.js', 'design/generated/lint-metadata.json'],
    'protocol-json-contract': ['scripts/protocol-gate.mjs', 'web/src/generated/protocol/claude-code/conversations/v1.ts', 'crates/nession-server/src/server/handler/routes.rs'],
  };
  for (const [id, positive] of Object.entries(sc01)) {
    const check = gate(id);
    assert.equal(check.mode, 'strict', id);
    registered(check, positive);
    for (const path of unrelated) {
      assert.ok(!check.inputs.some(pattern => matchesPattern(pattern, path)),
        `${id} must exclude unrelated business path ${path}`);
    }
  }
});

test('strict Gates retain audited positive targets and exclude unrelated repository paths', () => {
  // Independent examples from the programs these Gates execute. A move to
  // strict needs at least one checked target here beyond the adapter itself.
  const cases = [
    ['rust-format rust-clippy rust-test-unit rust-test-integration rust-coverage rust-test-route-contract', 'crates/nession-cli/src/main.rs'],
    ['web-eslint web-typecheck web-test-unit web-test-integration web-coverage', 'web/src/platform/terminal-runtime/DeviceProfile.ts'],
    ['design-system-fast design-system-full design-token-boundary-selftest', 'web/eslint-plugin-nession/index.js'],
    ['test-isolation test-isolation-selftest', 'docs/engineering/test-runtime-inventory.json'],
    ['tmux-socket-isolation', 'justfile'],
    ['tmux-socket-isolation-selftest', 'scripts/check-tmux-socket-selftest.sh'],
    ['protocol-integrity protocol-json-contract', 'web/src/generated/protocol/claude-code/conversations/v1.ts'],
    ['protocol-codegen-drift', 'crates/nession-protocol-codegen/src/lib.rs'],
    ['protocol-integrity-selftest', 'crates/nession-client/src/wire.rs'],
    ['server-handler-locality server-handler-locality-selftest server-handler-concurrency-selftest', 'crates/nession-server/src/server/handler/server_env_write_v1.rs'],
    ['gate-router-contract gate-runtime-contract', '.githooks/pre-commit'],
    ['release-version-consistency', 'web/package.json'],
    ['release-version-consistency-selftest', 'gates/checks/release-version-consistency.sh'],
    ['dev-workspace-selftest', 'scripts/check-dev-workspace.sh'],
    ['coverage-classification-selftest', 'scripts/check-coverage.sh'],
    ['rustc-wrapper', 'scripts/rustc-wrapper.sh'],
    ['pre-push-diff-base-selftest', 'scripts/lib/git-diff-base.sh'],
    ['websocket-route-inventory', 'docs/architecture/websocket-runtime.md'],
    ['runtime-image-tools runtime-image-tools-selftest', 'deploy/build-erofs-utils.sh'],
    ['mcp-image-default probe-proxy-contract oci-v2-proxy-contract', 'deploy/nginx.conf.template'],
    ['compose-storage-contract compose-storage-contract-selftest', 'deploy/docker-compose.yml'],
    ['mcp-standalone-image mcp-standalone-image-selftest', 'scripts/gitops-commit.sh'],
  ];
  for (const [ids, file] of cases) {
    assert.ok(files.has(file), 'audited example disappeared: ' + file);
    for (const id of ids.split(' ')) {
      const check = gate(id);
      assert.equal(check.mode, 'strict', id);
      registered(check, [file]);
      assert.ok(!check.inputs.some(pattern => matchesPattern(pattern, 'unrelated/new-path')), id);
    }
  }
});

test('tunnel ownership fixtures require Bash and Linux procfs', () => {
  for (const id of ['cloudflare-site-dns-selftest', 'deployment-identity-selftest']) {
    const check = gate(id);
    assert.ok(check.requires.includes('linux') && check.requires.includes('bash'), id);
  }
  const tmuxSelftest = gate('tmux-socket-isolation-selftest');
  registered(tmuxSelftest, [
    'scripts/check-tmux-socket.sh',
    'scripts/check-tmux-socket.mjs',
    'scripts/check-tmux-socket-selftest.sh',
  ]);
});

test('migrated native macOS, actionlint, analytics and WS baseline Gates declare audited strict boundaries', () => {
  const nativeAll = ['native-macos-compile', 'native-macos-process-discovery', 'native-macos-process-stress', 'native-macos-runtime'];
  for (const id of nativeAll) {
    const check = gate(id);
    assert.equal(check.mode, 'strict', id);
    assert.ok(check.requires.includes('native-macos') && check.requires.includes('cargo'), id);
    registered(check, ['Cargo.toml', 'Cargo.lock', 'crates/nession-agent/src/lib.rs', 'skills/nession/SKILL.md']);
    assert.ok(!check.inputs.some(pattern => matchesPattern(pattern, 'docs/README.md')), id + ' must exclude docs');
    assert.ok(!check.inputs.some(pattern => matchesPattern(pattern, 'web/src/App.tsx')), id + ' must exclude pure web');
  }
  for (const id of ['native-macos-compile', 'native-macos-runtime']) {
    registered(gate(id), ['crates/nession-cli/src/main.rs']);
  }
  for (const id of ['native-macos-process-discovery', 'native-macos-process-stress']) {
    const check = gate(id);
    assert.ok(!check.inputs.some(pattern => matchesPattern(pattern, 'crates/nession-cli/src/main.rs')),
      id + ' excludes nession-cli outside its Cargo test closure');
  }
  const ws = gate('ws-runtime-baseline');
  assert.equal(ws.mode, 'strict');
  assert.ok(ws.requires.includes('cargo'));
  registered(ws, ['Cargo.toml', 'Cargo.lock', 'crates/nession-runtime/src/lib.rs', 'scripts/check-ws-runtime-baseline.sh']);
  assert.ok(!ws.inputs.some(pattern => matchesPattern(pattern, 'crates/nession-cli/src/main.rs')));

  const lint = gate('workflow-actionlint');
  assert.equal(lint.mode, 'strict');
  assert.ok(lint.requires.includes('actionlint'));
  registered(lint, ['.github/workflows/ci-quality.yml', 'scripts/check-workflow-actionlint.sh']);
  assert.ok(!lint.inputs.some(pattern => matchesPattern(pattern, 'crates/nession-cli/src/main.rs')));

  for (const id of ['repository-analytics-grammar', 'repository-analytics-verification']) {
    const check = gate(id);
    assert.equal(check.mode, 'strict', id);
    assert.ok(check.requires.includes('analytics-deps'), id);
    registered(check, ['scripts/repository-analytics/verify-real.mjs', '.github/workflows/metrics-repository-analytics.yml']);
    assert.ok(!check.inputs.some(pattern => matchesPattern(pattern, 'web/src/App.tsx')), id);
  }
});
