'use strict';
// Local negative/positive tests for the SC-03 option-1 verifier. These run
// with `node --test` and never touch the network: every public read is
// injected, so the tests prove the verifier's own discovery, re-validation and
// coexistence logic rather than the availability of the live store.
const test = require('node:test');
const assert = require('node:assert/strict');

const {
  SLOT_OVERLAY,
  parseKustomization,
  imageForRole,
  completedSlot,
  verifyStagingOverlay,
  verifySlotOverlay,
  discoverSlotWitness,
  verifySlot,
  verifyCoexistence,
} = require('./verify.cjs');

const TARGET = 'a'.repeat(40);
const SLOT_SHA = '8'.repeat(40); // the slot deployment's own source SHA
const AGENT_SHA = '1d760199e38803f0cf3c3552ad794f87ae25b4a6';
const STORE_REV = 'b'.repeat(40);
const STAGING_REV = 'c'.repeat(40);
const SLOT_REV = 'd'.repeat(40);
const SHARED_REV = 'e'.repeat(40);
const BUILD = 'f'.repeat(64);
const ALLOCATION = 'd33cb977-a4c7-477f-bea9-40f4bd9800b2';
const OTHER_ALLOCATION = '0b3b6d5e-58a6-4a18-9b0b-6f6d8f7e6d11';
const digest = (n) => 'sha256:' + n.repeat(64);
const SLOT = Object.freeze({
  status: 'complete',
  issue_number: 5317,
  allocation_id: ALLOCATION,
  source_sha: SLOT_SHA,
});

function slotItem(overrides = {}) {
  return {
    environment_id: 'staging-01',
    source_sha: SLOT_SHA,
    observed_at: '2026-12-11T10:00:00Z',
    status: 'Attested',
    issue_deployment: {
      issue_number: 5317,
      allocation_id: ALLOCATION,
      request_id: 'request-1',
      gitops_revision: SLOT_REV,
    },
    components: [
      { role: 'agent', source_sha: AGENT_SHA },
      { role: 'server', source_sha: SLOT_SHA },
      { role: 'ui', source_sha: AGENT_SHA },
    ],
    images: [
      { role: 'agent', tag: 'agent-snapshot-' + AGENT_SHA + '-' + BUILD,
        digest: digest('6'), pinned_digest: digest('6') },
      { role: 'server', tag: 'server-snapshot-' + SLOT_SHA + '-' + BUILD,
        digest: digest('7'), pinned_digest: digest('7') },
      { role: 'ui', tag: 'ui-snapshot-' + AGENT_SHA + '-' + BUILD,
        digest: digest('8'), pinned_digest: digest('8') },
    ],
    role_contract: {
      roles: ['agent', 'server', 'ui'],
      overlays: [SLOT_OVERLAY],
    },
    ...overrides,
  };
}

function slotWitness(item, { gitopsRevision = SLOT_REV, execution_id = '3'.repeat(64) } = {}) {
  return {
    revision: STORE_REV,
    index: { gitops_revision: gitopsRevision },
    stored: { item, execution_id, record_path: 'runs/x' },
  };
}

function stagingOverlay({ digests, source = TARGET, build = BUILD,
  nameSuffix = '-staging' } = {}) {
  const lines = [
    'apiVersion: kustomize.config.k8s.io/v1beta1',
    'kind: Kustomization',
    '',
    '# Shared staging overlay.',
    'namespace: nession',
    '',
    'nameSuffix: ' + nameSuffix,
    '',
    'images:',
  ];
  for (const role of ['agent', 'server', 'ui']) {
    lines.push('- digest: ' + digests[role]);
    lines.push('  name: ghcr.io/bestnathan/nession-' + role);
    lines.push('  newName: ghcr.io/bestnathan/nession');
    lines.push('  newTag: ' + role + '-snapshot-' + source + '-' + build);
  }
  lines.push('', 'patches:', '- path: patches/resources.yaml', '');
  return lines.join('\n');
}

