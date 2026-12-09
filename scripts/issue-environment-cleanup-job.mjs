// Render one bounded GitOps Job after the exact releasing slot is quiescent.
// This script cannot write GitOps or contact Kubernetes.
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
import { requireIssueEnvironmentTopology } from './development-environment-topology.mjs';
import {
  CLEANUP_FENCE, CLEANUP_FIELD_REFS, verifyIssueCleanupEgress, verifyIssueEnvironmentQuiescence,
} from './issue-environment-cleanup-observe.mjs';
import { validatePool } from './issue-environment-lifecycle.mjs';

const image = 'ghcr.io/bestnathan/nession@sha256:b558135c30be6070669fc1bbbfe89307e040509b11cec035f63b7a508e9dd4f8';
const cleanupCommand = ['/bin/sh', '-ec'];
function cleanupArgs(scope, deadline) {
  return [[
    'verify_leaf() {',
    '  point=$1',
    '  leaf=$2',
    '  expected_inode=$3',
    '  test -d "$point" && test ! -L "$point" && test "$(stat -c %i "$point")" = "$expected_inode" || return 1',
    '  awk -v point="$point" -v leaf="$leaf" \'',
    '    index($5, point "/") == 1 { nested++ }',
    '    $5 == point {',
    '      mounts++',
    '      for (i = 7; i <= NF && $i != "-"; i++) {}',
    '      if (i + 2 > NF || ($(i+1) != "nfs" && $(i+1) != "nfs4") || $6 !~ /(^|,)rw(,|$)/) next',
    '      start = index($(i+2), ":/")',
    '      if (start <= 0) next',
    '      source = substr($(i+2), start + 1)',
    '      leaf_source = (source == "/" leaf || source == "/mnt/share/k8s/" leaf)',
    '      leaf_root = ($4 == "/" leaf || $4 == "/mnt/share/k8s/" leaf)',
    '      if ((leaf_source && ($4 == "/" || leaf_root)) || (leaf_root && (source == "/" || source == "/mnt/share/k8s"))) valid++',
    '    }',
    '    END { if (nested || mounts != 1 || valid != 1) exit 1 }',
    "  ' /proc/self/mountinfo",
    '}',
    ...scope.map(({ destination, subPath, inode }) => 'verify_leaf ' + destination + ' ' + subPath + ' ' + inode),
    ...scope.flatMap(({ destination }) => [
      ...(deadline === undefined ? [] : [
        'remaining_seconds=$(( ' + deadline + ' - $(date -u +%s) - 1 ))',
        'test "$remaining_seconds" -gt 0',
      ]),
      (deadline === undefined ? '' : 'timeout -k 1 "$remaining_seconds" ') +
        'find ' + destination + ' -xdev -mindepth 1 -depth -delete',
      'remaining=$(find ' + destination + ' -mindepth 1 -maxdepth 1 -print -quit)',
      'test -z "$remaining"',
    ]),
    'printf \'{"schema_version":1,"kind":"nession_issue_environment_cleanup","environment_id":"%s","owner_issue":%s,"allocation_id":"%s","release_revision":"%s","job_uid":"%s","pod_uid":"%s","server_data_empty":true,"claude_home_empty":true}\\n\' \\',
    '  "$NESSION_CLEANUP_ENVIRONMENT_ID" "$NESSION_CLEANUP_OWNER_ISSUE" "$NESSION_CLEANUP_ALLOCATION_ID" \\',
    '  "$NESSION_CLEANUP_RELEASE_REVISION" "$NESSION_CLEANUP_JOB_UID" "$NESSION_CLEANUP_POD_UID" > /dev/termination-log',
  ].join('\n')];
}

export function issueEnvironmentCleanupJobName(allocationId, attemptId) {
  if (!Number.isSafeInteger(attemptId) || attemptId < 1)
    throw new Error('require an exact trusted cleanup attempt identity');
  const attempt = createHash('sha256').update(allocationId + ':' + attemptId).digest('hex');
  return 'n-cln-' + attempt.slice(0, 32);
}

export function renderIssueEnvironmentCleanupJob(input) {
  const facts = verifyIssueEnvironmentQuiescence(input);
  const topology = requireIssueEnvironmentTopology(facts.environment_id);
  const scope = [
    { destination: '/scope/server-data', subPath: topology.subpaths.server_data, inode: topology.subpath_inodes.server_data },
    { destination: '/scope/claude-home', subPath: topology.subpaths.claude_home, inode: topology.subpath_inodes.claude_home },
  ];
  const expected = input.expected;
  validatePool(input.pool?.slots);
  const slot = input.pool.slots.find(entry => entry.environment_id === facts.environment_id);
  if (input.pool.schema_version !== 1 || input.gitops_revision !== expected.release_revision ||
      slot?.state !== 'releasing' || slot.owner_issue !== facts.owner_issue || slot.allocation_id !== facts.allocation_id) {
    throw new Error('cleanup requires the exact current GitOps release fence');
  }
  if (expected.claim_uid !== topology.claim_uid || expected.volume_uid !== topology.volume_uid)
    throw new Error('registered cleanup storage identity changed');
  const deadline = input.cleanup_deadline;
  if (deadline !== undefined && (!Number.isSafeInteger(deadline) || deadline <= 0))
    throw new Error('cleanup requires a valid platform observation deadline');
  const name = issueEnvironmentCleanupJobName(facts.allocation_id, input.cleanup_attempt_id);
  const annotations = Object.fromEntries(Object.entries(CLEANUP_FENCE)
    .map(([key, annotation]) => [annotation, String(expected[key])]));
  const labels = { env: topology.env_label };
  verifyIssueCleanupEgress(input.networkPolicies, { metadata: { namespace: topology.namespace, labels } });
  return {
    apiVersion: 'batch/v1', kind: 'Job', metadata: { name, annotations },
    spec: {
      backoffLimit: 0, activeDeadlineSeconds: 240,
      template: {
        metadata: { annotations, labels },
        spec: {
          restartPolicy: 'Never', serviceAccountName: 'nession-slot', automountServiceAccountToken: false,
          enableServiceLinks: false, nodeSelector: { 'kubernetes.io/arch': 'amd64', 'kubernetes.io/os': 'linux' },
          securityContext: { runAsUser: 0, runAsGroup: 0, seccompProfile: { type: 'RuntimeDefault' } },
          containers: [{
            name: 'cleanup', image, command: cleanupCommand, args: cleanupArgs(scope, deadline), terminationMessagePolicy: 'File',
            env: Object.entries(CLEANUP_FIELD_REFS)
              .map(([name, fieldPath]) => ({ name, valueFrom: { fieldRef: { fieldPath } } })),
            resources: {
              requests: { cpu: '20m', memory: '16Mi' }, limits: { cpu: '250m', memory: '64Mi' },
            },
            securityContext: { allowPrivilegeEscalation: false, readOnlyRootFilesystem: true, capabilities: { drop: ['ALL'] } },
            volumeMounts: scope.map(({ destination, subPath }) => ({ name: 'scope', mountPath: destination, subPath })),
          }],
          volumes: [{ name: 'scope', persistentVolumeClaim: { claimName: topology.claim } }],
        },
      },
    },
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [file, ...extra] = process.argv.slice(2);
  if (!file || extra.length) throw new Error('usage: issue-environment-cleanup-job.mjs QUIESCED-OBSERVATION.json');
  console.log(JSON.stringify(renderIssueEnvironmentCleanupJob(JSON.parse(readFileSync(file, 'utf8'))), null, 2));
}
