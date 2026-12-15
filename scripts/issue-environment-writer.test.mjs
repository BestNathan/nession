import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  ISSUE_ENVIRONMENT_RUNTIME_PATCH, ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT,
  assertIssueEnvironmentPool, normalizeIssueEnvironmentRuntimeKustomization,
  normalizeIssueEnvironmentRuntimeOverlay, planBoundCommentTransaction, planCommentTransaction, planQuiescence,
  planReconcileTransaction, retryingGithubReader, stageReleaseCredentialRevocations, verifyRenderInvariance,
} from './issue-environment-writer.mjs';
import { parseYamlDocuments } from './gitops-storage-contract.mjs';
import { bindIssueEnvironmentRelease, issueEnvironmentReleaseFence, planIssueEnvironmentReleaseStep } from './issue-environment-release.mjs';
import { readIssueEnvironmentReleaseObservations } from './issue-environment-release-observe.mjs';

const sha = 'a'.repeat(40);
const original = {
  plan: { action: 'deploy', target_sha: sha, request_id: 'github:comment:54', created_at: '2026-12-08T02:00:00Z' },
  issue: { number: 5028, state: 'open' },
};
const free = () => [{ environment_id: 'staging-01', state: 'free' }];

test('only measured environments can enter the trusted writer inventory', () => {
  assert.doesNotThrow(() => assertIssueEnvironmentPool({ schema_version: 1, slots: free() }));
  assert.doesNotThrow(() => assertIssueEnvironmentPool({ schema_version: 1, slots: [
    ...free(), { environment_id: 'staging-02', state: 'free' },
  ] }));
  assert.throws(() => assertIssueEnvironmentPool({ schema_version: 1, slots: [
    ...free(), { environment_id: 'staging-03', state: 'free' },
  ] }), /no approved Issue topology/);
});

test('a missing platform scope quarantines the slot without cleanup, scanning, or reallocation', async () => {
  const { slot } = planCommentTransaction(free(), original);
  const releasing = { ...slot, state: 'releasing', credential_digest: 'sha256:' + 'a'.repeat(64),
    revocation_digest: 'sha256:' + 'b'.repeat(64) };
  const slots = [releasing];
  const inputs = { pool: { schema_version: 1, slots }, gitopsRevision: sha, attemptId: 54 };
  const services = {
    observe: expected => readIssueEnvironmentReleaseObservations(expected, {
      kubectl: () => assert.fail('do not scan Kubernetes without a platform scope source'),
    }),
    readIssue: async number => ({ number, state: 'closed' }),
    readRetention: async () => assert.fail('no cleanup or evidence write while quarantined'),
  };
  const result = await planIssueEnvironmentReleaseStep(inputs, services);
  assert.deepEqual(result, { slots, slot: releasing, result: 'RELEASE_QUARANTINED' });
  assert.equal(result.slots, slots);
  assert.equal(planCommentTransaction(slots, { ...original, issue: { number: 123, state: 'open' } }).result, 'POOL_FULL');
  await assert.rejects(planIssueEnvironmentReleaseStep(inputs, {
    ...services, observe: async () => { throw new Error('wrong PV identity'); },
  }), /wrong PV identity/);
});

