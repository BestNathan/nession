// Narrowly forwards the uncredentialed pre-staged read-only snapshot path to
// its owning Case verifier without loosening the common sanitizer.
import path from 'node:path';

export function preStagedSnapshotEnvironment({
  issueNumber, criterion, stage, targetSha, verifierLane, verifierType,
}, host = process.env) {
  const authorized = (
    issueNumber === 5861 &&
    criterion === 'SC-06' &&
    stage === 'post-merge' &&
    verifierLane === 'standard' &&
    verifierType === 'runtime' &&
    /^[0-9a-f]{40}$/.test(String(targetSha ?? ''))
  );
  if (!authorized) return {};

  const snapshotPath = String(host.NESSION_CASE5861_CANARY_SNAPSHOT ?? '');
  if (
    !snapshotPath ||
    !path.isAbsolute(snapshotPath) ||
    /[\r\n\0]/.test(snapshotPath) ||
    snapshotPath.split(/[\\/]+/).includes('..')
  ) {
    return {};
  }

  const forwarded = {
    NESSION_CASE5861_CANARY_SNAPSHOT: snapshotPath,
  };
  for (const key of ['GITHUB_ACTIONS', 'GITHUB_EVENT_NAME', 'GITHUB_REF']) {
    if (typeof host[key] === 'string' && host[key].length > 0 && !/[\r\n\0]/.test(host[key])) {
      forwarded[key] = host[key];
    }
  }
  return forwarded;
}
