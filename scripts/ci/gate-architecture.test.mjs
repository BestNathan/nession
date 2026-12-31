import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import test from 'node:test';
import {auditLegacyChrome} from './gate-architecture.mjs';
import {auditExecutionRoutes} from './gate-execution-routes.mjs';
import {readCatalog} from '../../gates/lib/catalog.mjs';
import {selectImpact} from '../../gates/lib/impact.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const workflow = '.github/workflows/ci-chrome-linux-canary.yml';
const script = 'scripts/ci/chrome-linux-canary/run.sh';
const profile = 'scripts/ci/chrome-linux-canary/chrome.apparmor';
const reviewed = new Map([workflow, script, profile].map(file => [
  file, fs.readFileSync(path.join(root, file)),
]));
const beforeExpiry = new Date('2026-12-17T00:00:00Z');

function audit(files, now = beforeExpiry) {
  return auditLegacyChrome(new Set(files.keys()), file => files.get(file), {now});
}

test('the reviewed #5413 workflow and a legitimate separate orchestration pass', () => {
  const files = new Map(reviewed);
  files.set('.github/workflows/e2e-tests.yml', Buffer.from('run: ./gates/run e2e-playwright'));
  files.set('.github/actions/setup/action.yml', Buffer.from('run: sudo apt-get install tmux'));
  assert.deepEqual(audit(files), []);
});

test('changes to the runner or profile and additional workflow or composite callers are rejected', () => {
  for (const file of [workflow, script, profile]) {
    const files = new Map(reviewed);
    files.set(file, Buffer.from('changed'));
    assert.ok(audit(files).some(problem => problem.includes(`changed at ${file}`)));
  }
  for (const caller of ['.github/workflows/ci-shadow.yml', '.github/actions/fixture/action.yaml', '.githooks/pre-push', 'justfile']) {
    const files = new Map(reviewed);
    files.set(caller, Buffer.from(`run: bash ${script}`));
    assert.ok(audit(files).some(problem => problem.includes(`${caller} -> ${script}`)));
  }
});

test('the reviewed extraction and executable ancestry repair is required', () => {
  for (const file of [script, profile]) {
    const original = reviewed.get(file).toString('utf8');
    assert.match(original, /\/var\/lib\/nession-ci/);
    const files = new Map(reviewed);
    files.set(file, Buffer.from(original.replaceAll('/var/lib/nession-ci', '/opt/nession-ci')));
    assert.match(audit(files).join('\n'), new RegExp('reviewed execution contract changed at ' + file));
  }
  const runner = reviewed.get(script).toString('utf8');
  assert.match(runner, /umask 0022/);
  const files = new Map(reviewed);
  files.set(script, Buffer.from(runner.replace('umask 0022', 'umask 0002')));
  assert.match(audit(files).join('\n'), /reviewed execution contract changed/);
});

test('the exception fails at its UTC expiry', () => {
  assert.match(audit(reviewed, new Date('2027-02-01T00:00:00Z')).join('\n'), /expired/);
});

test('canonical impact selects entrypoint, adapter, and checker changes and excludes unrelated docs', () => {
  const gate = readCatalog(root).gates.find(({id}) => id === 'gate-architecture');
  for (const file of [workflow, script, profile, 'scripts/ci/gate-architecture.mjs']) {
    assert.equal(selectImpact([gate], [file])[0].decision, 'required', file);
  }
  assert.notEqual(selectImpact([gate], ['docs/design/README.md'])[0].decision, 'required');
});

test('an active protected exception cannot be removed by deleting the whole route', () => {
  assert.equal(auditLegacyChrome(new Set(), () => null, {now: beforeExpiry, requireChrome: true}).length, 3);
});

function auditRoutes(routes, now = beforeExpiry) {
  const files = new Map(Object.entries(routes).map(([file, body]) => [file, Buffer.from(body)]));
  return auditExecutionRoutes({
    entries: new Set([...files.keys()].filter(file => !file.startsWith('scripts/'))),
    read: file => files.get(file),
    gates: [{id:'browser-test', command:'node scripts/browser.mjs self-test'},
      {id:'instruction-contract', command:'node --test scripts/instruction-contract.test.mjs && node scripts/instruction-contract.mjs'},
      {id:'run-store-integrity', command:'node scripts/run-store-sigstore-checkpoint.mjs self-test && node scripts/run-store-fixture-evidence-selftest.mjs'}],
    suites: ['quality-tooling'],
    legacyEntrypoint: workflow, now,
  });
}

const quality = '.github/workflows/ci-quality.yml';

test('literal Gate selectors and a legitimate non-Quality execution pass', () => {
  assert.deepEqual(auditRoutes({
    [quality]: '        run: ./gates/run browser-test && ./gates/run --suite quality-tooling',
    '.github/workflows/e2e-tests.yml': '        run: node scripts/browser.mjs self-test',
  }), []);
});