test('release retains an exact credential transition and cleanup receipt before freeing its slot', () => {
  const { slot } = planCommentTransaction(free(), original);
  const release = { ...slot, state: 'releasing', credential_digest: 'sha256:' + 'a'.repeat(64),
    revocation_digest: 'sha256:' + 'b'.repeat(64), release: {
      revision: sha, cleanup_attempt: 123, credential_attempt: 124,
      cleanup: { job_uid: 'cleanup-job', pod_uid: 'cleanup-pod' },
      superseded_jobs: [{ role: 'cleanup', name: 'previous-cleanup', uid: 'failed-job' }],
    } };
  const current = { schema_version: 1, slots: [release] };
  const fence = issueEnvironmentReleaseFence(release, 'c'.repeat(40));
  assert.equal(fence.release_revision, sha);
  assert.equal(fence.volume_name, 'nession-nfs-staging-server');
  const identity = { environment_id: slot.environment_id, owner_issue: slot.owner_issue,
    allocation_id: slot.allocation_id, release_revision: sha };
  const cleanup = { ...identity, ...release.release.cleanup, workloads_removed: true, data_reset: true };
  const transition = 'sha256:' + 'd'.repeat(64);
  const credentials = { ...identity, credential_transition_id: transition, cleanup_job_uid: cleanup.job_uid,
    cleanup_pod_uid: cleanup.pod_uid, job_uid: 'credential-job', pod_uid: 'credential-pod', access_revoked: true };
  const issue = { number: slot.owner_issue, state: 'closed' };
  const proof = { cleanup, credentials, expectedCredentialTransition: transition,
    retained: [{ execution_id: 'e'.repeat(64), source_sha: sha, gitops_revision: 'f'.repeat(40) }] };
  const completed = bindIssueEnvironmentRelease(current, issue, fence, proof);
  assert.deepEqual(completed.slots, free());
  assert.equal(completed.receipt.credential_transition_id, transition);
  assert.equal(completed.receipt.credential_job_uid, credentials.job_uid);
  assert.deepEqual(completed.receipt.superseded_jobs, release.release.superseded_jobs);
  assert.equal(completed.receipt.retained_deployments[0].execution_id, proof.retained[0].execution_id);
  assert.throws(() => bindIssueEnvironmentRelease(current, issue, fence, {
    ...proof, credentials: { ...credentials, cleanup_job_uid: 'another-job' },
  }), /credential receipt/);
  assert.throws(() => bindIssueEnvironmentRelease(current, issue, fence, {
    ...proof, credentials: { ...credentials, credential_transition_id: 'sha256:' + '0'.repeat(64) },
  }), /credential receipt/);
  assert.throws(() => bindIssueEnvironmentRelease(current, issue, fence, {
    ...proof, credentials: { ...credentials, job_uid: cleanup.job_uid },
  }), /credential receipt/);
  assert.throws(() => bindIssueEnvironmentRelease(current, issue, fence, {
    ...proof, cleanup: { ...cleanup, release_revision: 'd'.repeat(40) },
  }), /cleanup receipt/);
  assert.throws(() => bindIssueEnvironmentRelease(current, issue, fence, { ...proof, retained: undefined }),
    /retention receipt/);
  assert.throws(() => bindIssueEnvironmentRelease({ ...current, slots: completed.slots }, issue, fence, proof),
    /current releasing allocation/);
});

test('deploy reserves and fences one allocation before artifact work and replay', () => {
  const result = planCommentTransaction(free(), original);
  assert.equal(result.result, 'REQUESTED');
  assert.equal(result.slot.environment_id, 'staging-01');
  assert.equal(result.slot.intent.source_sha, sha);
  assert.equal(planCommentTransaction(result.slots, original).slot, result.slot);
  assert.equal(planCommentTransaction(result.slots, { ...original, issue: { number: 11, state: 'open' } }).result,
    'POOL_FULL');
  assert.throws(() => planCommentTransaction(result.slots, original, {
    snapshot: {}, allocation_id: 'a8b199f9-8eef-4332-8bea-018090c5fe91',
  }), /stale allocation/);
});

test('closed Issue recovery enters fenced release without making cleanup a success', async () => {
  const result = planCommentTransaction(free(), original);
  const closed = async number => ({ number, state: 'closed' });
  const reconciled = await planReconcileTransaction(result.slots, closed);
  assert.equal(reconciled.slots[0].state, 'releasing');
  assert.equal(reconciled.slots[0].allocation_id, result.slot.allocation_id);
  assert.equal((await planReconcileTransaction(reconciled.slots, closed)).slots, reconciled.slots);
  assert.throws(() => planCommentTransaction(reconciled.slots, original, {
    snapshot: {}, allocation_id: result.slot.allocation_id,
  }), /requires an allocated slot/);
  let reads = 0;
  const reopened = async number => ({ number, state: ++reads === 1 ? 'closed' : 'open' });
  assert.equal((await planReconcileTransaction(result.slots, reopened)).slots, result.slots);
});

test('released Issue ownership keeps a durable command watermark across slot reuse', () => {
  const pool = { schema_version: 1, slots: free() };
  const requested = planBoundCommentTransaction(pool, original);
  assert.equal(planBoundCommentTransaction({ ...pool, ...requested }, original).slot, requested.slot);
  const released = { ...pool, last_requests: requested.last_requests };
  assert.throws(() => planBoundCommentTransaction(released, original), /stale/);
  const later = { ...original, plan: { ...original.plan, request_id: 'github:comment:55' } };
  const fresh = planBoundCommentTransaction(released, later);
  assert.notEqual(fresh.slot.allocation_id, requested.slot.allocation_id);
  assert.throws(() => planBoundCommentTransaction({ ...pool, ...fresh }, original), /stale/);
});

