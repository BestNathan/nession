// Render and verify one credential observation. The only Secret read is by the
// tokenless Pod's exact key mount. Its termination receipt contains no hash of
// mounted bytes, and these functions never contact Kubernetes or write GitOps.
import { createHash } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { getTarget } from './ci/seal-gitops-secret.mjs';
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import { CLEANUP_FENCE, verifyIssueCleanupEgress } from './issue-environment-cleanup-observe.mjs';
import { ISSUE_ALLOCATION_ID, issueSlotCredentialBaseName } from './issue-environment-contract.mjs';
import { ISSUE_ENVIRONMENT_TOOL_IMAGE, issueEnvironmentImageIdentityMatches } from './issue-environment-image.mjs';
import { validatePool } from './issue-environment-lifecycle.mjs';

const DIGEST = /^sha256:[a-f0-9]{64}$/;
const SHA = /^[a-f0-9]{40}$/;
const UID = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}$/;
const NODE = /^[a-z0-9](?:[a-z0-9.-]{0,251}[a-z0-9])?$/;
const SERVICE_ACCOUNT = 'nession-slot';
const CONTAINER = 'credential-proof';
const MOUNT = '/run/issue-credential';
const POLICY_LABEL = 'nession.dev/credential-proof';
const proofLabels = topology => ({ env: topology.env_label, [POLICY_LABEL]: topology.environment_id });
const CONTROLLER_UID = 'batch.kubernetes.io/controller-uid';
const FENCE = {
  ...CLEANUP_FENCE,
  credential_transition_id: 'nession.dev/credential-transition-id',
  cleanup_job_uid: 'nession.dev/cleanup-job-uid',
  cleanup_pod_uid: 'nession.dev/cleanup-pod-uid',
};
const RECEIPT_KIND = 'nession_issue_environment_credential_proof';

const positive = value => Number.isSafeInteger(value) && value > 0;
const zero = value => value === undefined || value === 0;
const sha256 = text => 'sha256:' + createHash('sha256').update(text).digest('hex');

// The API server names a controller-created Pod from `jobName + '-'`, truncating
// that base to 58 characters before appending a 5-character random suffix. A
// 58-character Job name (n-crd-<32 hex><slot suffix>) therefore yields a 63-char
// Pod name whose suffix follows the Job name directly, without the hyphen.
// Model the exact rule instead of assuming the separator survives truncation.
const GENERATED_NAME_MAX = 58;
const GENERATED_SUFFIX = /^[bcdfghjklmnpqrstvwxz2456789]{5}$/;
function generatedPodName(name, jobName) {
  const base = (jobName + '-').slice(0, GENERATED_NAME_MAX);
  return typeof name === 'string' && name.length === base.length + 5 &&
    name.startsWith(base) && GENERATED_SUFFIX.test(name.slice(base.length));
}

function requireProof(condition, message) {
  if (!condition) throw new Error('Issue credential proof: ' + message);
}

function releaseTransition(input) {
  const { expected, pool, gitops_revision, cleanup } = input;
  const topology = requireIssueEnvironmentTopology(expected?.environment_id);
  requireProof(positive(expected.owner_issue) &&
    ISSUE_ALLOCATION_ID.test(expected.allocation_id ?? '') && SHA.test(expected.release_revision ?? '') &&
    gitops_revision === expected.release_revision && pool?.schema_version === 1 &&
    Array.isArray(pool.slots), 'require the exact pinned GitOps release and allocation');
  validatePool(pool.slots);
  const slot = pool.slots.find(item => item.environment_id === expected.environment_id);
  requireProof(slot?.state === 'releasing' && slot.owner_issue === expected.owner_issue &&
    slot.allocation_id === expected.allocation_id && DIGEST.test(slot.credential_digest ?? '') &&
    DIGEST.test(slot.revocation_digest ?? '') && slot.credential_digest !== slot.revocation_digest,
  'require a distinct staged credential rotation on the exact releasing allocation');
  const scope = Object.fromEntries(Object.keys(CLEANUP_FENCE).map(key => [key, expected[key]]));
  requireProof(cleanup && Object.entries(scope).every(([key, value]) => cleanup[key] === value) &&
    cleanup.workloads_removed === true && cleanup.data_reset === true &&
    UID.test(cleanup.job_uid ?? '') && UID.test(cleanup.pod_uid ?? '') &&
    cleanup.job_uid !== cleanup.pod_uid, 'require authenticated cleanup for this exact release before credential verification');
  const facts = { ...scope, cleanup_job_uid: cleanup.job_uid, cleanup_pod_uid: cleanup.pod_uid };
  return {
    topology,
    digest: slot.revocation_digest,
    facts: {
      ...facts,
      credential_transition_id: sha256(JSON.stringify([
        'nession-issue-credential-transition-v1', facts,
        slot.credential_digest, slot.revocation_digest,
      ])),
    },
  };
}