test('unknown IDs and suites are rejected in workflows, hooks and Just recipes', () => {
  const findings = auditRoutes({
    [quality]: '        run: ./gates/run missing-gate',
    'justfile': 'check:\n    ./gates/run --suite missing-suite',
    '.githooks/pre-push': 'exec ./gates/run misspelled',
  }).join('\n');
  for (const fragment of ['missing-gate', 'missing-suite', 'misspelled']) {
    assert.match(findings, new RegExp(fragment));
  }
});

test('quality routes reject standalone checks, nested wrappers and unresolved commands', () => {
  const findings = auditRoutes({
    [quality]: '        run: |\n          bash scripts/wrapper.sh\n          "$COMMAND"\n          ./gates/run "$ID"',
    'scripts/wrapper.sh': 'exec bash scripts/check.sh',
    'scripts/check.sh': 'node scripts/browser.mjs self-test',
  }).join('\n');
  assert.match(findings, /ci-quality\.yml:2 -> scripts\/wrapper\.sh:1 -> scripts\/check\.sh:1: standalone reusable check/);
  assert.match(findings, /unresolved or standalone quality execution route \$COMMAND/);
  assert.match(findings, /unresolved Gate selector \$ID/);
});

test('a composite action inherits the protected Quality route contract', () => {
  const findings = auditRoutes({
    [quality]: '      - uses: ./.github/actions/fixture',
    '.github/actions/fixture/action.yml': '    - run: bash "$WRAPPER"',
  });
  assert.match(findings.join('\n'), /action\.yml:1: unresolved/);
});

test('wrapper cycles and direct adapter calls are rejected', () => {
  const findings = auditRoutes({
    [quality]: '        run: bash scripts/a.sh',
    'scripts/a.sh': 'bash scripts/b.sh',
    'scripts/b.sh': 'bash scripts/a.sh\nbash gates/checks/browser-test.sh',
  }).join('\n');
  assert.match(findings, /cyclic quality execution route scripts\/a\.sh/);
  assert.match(findings, /direct Gate adapter invocation gates\/checks\/browser-test\.sh/);
});

test('duplicate policy execution and a missing shell source are rejected', () => {
  const findings = auditRoutes({
    [quality]: '        run: bash ./missing.sh',
    '.github/workflows/release-extra.yml': '        run: node scripts/ci/quality-plan.mjs',
  }).join('\n');
  assert.match(findings, /unresolved repository execution source missing\.sh/);
  assert.match(findings, /duplicate Quality planner or receipt owner/);
});

test('quoted workflow commands and a new unregistered blocking test are classified', () => {
  const findings = auditRoutes({
    [quality]: "      - run: './gates/run unknown-id'\n      - run: node --test scripts/new-check.test.mjs",
  }).join('\n');
  assert.match(findings, /unknown Gate ID unknown-id/);
  assert.match(findings, /standalone reusable check node --test scripts\/new-check.test.mjs/);
});


test('interpreter and environment forwarding retain Gate selectors and blocking commands', () => {
  const problems = auditRoutes({
    [quality]: '        run: bash ./gates/run interpreter-missing && env -i node --test scripts/new-check.test.mjs',
    '.github/workflows/ci-new.yml': '        run: /bin/sh -e ./gates/run suite-missing',
    '.github/workflows/e2e-tests.yml': '        run: env --unset=LC_ALL bash -o pipefail ./gates/run e2e-missing',
  }).join('\n');
  for (const id of ['interpreter-missing','suite-missing','e2e-missing']) {
    assert.match(problems, new RegExp('unknown Gate ID '+id));
  }
  assert.match(problems, /standalone reusable check node --test scripts\/new-check.test.mjs/);
  assert.deepEqual(auditRoutes({
    [quality]: '        run: env -i bash -e ./gates/run browser-test',
  }), []);
});

test('new CI, hooks and Just recipes reject standalone checks while build and explicit E2E remain valid', () => {
  const raw = 'node --test scripts/new-check.test.mjs';
  const problems = auditRoutes({
    '.github/workflows/ci-new.yml': '        run: '+raw,
    '.github/workflows/future.yml': 'name: CI / Future\n        run: '+raw,
    '.githooks/pre-push': raw,
    'justfile': 'new-check:\n    '+raw,
    '.github/workflows/e2e-tests.yml': '        run: '+raw,
  });
  assert.equal(problems.length, 4);
  for (const file of ['ci-new.yml', 'future.yml', 'pre-push', 'justfile']) {
    assert.ok(problems.some(problem => problem.includes(file)), file);
  }
  assert.deepEqual(auditRoutes({
    'justfile': 'compile-tests:\n    cargo test --workspace --no-run',
    '.github/workflows/e2e-tests.yml': '        run: '+raw,
  }), []);
});


test('inline programs in new blocking entrypoints require a typed execution contract', () => {
  const findings = auditRoutes({
    '.github/workflows/ci-new.yml': "        run: |\n          node - <<'NODE'\n          process.exit(0)\n          NODE",
    'justfile': 'new-check:\n    env --split-string="node --test scripts/new-check.test.mjs"\n    bash -c "node --test scripts/new-check.test.mjs"\n    node -e "process.exit(0)"',
  }).join('\n');
  assert.match(findings, /unclassified inline execution program/);
  assert.match(findings, /unresolved forwarding or shell execution route/);
  assert.match(findings, /inline shell interpreter requires a static repository wrapper/);
  assert.match(findings, /unclassified inline interpreter execution/);
});


