'use strict';
// #4825 SC-02 (3/4): the release-pinned mixed-version runtime proof.
//
// One real Server hosts the checksum-verified v1.1.0 Agent and the candidate
// Agent built from this exact checkout. Both register over real WebSockets with
// their real manifests. In both registration orders the Server serves unchanged
// Claude status/enter/submit contracts to their named targets, refuses changed
// get/list on the v1.1.0 target before dispatch, serves those Tools on the
// candidate target, keeps the retired raw transcript Tool out of the public
// catalog, preserves the core Agent Session route, and re-evaluates the target
// across reconnect, upgrade and downgrade.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const { run, targetSha, checked, assertRan, isolatedTmuxEnv } = require('../../../shared/mcp-cases.cjs');

const TEST = 'release_v110_and_candidate_agents_share_one_server_in_both_orders';
const RELEASE_TEST_MODULE = 'mcp_release';

function statePath(sha) {
  return path.join(os.tmpdir(), 'nession-4825-sc02-' + sha, 'state.json');
}

function targetDir() {
  return process.env.CARGO_TARGET_DIR
    ? path.resolve(process.env.CARGO_TARGET_DIR)
    : path.join(path.resolve(__dirname, '../../../../..'), 'target');
}

run(({ evidence }) => {
  const sha = targetSha();
  const state = JSON.parse(fs.readFileSync(statePath(sha), 'utf8'));
  if (state.sha !== sha || state.release !== 'v1.1.0' || !/^[0-9a-f]{64}$/.test(String(state.sha256))) {
    throw new Error('the prepared release state does not belong to this target SHA and release');
  }
  if (!fs.existsSync(state.v110Agent)) {
    throw new Error('the verified v1.1.0 Agent is missing at ' + state.v110Agent);
  }
  const candidate = path.join(targetDir(), 'debug', 'nession-agent');
  if (!fs.existsSync(candidate)) {
    throw new Error('the candidate Agent binary is missing at ' + candidate);
  }

  const env = {
    // Short prefix: the Acceptance run root already consumes most of the
    // platform Unix-socket path limit.
    ...isolatedTmuxEnv('n4825m'),
    NESSON_V110_AGENT: state.v110Agent,
    NESSON_CANDIDATE_AGENT: candidate,
    // The release test spawns both Agents and starts only isolated Sessions.
    RUST_TEST_THREADS: '1',
  };
  const output = checked(
    'cargo',
    [
      'test',
      '-p',
      'nession-server',
      '--test',
      'integration',
      RELEASE_TEST_MODULE + '::' + TEST,
      '--',
      '--ignored',
      '--nocapture',
    ],
    540_000,
    env,
  );
  assertRan(output, [TEST]);

  evidence.push({
    type: 'runtime',
    value:
      sha + ': a new Server with the checksum-verified v1.1.0 Agent (' + state.asset + ') and the ' +
      'candidate Agent online executed the unchanged status Tool on both targets and reached the ' +
      'v1.1.0 submit executor with its typed reply; status/enter/submit stayed catalogued and ' +
      'contract-compatible. Changed get/list were refused only on the v1.1.0 target before dispatch ' +
      'and both were served on the candidate; get_transcript stayed out of the catalog and the core ' +
      'Agent Session route was intact, in both registration orders',
  });
  evidence.push({
    type: 'runtime',
    value:
      sha + ': reconnecting the v1.1.0 Agent kept its same facts, upgrading that identity to the ' +
      'candidate made the changed Tools routable without a Server restart, and downgrading it returned ' +
      'to the explicit tool_contract_incompatible refusal',
  });
  return 'The actual released v1.1.0 Agent and the candidate Agent coexisted under one new Server with per-Tool, per-target compatibility in both registration orders and across reconnect, upgrade and downgrade.';
});