export function issueEnvironmentCredentialTransitionId(input) {
  return releaseTransition(input).facts.credential_transition_id;
}

function plan(input) {
  const transition = releaseTransition(input);
  requireProof(positive(input.credential_attempt_id), 'require the exact trusted credential Job attempt');
  const key = sha256(JSON.stringify([
    transition.facts.allocation_id,
    transition.facts.release_revision,
    input.credential_attempt_id,
  ])).slice('sha256:'.length);
  const { topology } = transition;
  const target = getTarget(topology.environment_id, 'NESSION_ISSUE_SLOT_AUTH');
  return {
    ...transition,
    name: 'n-crd-' + key.slice(0, 32),
    secret_name: issueSlotCredentialBaseName(transition.facts.allocation_id) + topology.name_suffix,
    secret_key: target.key,
  };
}

export function issueEnvironmentCredentialProofJobName(input) {
  return plan(input).name;
}

function annotationRef(key) {
  return "metadata.annotations['" + key + "']";
}

function evidenceEnv(context) {
  const refs = Object.entries(FENCE).map(([field, annotation]) => [
    'NESSION_CREDENTIAL_' + field.replace(/^credential_/, '').toUpperCase(), annotationRef(annotation),
  ]);
  refs.push(['NESSION_CREDENTIAL_JOB_UID', "metadata.labels['" + CONTROLLER_UID + "']"],
    ['NESSION_CREDENTIAL_POD_UID', 'metadata.uid']);
  return [
    { name: 'NESSION_CREDENTIAL_EXPECTED_DIGEST', value: context.digest },
    ...refs.map(([name, fieldPath]) => ({
      name, valueFrom: { fieldRef: { apiVersion: 'v1', fieldPath } },
    })),
  ];
}

function commandFor(secretKey) {
  return [
    'exec >/dev/null 2>&1',
    'test -f ' + MOUNT + '/' + secretKey + ' && test -s ' + MOUNT + '/' + secretKey + ' || exit 1',
    'actual=$(sha256sum < ' + MOUNT + '/' + secretKey + ' | cut -d " " -f 1)',
    'test "sha256:$actual" = "$NESSION_CREDENTIAL_EXPECTED_DIGEST" || exit 1',
    'unset actual NESSION_CREDENTIAL_EXPECTED_DIGEST',
    'printf \'{"schema_version":1,"kind":"' + RECEIPT_KIND + '","environment_id":"%s","owner_issue":%s,"allocation_id":"%s","release_revision":"%s","credential_transition_id":"%s","cleanup_job_uid":"%s","cleanup_pod_uid":"%s","job_uid":"%s","pod_uid":"%s","access_revoked":true}\n\' \\',
    '  "$NESSION_CREDENTIAL_ENVIRONMENT_ID" "$NESSION_CREDENTIAL_OWNER_ISSUE" "$NESSION_CREDENTIAL_ALLOCATION_ID" \\',
    '  "$NESSION_CREDENTIAL_RELEASE_REVISION" "$NESSION_CREDENTIAL_TRANSITION_ID" \\',
    '  "$NESSION_CREDENTIAL_CLEANUP_JOB_UID" "$NESSION_CREDENTIAL_CLEANUP_POD_UID" \\',
    '  "$NESSION_CREDENTIAL_JOB_UID" "$NESSION_CREDENTIAL_POD_UID" > /dev/termination-log',
  ].join('\n');
}

function desiredPod(context, rendered) {
  return {
    restartPolicy: 'Never',
    serviceAccountName: SERVICE_ACCOUNT + (rendered ? context.topology.name_suffix : ''),
    automountServiceAccountToken: false,
    enableServiceLinks: false,
    nodeSelector: { 'kubernetes.io/arch': 'amd64', 'kubernetes.io/os': 'linux' },
    securityContext: {
      runAsNonRoot: true, runAsUser: 65534, runAsGroup: 65534,
      seccompProfile: { type: 'RuntimeDefault' },
    },
    containers: [{
      name: CONTAINER, image: ISSUE_ENVIRONMENT_TOOL_IMAGE,
      command: ['/bin/sh', '-ec'], args: [commandFor(context.secret_key)],
      env: evidenceEnv(context),
      terminationMessagePolicy: 'File',
      resources: {
        requests: { cpu: '10m', memory: '8Mi' }, limits: { cpu: '100m', memory: '32Mi' },
      },
      securityContext: {
        allowPrivilegeEscalation: false, readOnlyRootFilesystem: true, capabilities: { drop: ['ALL'] },
      },
      volumeMounts: [{ name: CONTAINER, mountPath: MOUNT, readOnly: true }],
    }],
    volumes: [{
      name: CONTAINER,
      secret: {
        secretName: context.secret_name, defaultMode: 292, optional: false,
        items: [{ key: context.secret_key, path: context.secret_key }],
      },
    }],
  };
}