function slotOverlay(images, { nameSuffix = '-staging-01-isolated' } = {}) {
  const lines = [
    'apiVersion: kustomize.config.k8s.io/v1beta1',
    'kind: Kustomization',
    'namespace: nession',
    'nameSuffix: ' + nameSuffix,
    '',
    '# Reuse the running legacy lane source as the bootstrap baseline.',
    'images:',
  ];
  for (const image of images) {
    lines.push('- digest: ' + (image.pinned_digest ?? image.digest));
    lines.push('  name: ghcr.io/bestnathan/nession-' + image.role);
    lines.push('  newName: ghcr.io/bestnathan/nession');
    lines.push('  newTag: ' + image.tag);
  }
  lines.push('');
  return lines.join('\n');
}

function baseSnapshot(overrides = {}) {
  return {
    environment_id: 'staging',
    deployed_source_sha: TARGET,
    gitops_revision: STAGING_REV,
    attestation_execution_id: '9'.repeat(64),
    roles: ['agent', 'server', 'ui'],
    image_digests: { agent: digest('1'), server: digest('2'), ui: digest('3') },
    producer: {
      kind: 'nession_snapshot_build_source',
      source_sha: TARGET,
      head_branch: 'main',
      head_sha: '2'.repeat(40),
      artifact_digest: digest('4'),
      build_config_digest: digest('5'),
      artifact_id: 123,
      run_id: 456,
      run_attempt: 1,
    },
    remote_samples: 3,
    observed_workloads: ['agent', 'server', 'ui'].map((role, index) => ({
      role,
      ready: true,
      generation: 7,
      observed_generation: 7,
      digest: digest(String(index + 1)),
    })),
    ...overrides,
  };
}

function fileContent(text) {
  return { encoding: 'base64', content: Buffer.from(text).toString('base64') };
}

function gitopsApi(files, { compare = {} } = {}) {
  const reads = [];
  const api = async (resource) => {
    const compareMatch = /^compare\/([a-f0-9]{40})\.\.\.([a-f0-9]{40})\?per_page=1$/.exec(resource);
    if (compareMatch) {
      reads.push(resource);
      const base = compare[compareMatch[1] + '...' + compareMatch[2]];
      if (base === undefined) throw new Error('unexpected compare ' + resource);
      return { merge_base_commit: { sha: base } };
    }
    const contentMatch = /^contents\/([^?]+)\?ref=([a-f0-9]{40})$/.exec(resource);
    if (contentMatch && files[contentMatch[1]] !== undefined) {
      reads.push(resource);
      return fileContent(files[contentMatch[1]]);
    }
    throw new Error('unexpected API read ' + resource);
  };
  api.reads = reads;
  return api;
}

function coexistenceFiles(overrides = {}) {
  return {
    'environments/staging/nession/kustomization.yaml': stagingOverlay({
      digests: baseSnapshot().image_digests,
      build: '5'.repeat(64),
    }),
    [SLOT_OVERLAY]: slotOverlay(slotItem().images),
    ...overrides,
  };
}

async function discover(options) {
  return discoverSlotWitness({ slot: SLOT, ...options });
}

function indexFor({ runId, attempt = 1, recordPath, environment = 'staging-01' }) {
  return {
    schema_version: 1,
    mode: 'deployment',
    target_sha: SLOT_SHA,
    environment_id: environment,
    record: recordPath,
    source: {
      repository: 'BestNathan/nession',
      run_id: runId,
      run_attempt: attempt,
      head_sha: '7'.repeat(40),
    },
  };
}

function discoveryApi(listing, { revision = STORE_REV } = {}) {
  const expectedDirectory = 'indexes/by-sha/' + SLOT_SHA + '/deployment';
  return async (resource) => {
    if (resource === 'branches/acceptance-results') {
      return {
        name: 'acceptance-results',
        protected: true,
        commit: { sha: revision },
      };
    }
    const match = /^contents\/(.+)\?ref=([a-f0-9]{40})$/.exec(resource);
    if (match) {
      assert.equal(match[1], expectedDirectory);
      assert.equal(match[2], revision);
      return listing;
    }
    throw new Error('unexpected API read ' + resource);
  };
}