test('absolute tool paths and package-manager global options cannot hide reusable checks', () => {
  const findings = auditRoutes({
    [quality]: '        run: |\n          /usr/bin/node --test scripts/new-check.test.mjs\n          bash scripts/absolute.sh\n          npm --prefix web run lint\n          /usr/bin/npm --prefix=web run typecheck\n          /bin/bash gates/checks/browser-test.sh',
    'scripts/absolute.sh': '/usr/bin/node --test scripts/wrapped-check.test.mjs',
  }).join('\n');
  for (const phrase of ['new-check.test.mjs','wrapped-check.test.mjs','npm --prefix web run lint',
    'npm --prefix=web run typecheck','direct Gate adapter invocation']) assert.ok(findings.includes(phrase), phrase);
  assert.deepEqual(auditRoutes({
    [quality]: '        run: /usr/bin/npm --prefix web ci --ignore-scripts',
  }), []);
});


test('pnpm validates project selection without hiding or inventing a Gate check', () => {
  const scoped = 'pnpm --dir .. --filter=nession-web --fail-if-no-match'
  assert.deepEqual(auditRoutes({
    [quality]: '        run: ' + scoped + ' install --frozen-lockfile',
  }), [])
  for (const suffix of ['exec vitest run', 'run lint']) {
    const command = scoped + ' ' + suffix
    const rejected = auditRoutes({ [quality]: '        run: ' + command })
    assert.ok(rejected.some(problem => problem.includes(command)), command)
  }
  for (const args of ['--filter', '--dir', '--unknown-mode run lint']) {
    const unresolved = auditRoutes({ [quality]: '        run: pnpm ' + args })
    assert.ok(unresolved.some(problem => problem.includes('unresolved package manager')), args)
  }
})

test('compound Gate checks and common literal forwarding preserve the blocking contract', () => {
  const problems = auditRoutes({
    [quality]: '        run: |\n          node scripts/instruction-contract.mjs\n          timeout 30s node --test scripts/new-check.test.mjs\n          timeout --signal=TERM 30s ./gates/run missing-gate\n          cargo +stable test\n          npx vitest run\n          pnpm --dir .. --filter nession-web --fail-if-no-match exec vitest run\n          pnpm --filter ./web run lint\n          npm --prefix web run coverage',
  }).join('\n');
  for (const phrase of ['instruction-contract.mjs','new-check.test.mjs','unknown Gate ID missing-gate',
    'cargo +stable test','npx vitest run','pnpm --dir .. --filter nession-web --fail-if-no-match exec vitest run','pnpm --filter ./web run lint','npm --prefix web run coverage']) assert.ok(problems.includes(phrase), phrase);
  assert.deepEqual(auditRoutes({
    [quality]: '        run: timeout 30s ./gates/run browser-test',
  }), []);
});

test('retired #5451 standalone duplicate self-tests are rejected in CI workflows', () => {
  const fixtureFile = '.github/workflows/ci-run-store-fixture-evidence.yml';
  const fixtureRaw = '  verify:\n      - name: Verify main-owned read-only fixture Workflow contract\n        run: node scripts/run-store-fixture-evidence-selftest.mjs';
  assert.match(auditRoutes({[fixtureFile]:fixtureRaw}).join('\n'), /standalone reusable check/);
  const anchorCiRaw = '  anchor:\n      - name: Verify canonical checkpoint contract and path-policy Gate\n        run: node scripts/run-store-sigstore-checkpoint.mjs self-test';
  assert.match(auditRoutes({'.github/workflows/ci-run-store-anchor.yml':anchorCiRaw}).join('\n'), /standalone reusable check/);
});


test('reviewed Prometheus provisioning version probe is bound to the complete Quality step', () => {
  const source = fs.readFileSync(path.join(root,quality),'utf8').split('\n');
  const name = '      - name: Install pinned Prometheus for Rust integration and coverage';
  const begin = source.indexOf(name);
  assert.ok(begin >= 0);
  const end = source.findIndex((line,index)=>index > begin && /^      - /.test(line));
  const step = source.slice(begin,end).join('\n');
  const workflow = body => '  gate:\n'+body+'\n      - name: Next step\n        run: true';
  assert.deepEqual(auditRoutes({[quality]:workflow(step)}), []);
  for (const changed of [
    step.replace('version=3.2.1','version=3.2.2'),
    step.replace('Install pinned Prometheus','Different probe'),
    step.replace('--version','--help'),
  ]) {
    assert.match(auditRoutes({[quality]:workflow(changed)}).join('\n'), /unresolved or standalone quality execution route/);
  }
  assert.match(auditRoutes({[quality]:workflow(step).replace('  gate:','  other:')}).join('\n'), /unresolved or standalone quality execution route/);
});
