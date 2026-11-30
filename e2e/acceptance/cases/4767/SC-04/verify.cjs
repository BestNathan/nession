'use strict';
// #4767 SC-04: against a real installed Claude CLI in an isolated Session,
// status observes the actual conversation id at start, across a shell cwd
// change + resume, and after a controlled /clear and /resume. A Session-scoped
// read selects that verified current id and never falls back to the previous
// transcript; direct reads of the old id remain valid; a stale submit and a
// stale Session incarnation are refused. The installed CLI version and the
// observed /compact/fork capability are recorded, never guessed.
//
// `runner: live-cli` means this Case only runs in the credentialed Acceptance
// step. A missing gateway or CLI is a hard failure, never a green Pending.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const { targetSha } = require('../../../shared/mcp-cases.cjs');
const {
  createSession,
  enter,
  exitClaude,
  lastLines,
  oneLine,
  runLive,
  seedConversation,
  settleClaude,
  startLiveStack,
  status,
  submit,
  waitFor,
  waitForStatus,
} = require('../../../shared/claude-live.cjs');

function directRead(stack, conversationId, extra = {}) {
  return stack.mcp.call('nession_claude_get_conversation', {
    agent_id: stack.agentId,
    conversation_id: conversationId,
    ...extra,
  });
}

function sessionRead(stack, extra = {}) {
  return stack.mcp.call('nession_claude_get_conversation', {
    agent_id: stack.agentId,
    session_id: stack.sessionId,
    ...extra,
  });
}

function cliHelp(stack) {
  const bin = path.join(stack.cli.bin_dir, 'claude');
  const help = spawnSync(bin, ['--help'], { encoding: 'utf8', timeout: 20_000 });
  return String(help.stdout || '') + '\n' + String(help.stderr || '');
}

/**
 * `enter` may answer `pending`: the launch or in-process command was sent but
 * the resulting conversation is not verified yet. A refused reply can still
 * carry the previous conversation id, so the status is checked before any id
 * is trusted.
 */
function enterAccepted(reply, label) {
  if (!reply || (reply.status !== 'entered' && reply.status !== 'pending')) {
    throw new Error(label + ' was not accepted: ' + oneLine(JSON.stringify(reply)));
  }
  return reply;
}

/**
 * `new` mints the conversation id before launching, so its reply names the id
 * to settle on even while pending.
 */
function enteredId(reply, label) {
  if (!reply || !reply.conversation_id) {
    throw new Error(label + ' returned no conversation id: ' + oneLine(JSON.stringify(reply)));
  }
  return reply.conversation_id;
}

runLive(async ({ evidence }) => {
  try {
    return await liveBody({ evidence });
  } catch (error) {
    // The acceptance contract requires a single-line failure summary; Node's
    // assertion diff and settleClaude's pane dump are multiline.
    throw new Error(oneLine(error && error.message ? error.message : String(error), 4000));
  }
});