function storeReader(entries, { revision = STORE_REV } = {}) {
  const reads = [];
  const read = async (atRevision, path, options = {}) => {
    assert.equal(atRevision, revision);
    reads.push(path);
    if (!(path in entries)) {
      if (options.allowMissing) return null;
      throw new Error('unexpected store read ' + path);
    }
    return entries[path];
  };
  read.reads = reads;
  return read;
}

function authenticator(records, executions = {}) {
  const calls = [];
  const authenticate = async (request) => {
    calls.push(request);
    assert.ok(records[request.recordPath], 'authenticated an unknown record');
    return {
      stored: {
        item: records[request.recordPath],
        execution_id: executions[request.recordPath] ?? '3'.repeat(64),
        record_path: request.recordPath,
      },
    };
  };
  authenticate.calls = calls;
  return authenticate;
}

const INDEX_A = 'indexes/by-sha/' + SLOT_SHA + '/deployment/48653527944-1-staging-01.json';
const INDEX_B = 'indexes/by-sha/' + SLOT_SHA + '/deployment/48799000000-1-staging-01.json';
const RECORD_A = 'runs/2026-12-10/48653527944-1/deployment/staging-01.json';
const RECORD_B = 'runs/2026-12-11/48799000000-1/deployment/staging-01.json';

test('discovers the single witnessed slot deployment from the protected store', async () => {
  const recordA = slotItem({ issue_deployment: { issue_number: 5169,
    allocation_id: OTHER_ALLOCATION, request_id: 'request-old' } });
  const recordB = slotItem();
  const storeJson = storeReader({
    [INDEX_A]: indexFor({ runId: 48653527944, recordPath: RECORD_A }),
    [INDEX_B]: indexFor({ runId: 48799000000, recordPath: RECORD_B }),
    [RECORD_A]: recordA,
    [RECORD_B]: recordB,
  });
  const authenticate = authenticator({ [RECORD_A]: recordA, [RECORD_B]: recordB });
  const witness = await discover({
    api: discoveryApi([
      { name: '48653527944-1-staging-01.json', type: 'file' },
      { name: '48799000000-1-staging-01.json', type: 'file' },
      { name: 'notes.txt', type: 'file' },
    ]),
    storeJson,
    assertDeploymentRecord: authenticate,
  });
  assert.equal(witness.revision, STORE_REV);
  assert.equal(witness.stored.item.issue_deployment.issue_number, 5317);
  assert.equal(authenticate.calls.length, 1);
  assert.equal(authenticate.calls[0].headSha, SLOT_SHA);
  assert.equal(authenticate.calls[0].environment, 'staging-01');
  assert.equal(authenticate.calls[0].issueNumber, 5317);
  assert.equal(authenticate.calls[0].revision, STORE_REV);
});

test('rejects when no deployment names the pinned slot allocation', async () => {
  const recordA = slotItem({ issue_deployment: { issue_number: 5169,
    allocation_id: OTHER_ALLOCATION, request_id: 'request-old' } });
  await assert.rejects(discover({
    api: discoveryApi([{ name: '48653527944-1-staging-01.json' }]),
    storeJson: storeReader({
      [INDEX_A]: indexFor({ runId: 48653527944, recordPath: RECORD_A }),
      [RECORD_A]: recordA,
    }),
    assertDeploymentRecord: authenticator({ [RECORD_A]: recordA }),
  }), /no staging-01 deployment record exists for Issue 5317/);
});