function verifyNetwork(policies, labels, topology) {
  requireProof(Object.entries(proofLabels(topology)).every(([key, value]) => labels?.[key] === value) &&
    labels?.['nession.dev/slot-workload'] === undefined,
  'Job and Pod require the registered credential selector without the workload label');
  const pod = { metadata: { namespace: topology.namespace, labels } };
  verifyIssueCleanupEgress(policies, pod);
  // NetworkPolicies combine additively in either direction. Reuse the same
  // selector evaluation for ingress, whose Kubernetes default differs.
  const incoming = policies.map(policy => ({
    ...policy,
    spec: {
      ...policy.spec,
      policyTypes: (policy.spec?.policyTypes ?? ['Ingress']).includes('Ingress') ? ['Egress'] : [],
      egress: policy.spec?.ingress,
    },
  }));
  try { verifyIssueCleanupEgress(incoming, pod); }
  catch { throw new Error('Issue credential proof: Job and Pod require deny-all ingress'); }
}

export function renderIssueEnvironmentCredentialProofJob(input) {
  const context = plan(input);
  const annotations = Object.fromEntries(Object.entries(FENCE)
    .map(([field, key]) => [key, String(context.facts[field])]));
  const { topology } = context;
  const labels = proofLabels(topology);
  verifyNetwork(input.networkPolicies, labels, topology);
  return {
    apiVersion: 'batch/v1', kind: 'Job', metadata: { name: context.name, namespace: topology.namespace, annotations },
    spec: {
      backoffLimit: 0, activeDeadlineSeconds: 120, completions: 1, parallelism: 1,
      template: { metadata: { annotations, labels }, spec: desiredPod(context, false) },
    },
  };
}

// Native API defaulting and scheduler assignment are the only tolerated
// differences from the fixed manifest. Unknown fields are retained and fail
// equality, so neither a Pod mutator nor an extra mount can evade the check.
const DEFAULT_POD = {
  dnsPolicy: 'ClusterFirst', schedulerName: 'default-scheduler', priority: 0,
  preemptionPolicy: 'PreemptLowerPriority', terminationGracePeriodSeconds: 30,
};
const DEFAULT_CONTAINER = { imagePullPolicy: 'IfNotPresent', terminationMessagePath: '/dev/termination-log' };
const DEFAULT_JOB = {
  completionMode: 'NonIndexed', manualSelector: false, suspend: false,
  podReplacementPolicy: 'TerminatingOrFailed',
};
const DEFAULT_TOLERATIONS = new Set(['node.kubernetes.io/not-ready', 'node.kubernetes.io/unreachable']);

function withoutDefaults(value, defaults) {
  const result = { ...value };
  for (const [field, expected] of Object.entries(defaults)) {
    if (isDeepStrictEqual(result[field], expected)) delete result[field];
  }
  return result;
}

function normalPod(spec, runtime) {
  requireProof(spec && Array.isArray(spec.containers) && spec.containers.length === 1 &&
    Array.isArray(spec.volumes) && spec.volumes.length === 1, 'manifest is not the exact one-container, one-volume Pod spec');
  const normalized = withoutDefaults(spec, DEFAULT_POD);
  if (runtime && NODE.test(normalized.nodeName ?? '')) delete normalized.nodeName;
  if (normalized.serviceAccount === normalized.serviceAccountName) delete normalized.serviceAccount;
  if (Array.isArray(normalized.tolerations) && normalized.tolerations.length <= 2 &&
      new Set(normalized.tolerations.map(item => item?.key)).size === normalized.tolerations.length &&
      normalized.tolerations.every(item => DEFAULT_TOLERATIONS.has(item?.key) &&
        isDeepStrictEqual(item, { key: item.key, operator: 'Exists', effect: 'NoExecute', tolerationSeconds: 300 }))) {
    delete normalized.tolerations;
  }
  normalized.containers = normalized.containers.map(container => withoutDefaults(container, DEFAULT_CONTAINER));
  return normalized;
}

function matchFence(metadata, context) {
  return Object.entries(FENCE).every(([field, key]) => metadata?.annotations?.[key] === String(context.facts[field]));
}

