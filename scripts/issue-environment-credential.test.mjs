import assert from 'node:assert/strict';
import test from 'node:test';
import { verifyIssueCredentialOverlay } from './issue-environment-credential.mjs';
import { issueSlotCredentialBaseName } from './issue-environment-contract.mjs';
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';

// The rendered Issue overlay must carry the staged slot credential for the
// exact allocation. It may also carry other sealed material (for example the
// cooperative-handoff TLS key pair), so the credential is selected by its
// registered target name — never by being the overlay's only SealedSecret.
const ENVIRONMENT = 'staging-01';
const ALLOCATION = '9f89378a-7f8f-40ef-b113-0c078658286f';
const DIGEST = 'sha256:' + 'a'.repeat(64);
const slot = requireIssueEnvironmentTopology(ENVIRONMENT);
const credentialName = issueSlotCredentialBaseName(ALLOCATION) + slot.name_suffix;

function credential(name = credentialName, allocation = ALLOCATION, digest = DIGEST) {
  return [
    'apiVersion: bitnami.com/v1alpha1',
    'kind: SealedSecret',
    'metadata:',
    '  name: ' + name,
    '  namespace: ' + slot.namespace,
    'spec:',
    '  encryptedData:',
    '    auth-token: ENCRYPTED',
    '  template:',
    '    type: Opaque',
    '    metadata:',
    '      name: ' + name,
    '      namespace: ' + slot.namespace,
    '      annotations:',
    '        nession.dev/allocation-id: ' + allocation,
    '        nession.dev/credential-digest: ' + digest,
  ].join('\n');
}

function handoffTlsSecret() {
  return [
    'apiVersion: bitnami.com/v1alpha1',
    'kind: SealedSecret',
    'metadata:',
    '  name: nession-handoff-tls-staging-01-isolated',
    '  namespace: ' + slot.namespace,
    'spec:',
    '  encryptedData:',
    '    ca.crt: ENCRYPTED',
    '    tls.crt: ENCRYPTED',
    '    tls.key: ENCRYPTED',
  ].join('\n');
}

function workload(role) {
  return [
    'apiVersion: apps/v1',
    'kind: Deployment',
    'metadata:',
    '  name: nession-' + role + slot.name_suffix,
    '  namespace: ' + slot.namespace,
    'spec:',
    '  template:',
    '    spec:',
    '      containers:',
    '        - name: nession-' + role,
    '          env:',
    '            - name: ' + role.toUpperCase() + '_AUTH_TOKEN',
    '              valueFrom:',
    '                secretKeyRef:',
    '                  name: ' + credentialName,
    '                  key: auth-token',
  ].join('\n');
}

function overlay(documents) {
  return documents.join('\n---\n') + '\n';
}

const base = () => overlay([credential(), handoffTlsSecret(), workload('agent'), workload('server')]);

test('accepts the staged credential beside unrelated sealed material', () => {
  assert.doesNotThrow(() => verifyIssueCredentialOverlay(base(), ENVIRONMENT, ALLOCATION, DIGEST));
});

test('rejects an overlay without the registered slot credential', () => {
  const documents = [handoffTlsSecret(), workload('agent'), workload('server')];
  assert.throws(() => verifyIssueCredentialOverlay(overlay(documents), ENVIRONMENT, ALLOCATION, DIGEST),
    /staged credential/);
});

test('rejects a slot credential fenced to a different allocation', () => {
  const other = '0fcc7ed9-9827-4617-af45-3525ecb97cae';
  const documents = [credential(credentialName, other), handoffTlsSecret(), workload('agent'), workload('server')];
  assert.throws(() => verifyIssueCredentialOverlay(overlay(documents), ENVIRONMENT, ALLOCATION, DIGEST),
    /fenced to the staged allocation/);
});

test('rejects a workload credential that references another secret', () => {
  const documents = [credential(), handoffTlsSecret(),
    workload('agent').replace(credentialName, 'n-auth-someone-else'), workload('server')];
  assert.throws(() => verifyIssueCredentialOverlay(overlay(documents), ENVIRONMENT, ALLOCATION, DIGEST),
    /credential reference/);
});
