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

function auditRoutes(routes) {
  const files = new Map(Object.entries(routes).map(([file, body]) => [file, Buffer.from(body)]));
  return auditExecutionRoutes({
    entries: new Set([...files.keys()].filter(file => !file.startsWith('scripts/'))),
    read: file => files.get(file),
    gates: [{id:'browser-test', command:'node scripts/browser.mjs self-test'}],
    suites: ['quality-tooling'],
    legacyEntrypoint: workflow,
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
