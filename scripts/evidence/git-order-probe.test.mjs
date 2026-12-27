// Test the observer with controlled protocol responses. This test produces no
// deployed evidence and has no cluster or broker capability.
import test from 'node:test';
import assert from 'node:assert/strict';
import { measure } from './git-order-probe.mjs';
import { verifyGitOrder } from './issue-session-case.mjs';

const owned = {agent:'slot', name:'owned', instance:'00000000-0000-4000-8000-000000000001', workspace:'/work'};
async function run(mode) {
  const release = Promise.withResolvers();
  let index = [], revision = 0, blocked = false;
  const snapshot = token => ({state:'ok',snapshot:{root:owned.workspace, token}});
  async function central(wire, body) {
    assert.equal(body.agent_id, owned.agent);
    if (wire === 'git.status') return snapshot('a');
    assert.equal(wire, 'git.stage');
    if (body.session !== 'slot:owned') {
      if (mode === 'write') index = ['probe.txt'];
      return {error:mode === 'fallback' ? 'parse_error' : 'invalid_request'};
    }
    blocked = true;
    await release.promise;
    index = ['probe.txt'];
    return snapshot('b');
  }
  async function peer(wire, body) {
    assert.equal(body.name, owned.name);
    if (wire.endsWith('.update')) {
      assert.equal(body.expected_instance_id, owned.instance);
      if (mode !== 'overtake') await release.promise;
      revision++;
    }
    return {instance_id:mode === 'foreign' ? 'other' : owned.instance,metadata:{revision,title:owned.name}};
  }
  async function fixture(step) {
    if (step === 'blocked') assert.ok(blocked);
    if (step === 'release') release.resolve();
    return step === 'index' ? index : true;
  }
  return measure(owned, central, peer, fixture);
}

test('Git Case accepts guarded completion and rejects invalid observations', async () => {
  verifyGitOrder(await run('fifo'), owned.instance);
  for (const mode of ['overtake','write','fallback','foreign']) {
    await assert.rejects(run(mode), {name:'AssertionError'});
  }
});