async function liveBody({ evidence }) {
  const sha = targetSha();
  const stack = await startLiveStack();
  try {
    await createSession(stack);
    const version = stack.cli.resolved;
    const help = cliHelp(stack);

    const first = enterAccepted(await enter(stack, 'new'), 'enter(new)');
    const id1 = enteredId(first, 'enter(new)');
    // A pending launch is truthful, not a failure: settle the returned id.
    const started = await settleClaude(stack, { expectedConversationId: id1 });
    assert.equal(started.conversation_id, id1, 'status did not observe the started conversation id');
    await seedConversation(stack, id1);

    const seeded = await directRead(stack, id1, { limit: 50 });
    assert.equal(seeded.state, 'ready', 'the seeded conversation is not directly readable');
    assert.equal(seeded.conversation.id, id1);
    evidence.push({
      type: 'runtime',
      value:
        'exact SHA ' + sha + ': CLI ' + stack.cli.requested + ' (resolved ' + version +
        '); enter(new) answered ' + first.status + ' for id ' + id1 + ' and status verified that id; a direct conversation_id read needed no Session and returned the seeded page',
    });

    // Controlled /clear: the in-process path must observe a new actual id.
    const cleared = enterAccepted(await enter(stack, 'new'), 'in-process /clear');
    const id2 = enteredId(cleared, 'in-process /clear');
    assert.ok(id2 !== id1, 'the cleared conversation did not change identity');
    await settleClaude(stack, { expectedConversationId: id2 });
    assert.equal((await status(stack)).conversation_id, id2);
    const current = await sessionRead(stack);
    assert.equal(
      current.conversation_id,
      id2,
      'the Session selector did not select the verified current id: ' + JSON.stringify(current),
    );
    assert.ok(
      current.state === 'pending' || current.state === 'ready',
      'the Session selector returned an unusable state: ' + JSON.stringify(current),
    );
    assert.notEqual(current.conversation_id, id1, 'the Session selector fell back to the old id');
    assert.equal((await directRead(stack, id1)).state, 'ready', 'the old direct id stopped reading');
    evidence.push({
      type: 'runtime',
      value: 'controlled /clear moved status to ' + id2 + '; the Session selector returned ' +
        id2 + ' in state ' + current.state + ' and never ' + id1 +
        '; the direct read of ' + id1 + ' remained ready',
    });

    // Controlled /resume back to the persisted conversation. Claude Code
    // scopes an in-process /resume to the current project directory, so this
    // runs before the cwd change; the external resume across a changed cwd
    // follows it.
    const back = enterAccepted(await enter(stack, 'resume', id1), 'enter(resume)');
    await settleClaude(stack, { expectedConversationId: id1 });
    assert.equal((await status(stack)).conversation_id, id1);
    const sessionNow = await sessionRead(stack);
    assert.equal(sessionNow.conversation_id, id1);
    assert.equal(sessionNow.state, 'ready');
    evidence.push({
      type: 'runtime',
      value: 'controlled /resume (enter answered ' + back.status + ') returned status and the Session selector to ' + id1 +
        ' with a ready page; both ids were observed, not inferred from recency',
    });

    // A shell cwd change, then resume the same conversation from the new cwd
    // through the external launch path.
    await exitClaude(stack);
    const other = path.join(stack.dir, 'other-cwd');
    fs.mkdirSync(other, { recursive: true });
    stack.sendLiteral('cd ' + other);
    stack.sendLiteral('pwd');
    await waitFor('the shell cwd to move', () => {
      return stack.capture().includes(other) ? true : null;
    }, { timeoutMs: 20_000, intervalMs: 500 });
    const resumed = enterAccepted(await enter(stack, 'resume', id1), 'enter(resume)');
    await settleClaude(stack, { expectedConversationId: id1 });
    const afterCwd = await status(stack);
    assert.equal(afterCwd.conversation_id, id1, 'status lost the actual id after a cwd change');
    assert.equal((await directRead(stack, id1)).state, 'ready');
    evidence.push({
      type: 'runtime',
      value: 'after exiting Claude, changing the Session shell cwd to ' + other +
        ', and resuming (enter answered ' + resumed.status + '), status still observed ' + id1 +
        ' and its direct read stayed ready',
    });

    // Record the installed CLI's observed external-command semantics.
    let compact = 'not-observed';
    stack.sendLiteral('/compact');
    try {
      const idle = await waitForStatus(
        stack,
        (value) => value.process === 'running' && value.activity === 'idle',
        'idle after /compact',
        120_000,
      );
      const pane = stack.capture();
      const unsupported = /unknown command|not found|not available/i.test(pane);
      compact = (unsupported ? 'unsupported by the installed CLI, ' : '') +
        'observed id ' + String(idle.conversation_id) + ' activity ' + idle.activity;
    } catch (error) {
      throw new Error(
        '/compact was sent but the CLI did not return to a verified idle state: ' +
        oneLine(error.message) + '; pane:\n' + lastLines(stack.capture(), 24),
      );
    }
    const forkAdvertised = /--fork-session/.test(help);
    // The installed CLI advertises fork only as the `--fork-session` resume
    // flag, not as an interactive slash command. Record that observed surface
    // rather than sending an unverified `/fork` into the live Session.
    const fork = forkAdvertised
      ? 'advertised via --fork-session; not driven by the interactive Session contract'
      : 'not-advertised';
    evidence.push({
      type: 'runtime',
      value: 'CLI ' + version + ' external semantics: /compact=' + compact +
        '; fork=' + fork + '; evidence comes from the installed binary, not a version allowlist',
    });

    // A stale submit targets a conversation that is no longer verified.
    const currentStatus = await status(stack);
    const staleId = currentStatus.conversation_id === id1 ? id2 : id1;
    const stale = await submit(stack, 'STALE SHOULD NOT BE DELIVERED', staleId);
    assert.equal(stale.status, 'refused', 'a stale conversation id was not refused: ' + JSON.stringify(stale));
    evidence.push({
      type: 'runtime',
      value: 'a submit addressed to stale id ' + staleId + ' while the verified current id was ' +
        currentStatus.conversation_id + ' was refused without sending',
    });

    // A stale Session incarnation must not terminate the live Session.
    let instanceRefused = false;
    try {
      await stack.mcp.call('nession_agent_kill_session', {
        agent_id: stack.agentId,
        name: stack.sessionName,
        expected_instance_id: 'stale-instance-not-this-session',
      });
    } catch (error) {
      instanceRefused =
        /conflict|expected instance|current instance/i.test(
          String(error && error.message ? error.message : error),
        );
    }
    assert.ok(instanceRefused, 'a stale Session instance precondition was not refused as conflict');
    const alive = await status(stack);
    assert.equal(alive.process, 'running', 'the live Session was terminated by a stale kill');
    evidence.push({
      type: 'runtime',
      value: 'a kill naming a stale Session instance was refused as conflict and the live Claude process remained running',
    });

    return (
      'A real ' + version + ' CLI was observed through status at start, after a shell cwd change + resume, and after controlled /clear and /resume: the Session selector followed the verified current id (pending for the fresh /clear, ready for the resumed transcript) and never fell back, direct reads of old ids stayed valid, and stale submit/instance writes were refused'
    );
  } finally {
    await stack.stop();
  }
}