test('fails closed when two witnessed records disagree about their images', async () => {
  const first = slotItem();
  const second = slotItem({
    observed_at: '2026-12-11T12:00:00Z',
    images: slotItem().images.map((image) => ({
      ...image, digest: digest('9'), pinned_digest: digest('9'),
    })),
  });
  const storeJson = storeReader({
    [INDEX_A]: indexFor({ runId: 48653527944, recordPath: RECORD_A }),
    [INDEX_B]: indexFor({ runId: 48799000000, recordPath: RECORD_B }),
    [RECORD_A]: first,
    [RECORD_B]: second,
  });
  await assert.rejects(discover({
    api: discoveryApi([
      { name: '48653527944-1-staging-01.json' },
      { name: '48799000000-1-staging-01.json' },
    ]),
    storeJson,
    assertDeploymentRecord: authenticator({
      [RECORD_A]: first, [RECORD_B]: second,
    }),
  }), /ambiguous across 2 image identities/);
});

test('picks the newest agreeing re-attestation', async () => {
  const older = slotItem({ observed_at: '2026-12-11T10:00:00Z' });
  const newer = slotItem({ observed_at: '2026-12-11T12:00:00Z' });
  const witness = await discover({
    api: discoveryApi([
      { name: '48653527944-1-staging-01.json' },
      { name: '48799000000-1-staging-01.json' },
    ]),
    storeJson: storeReader({
      [INDEX_A]: indexFor({ runId: 48653527944, recordPath: RECORD_A }),
      [INDEX_B]: indexFor({ runId: 48799000000, recordPath: RECORD_B }),
      [RECORD_A]: older,
      [RECORD_B]: newer,
    }),
    assertDeploymentRecord: authenticator({
      [RECORD_A]: older, [RECORD_B]: newer,
    }, {
      [RECORD_A]: '3'.repeat(64), [RECORD_B]: '4'.repeat(64),
    }),
  });
  assert.equal(witness.stored.item.observed_at, '2026-12-11T12:00:00Z');
  assert.equal(witness.stored.execution_id, '4'.repeat(64));
});

test('fails closed when two executions claim the same newest observation time', async () => {
  const first = slotItem();
  const second = slotItem();
  await assert.rejects(discover({
    api: discoveryApi([
      { name: '48653527944-1-staging-01.json' },
      { name: '48799000000-1-staging-01.json' },
    ]),
    storeJson: storeReader({
      [INDEX_A]: indexFor({ runId: 48653527944, recordPath: RECORD_A }),
      [INDEX_B]: indexFor({ runId: 48799000000, recordPath: RECORD_B }),
      [RECORD_A]: first,
      [RECORD_B]: second,
    }),
    assertDeploymentRecord: authenticator({
      [RECORD_A]: first, [RECORD_B]: second,
    }, {
      [RECORD_A]: '3'.repeat(64), [RECORD_B]: '4'.repeat(64),
    }),
  }), /ambiguous at one observation time/);
});

test('verifies the stored execution identity rather than an attestation item field', async () => {
  const item = slotItem();
  assert.equal(item.execution_id, undefined);
  const witness = await discover({
    api: discoveryApi([{ name: '48799000000-1-staging-01.json' }]),
    storeJson: storeReader({
      [INDEX_B]: indexFor({ runId: 48799000000, recordPath: RECORD_B }),
      [RECORD_B]: item,
    }),
    assertDeploymentRecord: authenticator({ [RECORD_B]: item }),
  });
  assert.ok(await verifySlot(TARGET, [], {
    slot: SLOT,
    api: discoveryApi([{ name: '48799000000-1-staging-01.json' }]),
    storeJson: storeReader({
      [INDEX_B]: indexFor({ runId: 48799000000, recordPath: RECORD_B }),
      [RECORD_B]: item,
    }),
    assertDeploymentRecord: authenticator({ [RECORD_B]: item }),
  }));
  assert.equal(witness.stored.execution_id, '3'.repeat(64));
});