test('close and reopen between sweeps fences the prior allocation until cleanup', async () => {
  const requested = planCommentTransaction(free(), original);
  const reopened = {
    ...original,
    plan: { action: 'acquire', request_id: 'github:comment:55', created_at: '2026-12-08T04:01:00Z' },
    issue_epoch: '2026-12-08T04:00:00Z',
  };
  assert.throws(() => planCommentTransaction(requested.slots, { ...original, issue_epoch: reopened.issue_epoch }, {
    snapshot: {}, allocation_id: requested.slot.allocation_id,
  }), /previous Issue lifecycle/);
  assert.equal(planCommentTransaction(requested.slots, reopened).slot.state, 'releasing');
  const reconciled = await planReconcileTransaction(requested.slots,
    async number => ({ number, state: 'open' }), async () => reopened.issue_epoch);
  assert.equal(reconciled.slots[0].allocation_id, requested.slot.allocation_id);
  assert.equal(planCommentTransaction(reconciled.slots, reopened).result, 'RELEASING');
  const next = planCommentTransaction(free(), reopened);
  assert.notEqual(next.slot.allocation_id, requested.slot.allocation_id);
  assert.equal(next.slot.issue_epoch, reopened.issue_epoch);
});

test('release verifies retained proof and can quiesce a failed or interrupted deployment', async () => {
  const { slot } = planCommentTransaction(free(), original);
  const pending = { ...slot, state: 'releasing', desired: { source_sha: sha }, desired_request_id: original.plan.request_id };
  const receipt = {
    record: { source_sha: sha },
    ownership: {
      issue_number: slot.owner_issue, environment_id: slot.environment_id,
      allocation_id: slot.allocation_id, request_id: original.plan.request_id,
    },
  };
  assert.deepEqual(await planQuiescence([pending], async () => []), [slot.environment_id]);
  assert.deepEqual(await planQuiescence([pending], async () => [receipt]), [slot.environment_id]);
  await assert.rejects(planQuiescence([pending], async () => { throw new Error('unverified Store'); }), /unverified Store/);
  assert.deepEqual(await planQuiescence([slot, { ...pending, desired: undefined }],
    async () => assert.fail('no deployment should require evidence')), [slot.environment_id]);
});

test('release stages one revocation for the current allocation and retains both credential fences', () => {
  const { slot } = planCommentTransaction(free(), original);
  const credential_digest = 'sha256:' + 'a'.repeat(64);
  const revocation_digest = 'sha256:' + 'b'.repeat(64);
  const releasing = { ...slot, state: 'releasing', credential_digest };
  const staged = { path: 'sealed-auth.yaml', digest: revocation_digest };
  const stage = options => {
    assert.deepEqual(options, { environmentId: slot.environment_id, allocationId: slot.allocation_id, revokeDigest: credential_digest });
    return staged;
  };
  const prepared = stageReleaseCredentialRevocations([releasing], [slot.environment_id], stage);
  assert.deepEqual(prepared.slots, [{ ...releasing, revocation_digest }]);
  assert.deepEqual(prepared.revocations, [{ ...staged, environment_id: slot.environment_id,
    allocation_id: slot.allocation_id }]);
  assert.equal(stageReleaseCredentialRevocations(prepared.slots, [slot.environment_id],
    () => assert.fail('retry must preserve the existing staged revocation')).slots, prepared.slots);
  assert.throws(() => stageReleaseCredentialRevocations([slot], [slot.environment_id], stage), /exact releasing/);
  assert.throws(() => stageReleaseCredentialRevocations([releasing], [slot.environment_id],
    () => ({ ...staged, digest: credential_digest })), /fresh placeholder/);
});

