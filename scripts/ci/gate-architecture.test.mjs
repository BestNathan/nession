import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import test from 'node:test';
import {auditLegacyChrome} from './gate-architecture.mjs';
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
