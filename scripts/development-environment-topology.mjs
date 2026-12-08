// Approved slot topology. This registration does not activate the Argo CD Application.
export const SHARED_RWX_STAGING_01 = Object.freeze({
  environment_id: 'staging-01',
  overlay_path: 'environments/staging-01/shared-rwx/kustomization.yaml',
  namespace: 'nession',
  name_suffix: '-staging-01-isolated',
  env_label: 'staging-01-isolated',
  argo_app: 'nession-staging-01-shared-rwx',
  claim: 'nession-server-data-staging',
  claim_uid: '1db5c367-f619-4795-b7d8-70230c39c4f7',
  volume_name: 'nession-nfs-staging-server',
  volume_uid: '5bb28700-da22-4469-90d7-e304acd2e09e',
  subpath_inodes: Object.freeze({ server_data: '179561', claude_home: '179562' }),
  subpaths: Object.freeze({
    server_data: 'nession-issue-environments/staging-01/server-data',
    claude_home: 'nession-issue-environments/staging-01/claude-home',
  }),
});

const ISSUE_ENVIRONMENT_TOPOLOGIES = new Map([[SHARED_RWX_STAGING_01.environment_id, SHARED_RWX_STAGING_01]]);

export function requireIssueEnvironmentTopology(environmentId) {
  const topology = ISSUE_ENVIRONMENT_TOPOLOGIES.get(environmentId);
  if (!topology) throw new Error('no approved Issue topology for ' + String(environmentId));
  return topology;
}
