'use strict';
// #2787 SC-02: an older read's late error or success cannot overwrite the newer
// read's terminal state. Target switch and reconnect continue to reject stale
// responses, and the latest read still finishes normally.
const { run, targetSha, webVitest } = require('../../../shared/web-vitest-cases.cjs');

const FILE = 'src/capabilities/git/__tests__/integration/useGitRequest.test.tsx';
const TESTS = [
  'does not let an older failure clear the newer success (SC-02)',
  'does not let an older success replace the newer error (SC-02)',
  'rejects the previous Session’s late response and still completes the new target’s read (SC-02)',
  'rejects a response that was in flight across a reconnect and completes the post-reconnect read (SC-02)',
];

run(({ evidence }) => {
  const sha = targetSha();
  webVitest(FILE, TESTS);
  evidence.push({
    type: 'runtime',
    value:
      'exact SHA ' + sha + ': an older late error/success could not replace the ' +
      'newer success/error; the previous Session’s read and a pre-reconnect read ' +
      'were rejected while the latest generation completed normally',
  });
  return 'Late stale terminal states cannot override a newer result, and target-switch and reconnect generations still reject superseded reads';
});