test('release reads retry only bounded fetch transport failures', async () => {
  const transient = () => new TypeError('fetch failed');
  const seen = [];
  const recovered = retryingGithubReader(async endpoint => {
    seen.push(endpoint);
    if (seen.length < 3) throw transient();
    return { endpoint };
  });
  assert.deepEqual(await recovered('git/ref/heads/gitops'), { endpoint: 'git/ref/heads/gitops' });
  assert.equal(seen.length, 3);

  let attempts = 0;
  await assert.rejects(() => retryingGithubReader(async () => {
    attempts += 1;
    throw transient();
  })('issues/5028'), /fetch failed/);
  assert.equal(attempts, 3);

  attempts = 0;
  await assert.rejects(() => retryingGithubReader(async () => {
    attempts += 1;
    throw new Error('GitHub read failed: issues/5028 (404)');
  })('issues/5028'), /\(404\)/);
  assert.equal(attempts, 1);

  assert.throws(() => retryingGithubReader('not a reader'), /retry policy/);
  assert.throws(() => retryingGithubReader(async () => {}, { attempts: 0 }), /retry policy/);
});

test('a selective apply may move only updated PodTemplates and must scope identity annotations', () => {
  const sha = 'a'.repeat(40);
  const config = 'sha256:' + 'b'.repeat(64);
  const tag = (role) => role + '-snapshot-' + sha + '-' + 'b'.repeat(64);
  const digest = (role) => 'sha256:' + (role === 'server' ? '1' : role === 'agent' ? '2' : '3').repeat(64);
  const transaction = {
    slot: {
      environment_id: 'staging-01',
      desired: {
        updated_roles: ['server'],
        components: Object.fromEntries(['agent', 'server', 'ui'].map((role) => [role, {
          source_sha: sha, build_config_digest: config,
          image_tag: tag(role), image_digest: digest(role),
        }])),
      },
    },
  };
  const deployment = (role, image, { templateAnnotations = {}, templateEnv = [] } = {}) => ({
    apiVersion: 'apps/v1',
    kind: 'Deployment',
    metadata: {
      name: 'nession-' + role + '-staging-01-isolated',
      namespace: 'nession',
      annotations: { 'nession.dev/snapshot-artifact-id': '900' },
    },
    spec: {
      replicas: 1,
      template: {
        metadata: {
          annotations: { 'nession.dev/slot-workload': 'true', ...templateAnnotations },
          labels: { env: 'staging-01-isolated' },
        },
        spec: {
          containers: [{ name: 'nession-' + role, image, env: templateEnv }],
          serviceAccountName: 'nession-slot-staging-01-isolated',
        },
      },
    },
  });
  const render = (images, options = {}) => ['agent', 'server', 'ui']
    .map((role) => deployment(role, images[role], options[role]));
  const oldImages = {
    agent: 'ghcr.io/bestnathan/nession:' + tag('agent') + '@' + '4'.repeat(64),
    server: 'ghcr.io/bestnathan/nession:' + tag('server') + '@' + '4'.repeat(64),
    ui: 'ghcr.io/bestnathan/nession:' + tag('ui') + '@' + '4'.repeat(64),
  };
  const newImages = {
    ...oldImages,
    server: 'ghcr.io/bestnathan/nession:' + tag('server') + '@' + digest('server'),
  };
  const before = render(oldImages);
  const after = render(newImages);

  assert.doesNotThrow(() => verifyRenderInvariance(transaction, before, after));
  // Deployment-level identity annotations are allowed; PodTemplate ones are not.
  const leaking = render(newImages);
  leaking[2].spec.template.metadata.annotations['nession.dev/updated-roles'] = 'server';
  assert.throws(() => verifyRenderInvariance(transaction, before, leaking),
    /PodTemplate carries the deployment identity annotation nession\.dev\/updated-roles/);
  // A retained role's PodTemplate must be byte-identical.
  const drifted = render(newImages, { agent: { templateEnv: [{ name: 'EXTRA', value: '1' }] } });
  assert.throws(() => verifyRenderInvariance(transaction, before, drifted),
    /retained agent PodTemplate changed during a selective apply/);
  // The updated role's image must be exactly the desired component identity.
  const wrongImage = render({ ...newImages, server: oldImages.server });
  assert.throws(() => verifyRenderInvariance(transaction, before, wrongImage),
    /must change exactly one container image/);
  const wrongDigest = render({
    ...newImages,
    server: 'ghcr.io/bestnathan/nession:' + tag('server') + '@' + '9'.repeat(64),
  });
  assert.throws(() => verifyRenderInvariance(transaction, before, wrongDigest),
    /does not match the desired component/);
  // The updated template may not change beyond its image.
  const extraEnv = render(newImages, { server: { templateEnv: [{ name: 'EXTRA', value: '1' }] } });
  assert.throws(() => verifyRenderInvariance(transaction, before, extraEnv),
    /updated server PodTemplate changed beyond its image/);
  // Only role-selective applies render-prove retained PodTemplates.
  assert.throws(() => verifyRenderInvariance({
    slot: { environment_id: 'staging-01', desired: { updated_roles: [] } },
  }, before, after), /requires a role-selective deploy/);
});