test('rejects a stored witness without a canonical execution identity', async () => {
  const item = slotItem();
  const authenticate = async () => ({
    stored: { item, execution_id: '', record_path: RECORD_B },
  });
  await assert.rejects(verifySlot(TARGET, [], {
    slot: SLOT,
    api: discoveryApi([{ name: '48799000000-1-staging-01.json' }]),
    storeJson: storeReader({
      [INDEX_B]: indexFor({ runId: 48799000000, recordPath: RECORD_B }),
      [RECORD_B]: item,
    }),
    assertDeploymentRecord: authenticate,
  }), /^AssertionError.*|regular expression/);
});

test('does not bind the witness to the target commit wall clock', async () => {
  const old = slotItem({ observed_at: '2020-01-01T00:00:00Z' });
  const witness = await discover({
    api: discoveryApi([{ name: '48799000000-1-staging-01.json' }]),
    storeJson: storeReader({
      [INDEX_B]: indexFor({ runId: 48799000000, recordPath: RECORD_B }),
      [RECORD_B]: old,
    }),
    assertDeploymentRecord: authenticator({ [RECORD_B]: old }),
  });
  const evidence = [];
  const verified = await verifySlot(TARGET, evidence, {
    slot: SLOT,
    api: discoveryApi([{ name: '48799000000-1-staging-01.json' }]),
    storeJson: storeReader({
      [INDEX_B]: indexFor({ runId: 48799000000, recordPath: RECORD_B }),
      [RECORD_B]: old,
    }),
    assertDeploymentRecord: authenticator({ [RECORD_B]: old }),
  });
  assert.equal(witness.stored.item.observed_at, '2020-01-01T00:00:00Z');
  assert.equal(verified.stored.item.source_sha, SLOT_SHA);
  assert.ok(evidence.some((item) => /different from shared staging/.test(item.value)));
});

test('requires the owned slot to stay on a different SHA than the target', async () => {
  await assert.rejects(verifySlot(TARGET, [], {
    slot: { ...SLOT, source_sha: TARGET },
    api: async () => assert.fail('must not read the store'),
  }), /different authorized SHA/);
  assert.throws(() => completedSlot({ status: 'pending', reason: 'not yet' }),
    /not yet/);
});

test('verifies coexistence when both overlays pin their own identity at one revision', async () => {
  const evidence = [];
  const revision = await verifyCoexistence(baseSnapshot(), slotWitness(slotItem()),
    TARGET, evidence, {
      api: gitopsApi(coexistenceFiles(), {
        compare: { [STAGING_REV + '...' + SLOT_REV]: STAGING_REV },
      }),
    });
  assert.equal(revision, SLOT_REV);
  assert.ok(evidence.some((item) => /coexist at GitOps/.test(item.value)));
});

test('accepts one shared GitOps revision without a compare read', async () => {
  const snapshot = baseSnapshot({ gitops_revision: SHARED_REV });
  const item = slotItem({
    issue_deployment: {
      ...slotItem().issue_deployment, gitops_revision: SHARED_REV,
    },
  });
  const api = gitopsApi(coexistenceFiles());
  const revision = await verifyCoexistence(snapshot,
    slotWitness(item, { gitopsRevision: SHARED_REV }), TARGET, [], { api });
  assert.equal(revision, SHARED_REV);
  assert.equal(api.reads.some((read) => read.startsWith('compare/')), false);
});

test('fails closed when the authenticated index and record disagree on GitOps', async () => {
  const witness = slotWitness(slotItem(), { gitopsRevision: SHARED_REV });
  await assert.rejects(verifyCoexistence(baseSnapshot(), witness,
    TARGET, [], { api: gitopsApi(coexistenceFiles()) }),
  /disagree about their GitOps revision/);
});

test('rejects unrelated GitOps revisions', async () => {
  await assert.rejects(verifyCoexistence(baseSnapshot(), slotWitness(slotItem()),
    TARGET, [], {
      api: gitopsApi(coexistenceFiles(), {
        compare: { [STAGING_REV + '...' + SLOT_REV]: '9'.repeat(40) },
      }),
    }), /unrelated GitOps revisions/);
});

