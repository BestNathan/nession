// The native ownership Case needs its disposable runner's actual user manager.
// Keep this exception local to that verifier and out of the common sanitizer.
import path from 'node:path';

export function nativeManagerEnvironment({
  issueNumber, criterion, stage, targetSha, verifierLane, verifierType,
}, host = process.env, platform = process.platform) {
  const authorized = (
    issueNumber === 5086 && criterion === 'SC-05' && stage === 'post-merge' &&
    host.GITHUB_REF === 'refs/heads/main' &&
    host.GITHUB_WORKFLOW_REF === 'BestNathan/nession/.github/workflows/acceptance-cases.yml@refs/heads/main'
  ) || (
    issueNumber === 5178 && criterion === 'SC-05' && stage === 'staging' &&
    host.GITHUB_REF === 'refs/heads/staging' &&
    host.GITHUB_WORKFLOW_REF === 'BestNathan/nession/.github/workflows/acceptance-cases.yml@refs/heads/staging'
  );
  if (!authorized ||
      verifierLane !== 'standard' || verifierType !== 'runtime' ||
      host.NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER !== '1' ||
      host.GITHUB_ACTIONS !== 'true' || host.GITHUB_EVENT_NAME !== 'push' ||
      host.RUNNER_ENVIRONMENT !== 'github-hosted' ||
      !/^[0-9a-f]{40}$/.test(targetSha) || host.GITHUB_SHA !== targetSha ||
      !path.isAbsolute(host.RUNNER_TEMP || '') || !path.isAbsolute(host.HOME || '') ||
      !['linux', 'darwin'].includes(platform)) {
    return {};
  }
  const context = {
    NESION_ACCEPTANCE_ISOLATED_SERVICE_MANAGER: '1',
    GITHUB_ACTIONS: 'true',
    RUNNER_TEMP: host.RUNNER_TEMP,
    NESSION_ACCEPTANCE_MANAGER_HOME: host.HOME,
  };
  if (platform === 'linux') {
    if (!/^\/run\/user\/[1-9][0-9]*$/.test(host.XDG_RUNTIME_DIR || '') ||
        host.DBUS_SESSION_BUS_ADDRESS !== 'unix:path=' + host.XDG_RUNTIME_DIR + '/bus') {
      return {};
    }
    context.XDG_RUNTIME_DIR = host.XDG_RUNTIME_DIR;
    context.DBUS_SESSION_BUS_ADDRESS = host.DBUS_SESSION_BUS_ADDRESS;
  }
  return context;
}