function assertManifest(input, context, native = false) {
  const job = input.job;
  const { topology } = context;
  const namespace = topology.namespace;
  const name = context.name + topology.name_suffix;
  requireProof(job?.apiVersion === 'batch/v1' && job.kind === 'Job' &&
    job.metadata?.namespace === namespace && job.metadata.name === name && !job.metadata.deletionTimestamp &&
    matchFence(job.metadata, context) && matchFence(job.spec?.template?.metadata, context),
  'Job does not carry the exact rendered namespace, name, release and transition fence');
  const { template, selector, ...schedule } = withoutDefaults(job.spec, DEFAULT_JOB);
  requireProof((native || (selector === undefined && job.metadata.uid === undefined)) &&
    isDeepStrictEqual(schedule, { backoffLimit: 0, activeDeadlineSeconds: 120, completions: 1, parallelism: 1 }),
  'Job is not the exact bounded credential proof attempt');
  requireProof(isDeepStrictEqual(normalPod(template.spec, false), desiredPod(context, true)),
    'Job template does not match the exact credential proof Pod spec');
  verifyNetwork(input.networkPolicies, template.metadata.labels, topology);
  return name;
}

export function verifyIssueEnvironmentCredentialProofManifest(input) {
  return assertManifest(input, plan(input));
}

function successfulPod(input, context, jobName) {
  const { job, pods, expected } = input;
  const { topology } = context;
  const jobUid = expected.job_uid;
  requireProof(UID.test(jobUid ?? '') && job.metadata.uid === jobUid &&
    isDeepStrictEqual(job.spec.selector, { matchLabels: { [CONTROLLER_UID]: jobUid } }) &&
    job.spec.template.metadata.labels[CONTROLLER_UID] === jobUid &&
    job.status?.succeeded === 1 && zero(job.status.active) && zero(job.status.failed) && zero(job.status.terminating) &&
    Array.isArray(job.status.conditions) &&
    job.status.conditions.some(condition => condition.type === 'Complete' && condition.status === 'True') &&
    !job.status.conditions.some(condition => ['Failed', 'FailureTarget'].includes(condition.type) && condition.status === 'True'),
  'Job did not complete for the exact independently observed UID');
  requireProof(Array.isArray(pods) && pods.length <= 4096, 'missing or unbounded Pod inventory');
  const candidates = pods.filter(item => item?.metadata?.namespace === topology.namespace &&
    ((item.metadata.ownerReferences ?? []).some(owner => owner.kind === 'Job' &&
      (owner.name === jobName || owner.uid === jobUid)) ||
      item.metadata.labels?.[CONTROLLER_UID] === jobUid));
  const pod = candidates[0];
  const meta = pod?.metadata;
  const owners = meta?.ownerReferences ?? [];
  requireProof(candidates.length === 1 && pod.apiVersion === 'v1' && pod.kind === 'Pod' &&
    UID.test(meta.uid ?? '') && meta.uid !== jobUid && !meta.deletionTimestamp &&
    generatedPodName(meta.name, jobName) &&
    matchFence(meta, context) && meta.labels?.[CONTROLLER_UID] === jobUid &&
    owners.length === 1 && owners[0].apiVersion === 'batch/v1' && owners[0].kind === 'Job' &&
    owners[0].name === jobName && owners[0].uid === jobUid && owners[0].controller === true &&
    pod.status?.phase === 'Succeeded',
  'no unique successful Pod matches the exact Job and current credential proof fence');
  requireProof(NODE.test(pod.spec?.nodeName ?? '') && isDeepStrictEqual(normalPod(pod.spec, true), desiredPod(context, true)),
    'live Pod does not match the exact credential proof Pod spec');
  verifyNetwork(input.networkPolicies, meta.labels, topology);
  return pod;
}

export function verifyIssueEnvironmentCredentialProof(input) {
  const context = plan(input);
  const jobName = assertManifest(input, context, true);
  const pod = successfulPod(input, context, jobName);
  const statuses = pod.status.containerStatuses;
  const status = statuses?.[0];
  const terminated = status?.state?.terminated;
  requireProof(Array.isArray(statuses) && statuses.length === 1 && status.name === CONTAINER &&
    status.restartCount === 0 &&
    issueEnvironmentImageIdentityMatches(ISSUE_ENVIRONMENT_TOOL_IMAGE, status.imageID, pod.spec.nodeSelector) &&
    terminated?.exitCode === 0 && terminated.reason === 'Completed' && typeof terminated.message === 'string' &&
    Buffer.byteLength(terminated.message) <= 1024,
  'missing successful image-pinned credential termination receipt');
  let receipt;
  try { receipt = JSON.parse(terminated.message); }
  catch { throw new Error('Issue credential proof: invalid termination receipt JSON'); }
  const result = {
    schema_version: 1, kind: RECEIPT_KIND, ...context.facts,
    job_uid: input.expected.job_uid, pod_uid: pod.metadata.uid, access_revoked: true,
  };
  requireProof(isDeepStrictEqual(receipt, result), 'termination receipt does not bind the exact credential transition');
  return result;
}
