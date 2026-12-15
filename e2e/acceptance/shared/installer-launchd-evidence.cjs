'use strict';

// Consumes independent observations from a disposable native fixture. The
// trusted caller must supply the Run/Attempt, SHA, and artifact identities.
// This module neither admits a run nor invokes the installer or launchctl.
const assert = require('node:assert/strict');
const path = require('node:path');

const releaseBinaries = ['nession', 'nession-agent', 'nession-server'];

function processInstance(instance) {
  assert.ok(Number.isSafeInteger(instance.pid) && instance.pid > 1, 'invalid PID');
  assert.ok(typeof instance.boot === 'string' && instance.boot.length > 0, 'missing boot identity');
  assert.match(instance.start, /^[1-9][0-9]*$/, 'missing native start identity');
  assert.ok(Number.isSafeInteger(instance.pgid) && instance.pgid > 1, 'invalid process group');
}

function verifyDomainReadbacks(sample, target, job) {
  const gui = path.posix.dirname(target);
  const user = gui.replace(/^gui\//, 'user/');
  assert.deepEqual(Object.keys(sample.domainReadbacks).sort(), [gui, user],
    'expected explicit GUI and user domain observations');
  const [guiReadback, userReadback] = [sample.domainReadbacks[gui], sample.domainReadbacks[user]];
  assert.deepEqual(guiReadback, job, 'GUI domain does not match the expected job or absence');
  if (userReadback !== null) {
    assert.ok(job !== null, 'user-domain job survived GUI quiescence');
    assert.deepEqual(userReadback, job, 'user domain names another job instead of the GUI alias');
  }
}

function serving(sample, release) {
  assert.equal(sample.jobs.length, 1, 'expected a unique loaded job');
  const [job] = sample.jobs;
  processInstance(sample.agent);
  assert.ok(path.isAbsolute(job.statePath || ''), 'missing absolute manager state pin');
  assert.deepEqual(job.instance, sample.agent, 'launchd and the native process disagree');
  assert.equal(job.registrationPath, sample.registration.path, 'wrong loaded registration');
  assert.deepEqual(sample.listenerOwners, [sample.agent], 'expected one owning listener');
  assert.deepEqual(sample.current, release, 'wrong Current release or executable digest');
  assert.equal(job.executableSha256, release.executableSha256, 'wrong loaded executable');
  assert.equal(sample.servingRelease, release.version, 'wrong serving release');
  return job;
}

function preserved(baseline, sample) {
  assert.deepEqual(sample.registration, baseline.registration, 'registration or enablement changed');
  assert.deepEqual(sample.tmux, baseline.tmux, 'tmux server, pane, or sentinel changed');
  assert.equal(sample.configSha256, baseline.configSha256, 'configuration changed');
  assert.equal(sample.stateSha256, baseline.stateSha256, 'identity or credential state changed');
}

function verifyPublication(before, quiesced, published, after, candidate, target) {
  assert.ok(Number.isSafeInteger(published.sequence) && quiesced.sequence < published.sequence &&
    published.sequence < after.sequence, 'publication is outside the observed transaction interval');
  preserved(before, published);
  assert.deepEqual(published.jobs, [], 'a job loaded before rollback');
  verifyDomainReadbacks(published, target, null);
  assert.deepEqual(published.listenerOwners, [], 'a listener appeared before rollback');
  assert.deepEqual(published.current, candidate, 'candidate was never published');
  assert.equal(published.journal.phase, 'binary-swap', 'missing publication journal');
  assert.equal(published.journal.mode, 'quiescing', 'candidate activation was already authorized');
  assert.equal(published.journal.managerTarget, target, 'publication journal bound a different job');
  assert.equal(published.journal.agentStep, 'stopped', 'publication did not preserve durable stop intent');
}

function verifyManagerActions(actions, result, before, quiesced, after, target, registrationPath, rollback) {
  processInstance(result.installer);
  const restorer = rollback ? result.recoveryInstaller : result.installer;
  processInstance(restorer);
  assert.equal(result.installer.boot, before.agent.boot, 'installer is outside the fixture boot');
  assert.equal(restorer.boot, before.agent.boot, 'restorer is outside the fixture boot');
  if (rollback) {
    assert.notEqual(restorer.start, result.installer.start, 'rollback requires a separate recovery instance');
  }
  assert.equal(actions.length, 2, 'expected only the two launchd control actions');
  const [stop, start] = actions;
  const domain = path.posix.dirname(target);
  for (const [action, args, parent, earlier, later] of [
    [stop, ['bootout', target], result.installer, before, quiesced],
    [start, ['bootstrap', domain, registrationPath], restorer, quiesced, after],
  ]) {
    assert.equal(action.executable, '/bin/launchctl', 'wrong manager executable');
    assert.deepEqual(action.args, args, 'unexpected launchd control arguments');
    assert.deepEqual(action.parent, parent, 'manager action was not issued by the installer instance');
    assert.equal(action.exitCode, 0, 'launchd control action failed');
    assert.ok(Number.isSafeInteger(action.sequence) && earlier.sequence < action.sequence &&
      action.sequence < later.sequence, 'launchd action is outside the observed transaction interval');
  }
}

function verifyInstallerLaunchdEvidence(expected, observed) {
  assert.match(expected.source.sha, /^[a-f0-9]{40}$/);
  assert.equal(expected.source.platform, 'darwin');
  for (const id of [expected.source.run, expected.source.attempt, expected.uid]) {
    assert.ok(Number.isSafeInteger(id) && id > 0, 'missing trusted run, attempt, or UID');
  }
  assert.deepEqual(observed.source, expected.source, 'wrong source, platform, run or attempt');
  assert.notEqual(expected.current.version, expected.candidate.version, 'expected cross-release install');
  assert.notEqual(expected.current.executableSha256, expected.candidate.executableSha256);
  for (const release of [expected.current, expected.candidate]) {
    assert.match(release.executableSha256, /^[a-f0-9]{64}$/);
    assert.deepEqual(Object.keys(release.binarySha256).sort(), releaseBinaries, 'incomplete release digest set');
    for (const digest of Object.values(release.binarySha256)) assert.match(digest, /^[a-f0-9]{64}$/);
    assert.equal(release.binarySha256.nession, release.executableSha256, 'inconsistent CLI digest');
  }

  const target = `gui/${expected.uid}/com.nession.agent`;
  assert.ok(path.isAbsolute(expected.registrationPath || ''), 'missing trusted registration path');
  assert.ok(path.isAbsolute(expected.statePath || ''), 'missing trusted state pin');
  for (const scenario of ['upgrade', 'rollback']) {
    const { before, quiesced, published, after, result, actions } = observed[scenario];
    assert.ok(Number.isSafeInteger(before.sequence) && Number.isSafeInteger(quiesced.sequence) &&
      Number.isSafeInteger(after.sequence) && before.sequence < quiesced.sequence &&
      quiesced.sequence < after.sequence, 'observations are out of order');
    assert.equal(result.installerSha256, expected.candidate.executableSha256, 'wrong installer binary');
    const initial = serving(before, expected.current);
    assert.equal(initial.target, target, 'wrong launchd domain or label');
    verifyDomainReadbacks(before, target, initial);
    assert.equal(initial.registrationPath, expected.registrationPath, 'registration outside the fixture');
    assert.equal(initial.statePath, expected.statePath, 'state pin outside the fixture');
    assert.equal(before.tmux.createdThroughAgent, true, 'pane must originate through the Agent');
    for (const instance of [before.tmux.server, before.tmux.pane]) {
      processInstance(instance);
      assert.equal(instance.boot, before.agent.boot);
      assert.notEqual(instance.pgid, before.agent.pgid, 'tmux shares the Agent launchd process group');
    }
    for (const digest of [before.registration.sha256, before.configSha256,
      before.stateSha256, before.tmux.sentinelSha256]) {
      assert.match(digest, /^[a-f0-9]{64}$/);
    }
    assert.ok(['default', 'enabled'].includes(before.registration.enablement), 'unverified enablement');
    assert.equal(before.journal, null, 'unexpected pending transaction at baseline');

    preserved(before, quiesced);
    assert.deepEqual(quiesced.jobs, [], 'job is still loaded or respawned');
    verifyDomainReadbacks(quiesced, target, null);
    assert.deepEqual(quiesced.listenerOwners, [], 'listener is still owned');
    assert.equal(quiesced.originalInstanceAlive, false, 'original process instance survived');
    assert.equal(quiesced.listenerRebindSucceeded, true, 'listener did not release');
    assert.deepEqual(quiesced.current, expected.current, 'Current changed before quiescence');
    assert.equal(quiesced.journal.phase, 'staging', 'expected pre-publication journal');
    assert.equal(quiesced.journal.managerTarget, target, 'journal bound a different job');
    assert.equal(quiesced.journal.agentStep, 'stopped', 'manager stop was not durably recorded');

    const rollback = scenario === 'rollback';
    verifyManagerActions(actions, result, before, quiesced, after, target, expected.registrationPath, rollback);
    if (rollback) {
      assert.equal(result.recoveryInstallerSha256, expected.candidate.executableSha256, 'wrong recovery installer binary');
      verifyPublication(before, quiesced, published, after, expected.candidate, target);
      assert.ok(actions[1].sequence > published.sequence, 'bootstrap preceded the rollback checkpoint');
    }
    const final = serving(after, rollback ? expected.current : expected.candidate);
    assert.equal(final.target, target, 'manager target changed during restoration');
    verifyDomainReadbacks(after, target, final);
    assert.equal(final.statePath, initial.statePath, 'manager state pin changed');
    assert.equal(after.agent.boot, before.agent.boot);
    assert.notDeepEqual(after.agent, before.agent, 'expected a different native instance');
    assert.notEqual(after.agent.start, before.agent.start, 'process group alone cannot prove restart');
    assert.equal(after.journal, null, 'transaction remained pending');
    preserved(before, after);
    assert.equal(result.receiptCount, 1, 'expected exactly one authoritative outcome');
    assert.equal(result.outcome, rollback ? 'rolled-back' : 'committed');
    // The debug commit fault runs after binary validation and before the
    // journal authorizes any candidate daemon to write durable state.
    assert.equal(result.abortAfter, rollback ? 'commit' : null);
  }
}

module.exports = { verifyInstallerLaunchdEvidence };
