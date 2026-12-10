// Platform-measured storage registration. The GitOps inventory enables slots.
const SHARED_RWX_CLAIM = Object.freeze({
  namespace: 'nession',
  claim: 'nession-server-data-staging',
  claim_uid: '1db5c367-f619-4795-b7d8-70230c39c4f7',
  volume_name: 'nession-nfs-staging-server',
  volume_uid: '5bb28700-da22-4469-90d7-e304acd2e09e',
});

function sharedRwxSlot(environmentId, inodes) {
  const root = 'nession-issue-environments/' + environmentId;
  const envLabel = environmentId + '-isolated';
  const nameSuffix = '-' + envLabel;
  return Object.freeze({
    ...SHARED_RWX_CLAIM,
    environment_id: environmentId,
    overlay_path: 'environments/' + environmentId + '/shared-rwx/kustomization.yaml',
    name_suffix: nameSuffix,
    env_label: envLabel,
    argo_app: 'nession-' + environmentId + '-shared-rwx',
    // #5169: the cooperative Server handoff TLS Secret. The Server mounts its
    // serving material and the Agent mounts the same CA to verify that
    // certificate; it is the only non-claim volume these roles may mount.
    handoff_tls_secret: 'nession-handoff-tls' + nameSuffix,
    subpath_inodes: Object.freeze(inodes),
    subpaths: Object.freeze({ server_data: root + '/server-data', claude_home: root + '/claude-home' }),
  });
}

export const SHARED_RWX_STAGING_01 = sharedRwxSlot('staging-01', { server_data: '179561', claude_home: '179562' });
const SHARED_RWX_STAGING_02 = sharedRwxSlot('staging-02', { server_data: '229385', claude_home: '196318' });

const ISSUE_ENVIRONMENT_TOPOLOGIES = new Map([SHARED_RWX_STAGING_01, SHARED_RWX_STAGING_02]
  .map(topology => [topology.environment_id, topology]));

export function lookupIssueEnvironmentTopology(environmentId) {
  return ISSUE_ENVIRONMENT_TOPOLOGIES.get(environmentId);
}

export function requireIssueEnvironmentTopology(environmentId) {
  const topology = lookupIssueEnvironmentTopology(environmentId);
  if (!topology) throw new Error('no approved Issue topology for ' + String(environmentId));
  return topology;
}
