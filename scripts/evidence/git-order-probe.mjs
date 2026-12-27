// Operator-side only. Inputs come from the fenced lease, never a Case tree.
// The runner gets observations, never either socket or its credentials.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';
import { once } from 'node:events';

async function connect(port, token, method) {
  assert.ok(Number.isInteger(port) && port > 0 && port <= 65535);
  const socket = new WebSocket('ws://127.0.0.1:' + port + '/ws');
  await once(socket, 'open', {signal:AbortSignal.timeout(5000)});
  const pending = new Map();
  socket.addEventListener('message', ({data}) => {
    const frame = JSON.parse(data);
    const accept = pending.get(frame.id);
    if (accept) {
      pending.delete(frame.id);
      accept(frame.payload);
    }
  });
  function call(msg_type, payload) {
    const id = randomUUID();
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(Error('missing correlated response')), 9500);
      pending.set(id, value => { clearTimeout(timeout); resolve(value); });
      socket.send(JSON.stringify({id, msg_type, timestamp: Date.now(), payload}));
    });
  }
  const auth = await call(method, {auth_token:token, client_id:randomUUID()});
  assert.equal(auth.status, 'success');
  return {call, close:() => socket.close()};
}

export async function measure({agent, name, instance, workspace}, central, peer, fixture) {
  const target = {agent_id:agent, session:agent + ':' + name};
  const read = () => peer('agent.session.metadata.get', {name});
  const before = await read();
  assert.equal(before.instance_id, instance);
  assert.equal(before.metadata.revision, 0);
  const status = await central('git.status', {...target, contract_version:2});
  assert.equal(status.state, 'ok');
  assert.equal(status.snapshot.root, workspace);
  assert.ok(status.snapshot.token);
  const change = {agent_id:agent, path:'probe.txt', expected_snapshot:status.snapshot.token};
  const index_before = await fixture('index');
  assert.deepEqual(index_before, []);
  const refused = [];
  for (const [kind, payload] of Object.entries({missing:{}, null:{session:null},
    number:{session:42}, empty:{session:''}, blank:{session:'  '}})) {
    const response = await central('git.stage', {...change,...payload});
    assert.equal(response.error, 'invalid_request');
    refused.push(kind);
  }
  const index_after_refusals = await fixture('index');
  assert.deepEqual(index_after_refusals, []);
  await fixture('arm');
  const stage = central('git.stage', {...target,...change});
  let settled = false;
  const watch = promise => promise.then(value => { settled = true; return value; },
    () => { settled = true; return null; });
  const staged = watch(stage);
  const events = [];
  let update;
  try {
    await fixture('blocked');
    events.push('central.git.stage.blocked');
    update = watch(peer('agent.session.metadata.update', {
      name, expected_instance_id:instance, expected_revision:0, title:name,
    }));
    events.push('peer.metadata.update.sent');
    // A Query on the very same peer socket fences reader progress while the
    // write is held. No assumption about network timing or response delays.
    const capture = await peer('agent.session.capture', {name, expected_instance_id:instance, history_lines:0});
    assert.equal(capture.instance_id, instance);
    events.push('peer.query.answered');
    assert.deepEqual(await fixture('index'), []);
    assert.equal(settled, false);
    events.push('index.empty');
  } finally {
    await fixture('release');
  }
  events.push('barrier.released');
  const written = await update;
  assert.equal(written?.instance_id, instance);
  assert.equal(written.metadata.title, name);
  const after = await read();
  assert.equal(after.instance_id, instance);
  assert.equal(after.metadata.revision, 1);
  assert.equal(after.metadata.title, name);
  events.push('peer.metadata.update.visible');
  const result = await staged;
  assert.equal(result?.state, 'ok');
  assert.ok(result.snapshot.token);
  assert.notEqual(result.snapshot.token, status.snapshot.token);
  const index_after_release = await fixture('index');
  assert.deepEqual(index_after_release, ['probe.txt']);
  events.push('central.git.stage.confirmed');
  return {operation:'git-session-mutation-order', session_instance:instance, refused,
    index_before, index_after_refusals, index_after_release, events,
    revision_before:before.metadata.revision, revision_after:after.metadata.revision};
}

async function main() {
  const input = createInterface({input:process.stdin})[Symbol.asyncIterator]();
  const next = async () => JSON.parse((await input.next()).value);
  const setup = await next();
  const central = await connect(setup.serverPort, setup.serverToken, 'server.auth');
  let peer;
  const fixture = async operation => {
    process.stdout.write(JSON.stringify({operation}) + '\n');
    return next();
  };
  try {
    peer = await connect(setup.peerPort, setup.peerToken, 'client.auth');
    const proof = await measure(setup, central.call, peer.call, fixture);
    process.stdout.write(JSON.stringify({proof}) + '\n');
    process.stdin.destroy();
  } finally {
    central.close();
    peer?.close();
  }
}

if (process.argv[1]?.endsWith('/git-order-probe.mjs')) {
  main().catch(() => { process.exitCode = 1; process.stdin.destroy(); });
}