test('rejects a staging overlay that pins a different digest', async () => {
  const files = coexistenceFiles({
    'environments/staging/nession/kustomization.yaml': stagingOverlay({
      digests: { agent: digest('a'), server: digest('2'), ui: digest('3') },
      build: '5'.repeat(64),
    }),
  });
  await assert.rejects(verifyCoexistence(baseSnapshot(), slotWitness(slotItem()),
    TARGET, [], {
      api: gitopsApi(files, {
        compare: { [STAGING_REV + '...' + SLOT_REV]: STAGING_REV },
      }),
    }), /digest differs from the attested digest/);
});

test('rejects a staging overlay that pins a different snapshot source', async () => {
  const files = coexistenceFiles({
    'environments/staging/nession/kustomization.yaml': stagingOverlay({
      digests: baseSnapshot().image_digests, source: '9'.repeat(40),
      build: '5'.repeat(64),
    }),
  });
  await assert.rejects(verifyCoexistence(baseSnapshot(), slotWitness(slotItem()),
    TARGET, [], {
      api: gitopsApi(files, {
        compare: { [STAGING_REV + '...' + SLOT_REV]: STAGING_REV },
      }),
    }), /pins a different snapshot source/);
});

test('rejects a slot overlay whose tag differs from the authenticated record', async () => {
  const item = slotItem();
  const images = item.images.map((image, index) => index === 0
    ? { ...image, tag: 'agent-snapshot-' + AGENT_SHA + '-' + 'e'.repeat(64) }
    : image);
  const files = coexistenceFiles({ [SLOT_OVERLAY]: slotOverlay(images) });
  await assert.rejects(verifySlotOverlay(slotWitness(item), SLOT_REV, [], {
    api: gitopsApi(files),
  }), /tag differs from its record/);
});

test('rejects a slot whose shared role is not on a different snapshot', async () => {
  const item = slotItem();
  const images = item.images.map((image, index) => index === 0
    ? { ...image, digest: baseSnapshot().image_digests.agent,
      pinned_digest: baseSnapshot().image_digests.agent }
    : image);
  item.images = images;
  const files = coexistenceFiles({ [SLOT_OVERLAY]: slotOverlay(images) });
  await assert.rejects(verifyCoexistence(baseSnapshot(), slotWitness(item),
    TARGET, [], {
      api: gitopsApi(files, {
        compare: { [STAGING_REV + '...' + SLOT_REV]: STAGING_REV },
      }),
    }), /not pinned to a different snapshot/);
});

test('rejects a shared staging snapshot that does not cover every role', async () => {
  const snapshot = baseSnapshot({
    roles: ['agent', 'server', 'worker'],
    image_digests: { agent: digest('1'), server: digest('2'), worker: digest('3') },
  });
  await assert.rejects(verifyStagingOverlay(snapshot, TARGET, STAGING_REV, [], {
    api: gitopsApi({
      'environments/staging/nession/kustomization.yaml': stagingOverlay({
        digests: snapshot.image_digests,
        build: '5'.repeat(64),
      }),
    }),
  }), /not fully covered/);
});

test('parses the live overlay shape and enforces one image per role', () => {
  const kustomization = parseKustomization(slotOverlay(slotItem().images),
    SLOT_OVERLAY);
  assert.equal(kustomization.namespace, 'nession');
  assert.equal(kustomization.nameSuffix, '-staging-01-isolated');
  assert.equal(kustomization.images.length, 3);
  const { tagSource } = imageForRole(kustomization, 'agent', SLOT_OVERLAY);
  assert.equal(tagSource, AGENT_SHA);
  assert.throws(() => imageForRole(kustomization, 'mcp', SLOT_OVERLAY),
    /exactly one image for role mcp/);
  assert.throws(() => parseKustomization('namespace: nession\n', 'empty'),
    /no images are defined/);
});
