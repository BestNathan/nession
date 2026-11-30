'use strict';
// Shared exact-SHA steps for the #4711 Session Environment Capsule Cases.
//
// The live half drives the real Server + Agent + tmux and reads the Agent's
// effective-environment observation; the browser half uses the canonical
// fixture routes. Nothing here decides what a criterion means — each Case names
// the steps and evidence it needs.

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const base = require('./session-env-binding-cases.cjs');

const EFFECTIVE_WIRE = 'server.session.env.effective.get';

function effectiveGet(socket, sessionId, includeValues, id) {
  return base
    .request(
      socket,
      EFFECTIVE_WIRE,
      { session_id: sessionId, include_values: includeValues === true },
      id || base.unique('env-4711-effective'),
      45_000,
    )
    .then((reply) => {
      assert.equal(
        reply.payload?.success,
        true,
        EFFECTIVE_WIRE + ' failed: ' + JSON.stringify(reply.payload),
      );
      assert.equal(reply.payload?.session_id, sessionId);
      assert.ok(reply.payload?.effective, 'an effective observation is required');
      return reply.payload.effective;
    });
}

function setBindingRaw(socket, sessionId, profiles, expectedRevision, id) {
  const payload = { session_id: sessionId, profiles };
  if (expectedRevision !== undefined) payload.expected_revision = expectedRevision;
  return base
    .request(
      socket,
      'server.session.env.binding.set',
      payload,
      id || base.unique('env-4711-set'),
      45_000,
    )
    .then((reply) => reply.payload);
}

function reapplyRaw(socket, sessionId, expectedRevision, id) {
  const payload = { session_id: sessionId };
  if (expectedRevision !== undefined) payload.expected_revision = expectedRevision;
  return base
    .request(
      socket,
      'server.session.env.binding.reapply',
      payload,
      id || base.unique('env-4711-reapply'),
      45_000,
    )
    .then((reply) => reply.payload);
}

/** Collect the two value-free invalidation notifications on one socket. */
function collectNotifications(socket, suffix) {
  const events = [];
  const wires = new Set(['server.env.changed', 'server.session.env.changed']);
  const handler = (event) => {
    try {
      const parsed = JSON.parse(String(event.data));
      if (wires.has(parsed.msg_type)) events.push(parsed);
    } catch {
      // A non-JSON frame is not one of these notifications.
    }
  };
  socket.addEventListener('message', handler);
  return {
    events,
    /** Serialize every payload for a secret-canary scan. */
    payloadText() {
      return JSON.stringify(events);
    },
    stop() {
      socket.removeEventListener('message', handler);
    },
    suffix,
  };
}

async function waitFor(predicate, label, timeoutMs = 30_000, intervalMs = 100) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    last = await predicate();
    if (last) return last;
    await new Promise((resolve) => setTimeout(resolve, intervalMs));
  }
  throw new Error(label + ' did not settle within ' + timeoutMs + 'ms');
}

function waitForEffective(socket, sessionId, predicate, label, timeoutMs = 30_000) {
  return waitFor(
    async () => {
      const effective = await effectiveGet(socket, sessionId, true);
      return predicate(effective) ? effective : null;
    },
    label,
    timeoutMs,
  );
}

function waitForBinding(socket, sessionId, predicate, label, timeoutMs = 30_000) {
  return waitFor(
    async () => {
      const reply = await base.getBinding(socket, sessionId, base.unique('env-4711-get'));
      return predicate(reply.binding) ? reply.binding : null;
    },
    label,
    timeoutMs,
  );
}

function tmuxSendKeys(tmuxSocket, sessionName, text) {
  const result = spawnSync(
    'tmux',
    ['-S', tmuxSocket, 'send-keys', '-t', '=' + sessionName + ':', text, 'Enter'],
    { encoding: 'utf8', timeout: 10_000 },
  );
  if (result.status !== 0) {
    throw new Error(
      'tmux send-keys failed: ' + String(result.stderr || result.stdout).trim(),
    );
  }
}

function waitForFile(file, expected, label, timeoutMs = 30_000) {
  return waitFor(
    () => {
      try {
        const content = fs.readFileSync(file, 'utf8');
        return content === expected ? content : null;
      } catch {
        return null;
      }
    },
    label,
    timeoutMs,
  ).then(() => {
    const content = fs.readFileSync(file, 'utf8');
    assert.equal(content, expected, label + ': file content');
    return content;
  });
}

function sessionBindingRecord(runtime, sessionName) {
  return path.join(
    runtime.home,
    '.nession',
    'agent',
    'env-bindings',
    sessionName,
    'binding.json',
  );
}

/** Make the durable record unreadable while keeping the artifacts in place. */
function damageBindingRecord(runtime, sessionName) {
  const file = sessionBindingRecord(runtime, sessionName);
  assert.ok(fs.existsSync(file), 'the Session has a durable binding record');
  fs.writeFileSync(file, '{ damaged #4711', { mode: 0o600 });
  return file;
}

function keyByName(effective, key) {
  return (effective?.keys ?? []).find((entry) => entry.key === key);
}

function assertNoSecret(haystack, secrets, label) {
  for (const secret of secrets) {
    assert.equal(
      String(haystack).includes(secret),
      false,
      label + ' must not contain the synthetic canary ' + secret,
    );
  }
}

module.exports = {
  EFFECTIVE_WIRE,
  assertNoSecret,
  // The Cases use the canonical #2654 helpers plus this file's secret/canary
  // assertion and tmux key sender; keep one `base` surface for both.
  base: { ...base, assertNoSecret, tmuxSendKeys },
  collectNotifications,
  damageBindingRecord,
  effectiveGet,
  keyByName,
  reapplyRaw,
  setBindingRaw,
  sessionBindingRecord,
  tmuxSendKeys,
  waitFor,
  waitForBinding,
  waitForEffective,
  waitForFile,
};
