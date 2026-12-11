// Issue slot credentials are generated and strictly sealed inside the
// existing trusted GitOps writer. Plaintext never leaves the child stdin.
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { constants, lstatSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { pathToFileURL } from 'node:url';
import {
  createPlainSecret, getTarget, validatePublicCert, validateSealedTarget,
} from './ci/seal-gitops-secret.mjs';
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { parseYamlDocuments } from './gitops-storage-contract.mjs';
import { issueSlotCredentialBaseName, verifyIssueWorkloadCredential } from './issue-environment-contract.mjs';

const secretName = 'NESSION_ISSUE_SLOT_AUTH';
const safeWriteFlags = constants.O_CREAT | constants.O_TRUNC | constants.O_WRONLY | constants.O_NOFOLLOW;

function credentialTarget(slot, allocationId) {
  const registration = getTarget(slot.environment_id, secretName);
  return { ...registration, name: issueSlotCredentialBaseName(allocationId) + slot.name_suffix };
}

function sealCredential(secret, certificate) {
  const directory = mkdtempSync(join(tmpdir(), 'nession-issue-seal.'));
  const file = join(directory, 'controller-certificate.pem');
  try {
    writeFileSync(file, certificate, { mode: 0o600 });
    const sealed = execFileSync(join(process.env.RUNNER_TEMP, 'kubeseal'),
      ['--cert', file, '--scope', 'strict', '--format', 'json'], {
        input: JSON.stringify(secret), encoding: 'utf8', timeout: 15000, maxBuffer: 131072,
        stdio: ['pipe', 'pipe', 'pipe'],
      });
    return JSON.parse(sealed);
  } catch {
    throw new Error('failed to strictly seal the registered nonproduction Issue credential');
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
}

export function stageIssueSlotCredential({ gitopsRoot, environmentId, allocationId, certificate, revokeDigest, seal = sealCredential }) {
  const slot = requireIssueEnvironmentTopology(environmentId);
  const baseName = issueSlotCredentialBaseName(allocationId);
  validatePublicCert(certificate);
  const target = credentialTarget(slot, allocationId);
  const file = join(gitopsRoot, target.resource);
  try {
    if (!lstatSync(file).isFile()) throw new Error('registered Issue slot credential must be a regular GitOps file');
  } catch (error) {
    if (error.code !== 'ENOENT' || revokeDigest !== undefined) throw error;
  }
  if (revokeDigest !== undefined) {
    const active = JSON.parse(readFileSync(file, 'utf8'));
    const metadata = active.spec?.template?.metadata;
    if (active.metadata?.name !== baseName || active.metadata?.namespace !== target.namespace ||
        metadata?.name !== target.name || metadata?.namespace !== target.namespace ||
        metadata?.annotations?.['nession.dev/allocation-id'] !== allocationId ||
        metadata?.annotations?.['nession.dev/credential-digest'] !== revokeDigest) {
      throw new Error('cannot revoke a credential outside the exact active allocation');
    }
  }

  const token = randomBytes(32).toString('hex');
  const secret = createPlainSecret(slot.environment_id, secretName, token);
  secret.metadata.name = target.name;
  const sealed = validateSealedTarget(seal(secret, certificate), target);
  if (Object.keys(sealed).some(field => !['apiVersion', 'kind', 'metadata', 'spec'].includes(field)) ||
      sealed.data || sealed.stringData) throw new Error('unexpected plaintext or fields in sealed Issue credential');
  // Reconstruct the exact ciphertext-only manifest. The overlay supplies its
  // suffix, but strict sealing uses the final deployed name.
  const digest = 'sha256:' + createHash('sha256').update(token).digest('hex');
  const document = {
    apiVersion: sealed.apiVersion, kind: sealed.kind,
    metadata: { name: baseName, namespace: slot.namespace },
    spec: {
      encryptedData: { [target.key]: sealed.spec.encryptedData[target.key] },
      template: {
        type: target.type,
        metadata: {
          name: target.name, namespace: slot.namespace,
          annotations: { 'nession.dev/allocation-id': allocationId, 'nession.dev/credential-digest': digest },
        },
      },
    },
  };
  writeFileSync(file, JSON.stringify(document, null, 2) + '\n', { flag: safeWriteFlags });
  if (revokeDigest !== undefined) return { path: target.resource, digest };

  // The old Secret cannot satisfy a new Pod while the new ciphertext is
  // reconciling. Keep the same reference on same-Issue redeployments.
  const references = [
    ['agent', 'AGENT_AUTH_TOKEN'], ['server', 'SERVER_AUTH_TOKEN'],
  ].map(([role, envName]) => ({
    apiVersion: 'apps/v1', kind: 'Deployment', metadata: { name: 'nession-' + role },
    spec: { template: { spec: { containers: [{
      name: 'nession-' + role,
      env: [{ name: envName, valueFrom: { secretKeyRef: { name: target.name, key: target.key } } }],
    }] } } },
  }));
  const referencePath = dirname(target.resource) + '/credential-references.yaml';
  writeFileSync(join(gitopsRoot, referencePath), references
    .map(reference => JSON.stringify(reference, null, 2)).join('\n---\n') + '\n', { flag: safeWriteFlags });
  return { path: target.resource, reference_path: referencePath, digest };
}

export function verifyIssueCredentialOverlay(yaml, environmentId, allocationId, digest, { releasing = false } = {}) {
  const slot = requireIssueEnvironmentTopology(environmentId);
  const target = credentialTarget(slot, allocationId);
  const resources = parseYamlDocuments(yaml);
  // The staged slot credential is identified by its registered target, not by
  // being the overlay's only SealedSecret: an overlay may also carry unrelated
  // sealed material (for example the cooperative-handoff TLS key pair). Each
  // such secret stays outside this fence; the slot credential itself must
  // still match the exact target, allocation and digest.
  const sealed = resources.filter(item => item.kind === 'SealedSecret' &&
    item.metadata?.name === target.name && item.metadata?.namespace === target.namespace);
  if (sealed.length !== 1 || !/^sha256:[a-f0-9]{64}$/.test(digest ?? ''))
    throw new Error('require the staged credential for this allocation');
  validateSealedTarget(sealed[0], target);
  const annotations = sealed[0].spec.template?.metadata?.annotations;
  if (annotations?.['nession.dev/allocation-id'] !== allocationId ||
      annotations?.['nession.dev/credential-digest'] !== digest)
    throw new Error('rendered Issue credential is not fenced to the staged allocation');
  if (releasing) {
    for (const role of ['agent', 'server', 'ui']) {
      const workloads = resources.filter(item => item.kind === 'Deployment' &&
        item.metadata?.name === 'nession-' + role + slot.name_suffix && item.metadata?.namespace === slot.namespace);
      if (workloads.length !== 1 || ![0, '0'].includes(workloads[0].spec?.replicas))
        throw new Error('credential revocation requires zero desired replicas for the Issue slot');
    }
  }
  for (const role of ['agent', 'server']) {
    const workloads = resources.filter(item => item.kind === 'Deployment' &&
      item.metadata?.name === 'nession-' + role + slot.name_suffix && item.metadata?.namespace === slot.namespace);
    const containers = workloads[0]?.spec?.template?.spec?.containers?.filter(container => container.name === 'nession-' + role);
    if (workloads.length !== 1 || containers?.length !== 1)
      throw new Error('rendered Issue credential role is missing or ambiguous');
    verifyIssueWorkloadCredential(containers[0], role, allocationId, slot);
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [transaction, environment, ...extra] = process.argv.slice(2);
  if (!transaction || extra.length) throw new Error('usage: issue-environment-credential.mjs TRANSACTION.json [RELEASING_ENVIRONMENT] < RENDERED.yaml');
  const { slot, revocations } = JSON.parse(readFileSync(transaction, 'utf8'));
  if (environment) {
    const revoked = revocations.find(entry => entry.environment_id === environment);
    if (!revoked) throw new Error('require an exact staged revocation for the environment');
    verifyIssueCredentialOverlay(readFileSync(0, 'utf8'), environment, revoked.allocation_id, revoked.digest, { releasing: true });
  } else {
    verifyIssueCredentialOverlay(readFileSync(0, 'utf8'), slot.environment_id, slot.allocation_id, slot.credential_digest);
  }
}