const handoffOverlay = [
  'apiVersion: kustomize.config.k8s.io/v1beta1',
  'kind: Kustomization',
  '',
  'namespace: nession',
  'nameSuffix: -staging-01-isolated',
  '',
  'resources:',
  '- ../../../base/nession',
  '',
  'images:',
  '- name: ghcr.io/bestnathan/nession-server',
  '  newName: ghcr.io/bestnathan/nession',
  '  newTag: server-snapshot-' + 'a'.repeat(40) + '-' + 'b'.repeat(64),
  '',
  'patches:',
  '- path: patch-agent.yaml',
  '- path: patch-server.yaml',
  '- path: patch-agent-handoff.yaml',
  '- path: patch-server-handoff-rolling.yaml',
  '- path: credential-references.yaml',
  'commonAnnotations:',
  '  nession.dev/snapshot-artifact-id: "1"',
  '',
].join('\n');

test('trusted apply normalizes pooled staging-01 handoff overlay to single-writer runtime', () => {
  const normalized = normalizeIssueEnvironmentRuntimeKustomization(handoffOverlay);
  assert.equal(normalized.changed, true);
  assert.equal(normalized.text.includes('patch-agent-handoff.yaml'), false);
  assert.equal(normalized.text.includes('patch-server-handoff-rolling.yaml'), false);
  assert.equal(normalized.text.match(/- path: issue-environment-server-runtime\.yaml/g)?.length, 1);
  assert.match(normalized.text,
    /- path: patch-agent\.yaml\n- path: patch-server\.yaml\n- path: credential-references\.yaml\n- path: issue-environment-server-runtime\.yaml\ncommonAnnotations:/);
  assert.match(normalized.text, /\n  nession\.dev\/snapshot-artifact-id: "1"\n$/);

  // The generated runtime patch carries only the truthful HTTP readiness probe
  // for the Server container and no cooperative-handoff runtime fields.
  const patch = parseYamlDocuments(ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT)[0];
  assert.equal(patch.kind, 'Deployment');
  assert.equal(patch.metadata?.name, 'nession-server');
  assert.deepEqual(patch.spec?.template?.spec?.containers, [{
    name: 'nession-server',
    readinessProbe: {
      httpGet: { path: '/api/ready', port: '10080', scheme: 'HTTP' },
      initialDelaySeconds: '1', periodSeconds: '2', failureThreshold: '2',
    },
  }]);
  assert.match(ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT, /\n\s+port: 10080\n/);
  assert.match(ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT, /\n\s+initialDelaySeconds: 1\n/);
  assert.match(ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT, /\n\s+periodSeconds: 2\n/);
  assert.match(ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT, /\n\s+failureThreshold: 2\n/);
  assert.equal(ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT.includes('lifecycle'), false);
  assert.equal(ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT.includes('RUNTIME_HANDOFF'), false);
  assert.equal(ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT.includes('startupProbe'), false);

  // A second pass over the normalized overlay is byte-identical and adds no
  // duplicate runtime patch entry.
  const again = normalizeIssueEnvironmentRuntimeKustomization(normalized.text);
  assert.deepEqual(again, { changed: false, text: normalized.text });

  // Overlays that never carried the rehearsal patches are untouched.
  const plain = handoffOverlay
    .replace('- path: patch-agent-handoff.yaml\n', '')
    .replace('- path: patch-server-handoff-rolling.yaml\n', '');
  assert.deepEqual(normalizeIssueEnvironmentRuntimeKustomization(plain), { changed: false, text: plain });

  // A partial stale entry is removed and the runtime patch is still added once.
  const partial = handoffOverlay.replace('- path: patch-agent-handoff.yaml\n', '');
  const partialNormalized = normalizeIssueEnvironmentRuntimeKustomization(partial);
  assert.equal(partialNormalized.changed, true);
  assert.equal(partialNormalized.text.includes('patch-server-handoff-rolling.yaml'), false);
  assert.equal(partialNormalized.text.match(/- path: issue-environment-server-runtime\.yaml/g)?.length, 1);

  // Relative handoff entries are recognized and removed like exact names.
  const relative = handoffOverlay
    .replace('- path: patch-agent-handoff.yaml', '- path: ./patch-agent-handoff.yaml');
  const relativeNormalized = normalizeIssueEnvironmentRuntimeKustomization(relative);
  assert.equal(relativeNormalized.changed, true);
  assert.equal(relativeNormalized.text.includes('patch-agent-handoff.yaml'), false);
  assert.equal(relativeNormalized.text.includes('patch-server-handoff-rolling.yaml'), false);

  // An overlay already carrying the runtime patch updates without duplication.
  const existingRuntime = handoffOverlay
    .replace('- path: patch-server-handoff-rolling.yaml',
      '- path: issue-environment-server-runtime.yaml');
  const existingNormalized = normalizeIssueEnvironmentRuntimeKustomization(existingRuntime);
  assert.equal(existingNormalized.changed, true);
  assert.equal(existingNormalized.text.includes('patch-agent-handoff.yaml'), false);
  assert.equal(existingNormalized.text.match(/- path: issue-environment-server-runtime\.yaml/g)?.length, 1);

  // Duplicate runtime entries fail closed even on a non-handoff overlay.
  const duplicatedRuntime = handoffOverlay
    .replace('- path: patch-agent-handoff.yaml\n', '')
    .replace('- path: patch-server-handoff-rolling.yaml\n', '')
    .replace('- path: credential-references.yaml\n',
      '- path: credential-references.yaml\n' +
      '- path: issue-environment-server-runtime.yaml\n' +
      '- path: issue-environment-server-runtime.yaml\n');
  assert.throws(() => normalizeIssueEnvironmentRuntimeKustomization(duplicatedRuntime),
    /duplicate Issue environment runtime patch entry/);

  // A handoff reference outside the normalized patches section fails closed.
  assert.throws(() => normalizeIssueEnvironmentRuntimeKustomization(
    'resources:\n- ../../../base/nession\npatchesStrategicMerge:\n- patch-agent-handoff.yaml\n'),
  /unhandled cooperative handoff patch reference/);
  assert.throws(() => normalizeIssueEnvironmentRuntimeKustomization(
    'patchesJson6902:\n- target: {kind: Deployment}\n  path: patch-agent-handoff.yaml\n'),
  /unhandled cooperative handoff patch reference/);
});

