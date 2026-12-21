// The pinned Issue-environment release tool image. The native cleanup and
// credential proof Jobs must run exactly this build. A trusted registry mirror
// may serve the identical build under a different manifest digest; the
// platform-recorded mirror digest is pinned beside the build digest so both
// observed identities are accepted, while any other repository or digest
// fails closed. The build digest stays canonical: rendered manifests keep
// pulling by the build reference and only the native runtime imageID may
// resolve through the pinned mirror.
export const ISSUE_ENVIRONMENT_TOOL_IMAGE =
  'ghcr.io/bestnathan/nession@sha256:b558135c30be6070669fc1bbbfe89307e040509b11cec035f63b7a508e9dd4f8';

// Registry readback (#5557): this immutable OCI index contains the exact
// pinned manifest above as its linux/amd64 descriptor. Some containerd
// versions report the index rather than the selected platform manifest.
// Only an explicitly linux/amd64-fenced release Pod may use that identity.
export const ISSUE_ENVIRONMENT_TOOL_IMAGE_INDEX_DIGEST =
  'sha256:695be766af3ac7bdedc9c3999cf2acb450bf63b3f84ba6400148002cbf52867f';

export const ISSUE_ENVIRONMENT_TOOL_IMAGE_MIRRORS = Object.freeze({
  'crpi-ck06yio90i1ttwlz.cn-beijing.personal.cr.aliyuncs.com/n_public/nession':
    'sha256:ab08da64c64331e2f1b1b99be851bfde51462de77af00beab0c4e92885d0636c',
});

const IMAGE = /^([a-z0-9.-]+(?::[0-9]+)?\/[a-z0-9._/-]+)(?::[A-Za-z0-9_.-]{1,128})?@(sha256:[a-f0-9]{64})$/;

function identity(reference) {
  if (typeof reference !== 'string') return null;
  const match = IMAGE.exec(reference.replace(/^docker-pullable:\/\//, ''));
  return match ? { repository: match[1], digest: match[2] } : null;
}

// The expected reference is the exact rendered image; the observed identity is
// the native runtime imageID. Exact identity always matches. A trusted mirror
// identity matches only when the expected reference is the pinned tool image.
export function issueEnvironmentImageIdentityMatches(expectedReference, imageID, nodeSelector) {
  const expected = identity(expectedReference);
  const observed = identity(imageID);
  if (!expected || !observed) return false;
  if (expected.repository === observed.repository && expected.digest === observed.digest) return true;
  const pinned = identity(ISSUE_ENVIRONMENT_TOOL_IMAGE);
  if (expected.repository !== pinned.repository || expected.digest !== pinned.digest) return false;
  if (ISSUE_ENVIRONMENT_TOOL_IMAGE_MIRRORS[observed.repository] === observed.digest) return true;
  return observed.repository === pinned.repository &&
    observed.digest === ISSUE_ENVIRONMENT_TOOL_IMAGE_INDEX_DIGEST &&
    nodeSelector?.['kubernetes.io/os'] === 'linux' &&
    nodeSelector?.['kubernetes.io/arch'] === 'amd64';
}

export function isIssueEnvironmentImageReference(reference) {
  return identity(reference) !== null;
}
