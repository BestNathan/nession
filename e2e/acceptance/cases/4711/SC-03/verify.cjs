'use strict';
// #4711 SC-03: the effective observation is value-free by default, reveals an
// exact allowlisted synthetic value when asked, and never carries a canary;
// unauthenticated/unknown-Session requests are refused; the existing binding
// wire and the identity-only invalidation notifications stay value-free.
const assert = require('node:assert/strict');
const {
  base,
  collectNotifications,
  effectiveGet,
  keyByName,
  setBindingRaw,
} = require('../../../shared/session-env-capsule-cases.cjs');

async function run() {
  const runtime = base.runtimeFromEnv();
  const profileName = base.unique('sc03-profile') + '.env';
  const sessionName = base.unique('sc03-session');
  const publicValue = 'synthetic-public-' + process.pid;
  const secretCanary = 'synthetic-secret-canary-' + process.pid;
  const profile = { name: profileName, source: 'server' };
  const socket = await base.openSocket('ws://127.0.0.1:' + runtime.server_port + '/ws');
  const created = [];
  const evidence = [];
  let notifications = null;
  try {
    await base.authenticate(socket, 'sc03');
    await base.waitForAgent(socket, 'sc03');
    await base.writeProfile(
      socket,
      profileName,
      'CAPSULE_PUBLIC=' + publicValue + '\nCAPSULE_SECRET=' + secretCanary + '\n',
    );
    const sessionId = await base.createSession(socket, sessionName, runtime.home);
    created.push(sessionId);

    notifications = collectNotifications(socket, 'sc03');
    const set = await setBindingRaw(socket, sessionId, [profile]);
    if (!set?.success) throw new Error('binding set failed: ' + JSON.stringify(set));
    await setBindingRaw(socket, sessionId, [profile], set.binding.desired_revision);
    // Re-write the same content while the collector is live so the value-free
    // profile invalidation is exercised too.
    await base.writeProfile(
      socket,
      profileName,
      'CAPSULE_PUBLIC=' + publicValue + '\nCAPSULE_SECRET=' + secretCanary + '\n',
    );

    const defaultObservation = await effectiveGet(socket, sessionId, false);
    const publicDefault = keyByName(defaultObservation, 'CAPSULE_PUBLIC');
    const secretDefault = keyByName(defaultObservation, 'CAPSULE_SECRET');
    assert.equal(publicDefault?.availability, 'redacted');
    assert.equal(publicDefault?.display_value ?? null, null);
    assert.equal(secretDefault?.availability, 'redacted');
    assert.equal(secretDefault?.display_value ?? null, null);
    base.assertNoSecret(
      JSON.stringify(defaultObservation),
      [publicValue, secretCanary],
      'the default effective observation',
    );

    const revealed = await effectiveGet(socket, sessionId, true);
    assert.equal(keyByName(revealed, 'CAPSULE_PUBLIC')?.availability, 'available');
    assert.equal(keyByName(revealed, 'CAPSULE_PUBLIC')?.display_value, publicValue);
    assert.equal(keyByName(revealed, 'CAPSULE_SECRET')?.availability, 'redacted');
    assert.equal(keyByName(revealed, 'CAPSULE_SECRET')?.display_value ?? null, null);
    base.assertNoSecret(
      JSON.stringify(revealed),
      [secretCanary],
      'the value-request observation',
    );
    evidence.push(
      'default observation redacted both synthetic values; include_values revealed ' +
      'only the exact allowlisted CAPSULE_PUBLIC and never the secret canary',
    );

    const binding = await base.getBinding(socket, sessionId, base.unique('sc03-binding'));
    base.assertNoSecret(
      JSON.stringify(binding),
      [publicValue, secretCanary],
      'the Session binding wire',
    );
    evidence.push('server.session.env.binding.get remained value-free');

    const anonymous = await base.openSocket(
      'ws://127.0.0.1:' + runtime.server_port + '/ws',
    );
    try {
      const refusal = await base.request(
        anonymous,
        'server.session.env.effective.get',
        { session_id: sessionId, include_values: true },
        base.unique('sc03-anon'),
        20_000,
      );
      assert.equal(refusal.payload?.success, false);
      assert.match(String(refusal.payload?.error), /Not authenticated/);
      assert.equal(refusal.payload?.effective ?? null, null);
      base.assertNoSecret(JSON.stringify(refusal.payload), [publicValue, secretCanary], 'the anonymous refusal');
    } finally {
      anonymous.close();
    }

    const unknown = await base.request(
      socket,
      'server.session.env.effective.get',
      { session_id: 'devbox-not-there:missing', include_values: true },
      base.unique('sc03-unknown'),
      20_000,
    );
    assert.equal(unknown.payload?.success, false);
    assert.match(String(unknown.payload?.error), /not found/);
    assert.equal(unknown.payload?.effective ?? null, null);
    if (String(unknown.payload?.error).length > 500) {
      throw new Error('the refusal error is not bounded');
    }
    evidence.push('unauthenticated and unknown-Session effective requests were refused before any observation');

    // Give the identity-only notifications a beat to arrive, then scan them.
    await new Promise((resolve) => setTimeout(resolve, 300));
    if (notifications.events.length === 0) {
      throw new Error('no value-free binding/profile invalidation was observed');
    }
    base.assertNoSecret(
      notifications.payloadText(),
      [publicValue, secretCanary],
      'the invalidation notifications',
    );
    evidence.push(
      notifications.events.length +
        ' identity-only invalidation notification(s) carried no profile content or synthetic value',
    );

    return {
      summary:
        'The effective observation denied both synthetic values by default, revealed only ' +
        'the exact allowlisted key when values were requested, refused unauthenticated and ' +
        'unknown-Session callers, and kept the binding wire and invalidation notifications free ' +
        'of the secret canary',
      evidence,
    };
  } finally {
    notifications?.stop();
    for (const sessionId of created) {
      try {
        await base.killSession(socket, sessionId, base.unique('sc03-kill'));
      } catch {
        // Best-effort cleanup only.
      }
    }
    socket.close();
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
        evidence: [{ type: 'runtime', value: 'the exact-SHA #4711 SC-03 steps did not pass' }],
      }) + '\n',
    );
    process.exitCode = 1;
  },
);
