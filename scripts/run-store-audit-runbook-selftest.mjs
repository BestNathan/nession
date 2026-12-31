#!/usr/bin/env node
// Blocking activation runbook safety contract, not a substitute for live Rulesets.
import assert from 'node:assert/strict';
import fs from 'node:fs';
const wf=fs.readFileSync('.github/workflows/store-run-store-integrity-audit.yml','utf8');
const doc=fs.readFileSync('docs/architecture/run-store-integrity-audit-runbook.md','utf8');
assert.match(wf,/permissions:\s*\n\s*contents: read\b/);
assert.doesNotMatch(wf,/contents: write\b/);
assert.match(wf,/github\.ref == 'refs\/heads\/main'/);
assert.match(wf,/repository_dispatch:/);
assert.match(wf,/nession-run-store-integrity-audit/);
assert.doesNotMatch(wf,/^  workflow_dispatch:/m);
assert.match(wf,/github.event_name == 'repository_dispatch'/);
assert.match(wf,/vars\.RUN_STORE_AUDIT_ENABLED == 'true'/);
assert.match(wf,/RUN_STORE_AUDIT_ANCHORS_JSON/);
assert.ok(!wf.split('    steps:')[0].includes('RUN_STORE_AUDIT_ANCHORS_JSON'), 'anchor secret cannot be a job-level environment variable');
assert.ok(wf.includes("        env:\n          RUN_STORE_AUDIT_ANCHORS_JSON:"), 'anchor must be scoped to trusted verification step');

for (const phrase of [
  'migration baseline','RUN_STORE_AUDIT_ANCHORS_JSON',
  'RUN_STORE_AUDIT_ENABLED=true','workflow_dispatch','not WORM',
  'force-push','read-only restore drill','do not update the baseline',
  'not an independent durable alert channel','Pending under #1690'
]) assert.ok(doc.includes(phrase), 'activation runbook missing: '+phrase);
const sigstoreJob=wf.split('  public-sigstore-audit:')[1];
assert.ok(sigstoreJob,'independent public Sigstore audit must run alongside deferred legacy mode');
assert.match(wf,/^  push:\n    branches: \[main\]/m);
assert.match(sigstoreJob,/name: Read-only original Rekor checkpoint \+ forensic drill/);
assert.match(sigstoreJob,/github.ref == 'refs\/heads\/main'/);
assert.match(sigstoreJob,/actions\/attest@v4/);
assert.match(sigstoreJob,/run-store-sigstore-audit\.mjs collect/);
assert.match(sigstoreJob,/run-store-integrity-drill\.mjs collect/);
assert.match(sigstoreJob,/\.\/gates\/run run-store-inventory run-store-integrity/);
assert.match(sigstoreJob,/persist-credentials: false/);
assert.match(sigstoreJob,/if: always\(\)/);
assert.doesNotMatch(sigstoreJob,/contents: write|RUN_STORE_AUDIT_ANCHORS_JSON|RUN_STORE_WRITER_APP_PRIVATE_KEY|git push/);
assert.match(doc,/Original Rekor checkpoint read-only audit/);
console.log('Run Store audit activation/runbook safety contract passed');