test('overlay normalization writes one canonical runtime patch and skips non-handoff overlays', () => {
  const root = mkdtempSync(join(tmpdir(), 'nession-handoff-overlay-'));
  try {
    const overlayPath = 'environments/staging-01/shared-rwx/kustomization.yaml';
    const patchPath = 'environments/staging-01/shared-rwx/' + ISSUE_ENVIRONMENT_RUNTIME_PATCH;
    mkdirSync(join(root, overlayPath, '..'), { recursive: true });
    writeFileSync(join(root, overlayPath), handoffOverlay);
    const first = normalizeIssueEnvironmentRuntimeOverlay(root, 'staging-01');
    assert.deepEqual(first, {
      changed: true, overlay_path: overlayPath, runtime_patch_path: patchPath,
    });
    assert.equal(readFileSync(join(root, patchPath), 'utf8'), ISSUE_ENVIRONMENT_RUNTIME_PATCH_CONTENT);
    assert.equal(readFileSync(join(root, overlayPath), 'utf8').includes('patch-agent-handoff.yaml'), false);
    const second = normalizeIssueEnvironmentRuntimeOverlay(root, 'staging-01');
    assert.deepEqual(second, { changed: false, overlay_path: overlayPath, runtime_patch_path: null });

    const other = mkdtempSync(join(tmpdir(), 'nession-plain-overlay-'));
    try {
      mkdirSync(join(other, overlayPath, '..'), { recursive: true });
      const plain = handoffOverlay
        .replace('- path: patch-agent-handoff.yaml\n', '')
        .replace('- path: patch-server-handoff-rolling.yaml\n', '');
      writeFileSync(join(other, overlayPath), plain);
      assert.deepEqual(normalizeIssueEnvironmentRuntimeOverlay(other, 'staging-01'), {
        changed: false, overlay_path: overlayPath, runtime_patch_path: null,
      });
      assert.equal(readFileSync(join(other, overlayPath), 'utf8'), plain);
      assert.throws(() => readFileSync(join(other, patchPath), 'utf8'), /ENOENT/);
    } finally {
      rmSync(other, { recursive: true, force: true });
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
