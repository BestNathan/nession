'use strict';
// #4711 SC-04: two authorized clients race one Session binding. The stale
// writer is refused by the pinned expected revision before any Agent apply;
// clearing the binding removes the managed baseline; a damaged Agent record
// makes a committed desired revision distinguishable from a failed
// materialization. The Web preview's content-generation invalidation is run
// from the exact checkout as a named test.
const assert = require('node:assert/strict');
const {
  base,
  damageBindingRecord,
  setBindingRaw,
  waitForBinding,
} = require('../../../shared/session-env-capsule-cases.cjs');

const WEB_FILE =
  'src/capabilities/env/hooks/__tests__/integration/useBindingPreview.test.ts';
const WEB_TEST =
  'invalidates a cached preview body when the same profile identity changes (#4711)';

async function run() {
  const runtime = base.runtimeFromEnv();
  const profileA = base.unique('sc04-a') + '.env';
  const profileB = base.unique('sc04-b') + '.env';
  const sessionName = base.unique('sc04-session');
  const refA = { name: profileA, source: 'server' };
  const refB = { name: profileB, source: 'server' };
  const socketA = await base.openSocket('ws://127.0.0.1:' + runtime.server_port + '/ws');
  const socketB = await base.openSocket('ws://127.0.0.1:' + runtime.server_port + '/ws');
  const created = [];
  const evidence = [];
  try {
    await base.authenticate(socketA, 'sc04-a');
    await base.authenticate(socketB, 'sc04-b');
    await base.waitForAgent(socketA, 'sc04');
    await base.writeProfile(socketA, profileA, 'MODE=a\n');
    await base.writeProfile(socketA, profileB, 'MODE=b\n');

    const sessionId = await base.createSession(socketA, sessionName, runtime.home);
    created.push(sessionId);
    const first = await setBindingRaw(socketA, sessionId, [refA]);
    if (!first?.success) throw new Error('initial set failed: ' + JSON.stringify(first));
    const baseRevision = first.binding.desired_revision;
    await base.waitForTmuxEnvironment(runtime.tmux_socket, sessionName, 'MODE', 'a', 'initial materialization');

    const readA = await base.getBinding(socketA, sessionId, base.unique('sc04-get-a'));
    const readB = await base.getBinding(socketB, sessionId, base.unique('sc04-get-b'));
    assert.equal(readA.binding.desired_revision, baseRevision);
    assert.equal(readB.binding.desired_revision, baseRevision);

    const winner = await setBindingRaw(socketA, sessionId, [refB], baseRevision);
    if (!winner?.success) throw new Error('the first writer should win: ' + JSON.stringify(winner));
    assert.equal(winner.binding.desired_revision, baseRevision + 1);
    await base.waitForTmuxEnvironment(runtime.tmux_socket, sessionName, 'MODE', 'b', 'the winner is materialized');

    const stale = await setBindingRaw(socketB, sessionId, [refA], baseRevision);
    assert.equal(stale?.success, false);
    assert.equal(stale?.refusal, 'revision_conflict');
    assert.equal(stale?.binding ?? null, null);
    assert.match(String(stale?.error), /revision_conflict/);
    await new Promise((resolve) => setTimeout(resolve, 500));
    const afterRefusal = await base.getBinding(socketB, sessionId, base.unique('sc04-after-refusal'));
    assert.equal(afterRefusal.binding.desired_revision, baseRevision + 1);
    assert.deepEqual(
      afterRefusal.binding.desired_profiles.map((entry) => entry.profile.name),
      [profileB],
      'the refused writer must not persist its selection',
    );
    if (base.tmuxEnvironment(runtime.tmux_socket, sessionName, 'MODE') !== 'b') {
      throw new Error('the refused writer reached the Agent');
    }
    evidence.push(
      'two authenticated clients read revision ' + baseRevision +
      '; the first replace won revision ' + (baseRevision + 1) +
      ' and materialized MODE=b; the stale replace was refused with revision_conflict, ' +
      'persisted nothing and left tmux at MODE=b',
    );

    const cleared = await setBindingRaw(socketA, sessionId, [], baseRevision + 1);
    if (!cleared?.success) throw new Error('clear failed: ' + JSON.stringify(cleared));
    await base.waitForTmuxEnvironment(
      runtime.tmux_socket,
      sessionName,
      'MODE',
      null,
      'clearing the binding removes the managed baseline',
    );
    const emptyObservation = await base
      .request(
        socketA,
        'server.session.env.effective.get',
        { session_id: sessionId, include_values: false },
        base.unique('sc04-effective-empty'),
        30_000,
      )
      .then((reply) => reply.payload);
    assert.equal(emptyObservation?.success, true);
    assert.equal(emptyObservation.effective?.keys?.length ?? 0, 0);
    evidence.push(
      'an empty binding was committed at revision ' + cleared.binding.desired_revision +
      ', MODE was removed from tmux and the effective observation reports no managed keys',
    );

    // Re-establish a record, then make it unreadable. A subsequent committed
    // desired revision must fail materialization without pretending the Session
    // is in sync.
    const reestablished = await setBindingRaw(
      socketA,
      sessionId,
      [refA],
      cleared.binding.desired_revision,
    );
    if (!reestablished?.success) {
      throw new Error('re-establish failed: ' + JSON.stringify(reestablished));
    }
    // The shell converges at its next prompt.
    base.tmuxSendKeys(runtime.tmux_socket, sessionName, '');
    await waitForBinding(
      socketA,
      sessionId,
      (binding) => binding?.observed?.status === 'in_sync',
      'the re-established binding converges',
    );
    damageBindingRecord(runtime, sessionName);
    const failed = await setBindingRaw(
      socketA,
      sessionId,
      [refB],
      reestablished.binding.desired_revision,
    );
    assert.equal(failed?.success, false);
    assert.ok(failed?.binding, 'a committed desired revision is still reported');
    assert.equal(
      failed.binding.desired_revision,
      reestablished.binding.desired_revision + 1,
      'the desired revision advanced',
    );
    assert.equal(
      failed.binding.observed?.status,
      'error',
      'the failed materialization is observed as an error: ' + JSON.stringify(failed),
    );
    assert.match(String(failed?.error), /record|could not be read|parse/i);
    const divergence = await base.getBinding(socketA, sessionId, base.unique('sc04-divergence'));
    assert.equal(divergence.binding.desired_revision, failed.binding.desired_revision);
    assert.equal(divergence.binding.observed?.status, 'error');
    evidence.push(
      'after damaging the durable Agent record, a replace committed desired revision ' +
      failed.binding.desired_revision + ' but returned success=false with observed status ' +
      'error; the re-read kept the desired/observed divergence instead of claiming in_sync',
    );

    const web = base.runWebTestsWithNames([WEB_FILE], [WEB_TEST]);
    evidence.push(
      'exact checkout Web test ran: ' + WEB_TEST + ' (' + web.files.join(', ') + ')',
    );
    return {
      summary:
        'Two clients raced one isolated Session: the pinned revision refused the stale ' +
        'writer before any Agent apply, an empty binding removed the managed baseline, a ' +
        'damaged record made a committed desired revision distinguishable from failed ' +
        'materialization, and an identity-stable Profile rewrite invalidated the preview cache',
      evidence,
    };
  } finally {
    for (const sessionId of created) {
      try {
        await base.killSession(socketA, sessionId, base.unique('sc04-kill'));
      } catch {
        // Best-effort cleanup only.
      }
    }
    socketA.close();
    socketB.close();
  }
}

run().then(
  (result) => {
    process.stdout.write(
      JSON.stringify({
        status: 'pass',
        summary: result.summary,
        evidence: result.evidence.map((value) => ({ type: 'runtime', value: String(value) })),
      }) + '\n',
    );
  },
  (error) => {
    process.stdout.write(
      JSON.stringify({
        status: 'fail',
        summary: String(error && error.stack ? error.stack : error).slice(-4400),
        evidence: [{ type: 'runtime', value: 'the exact-SHA #4711 SC-04 steps did not pass' }],
      }) + '\n',
    );
    process.exitCode = 1;
  },
);
