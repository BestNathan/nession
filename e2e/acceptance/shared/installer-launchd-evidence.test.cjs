'use strict';

const assert = require('node:assert/strict');
const test = require('node:test');
const { verifyInstallerLaunchdEvidence } = require('./installer-launchd-evidence.cjs');

const digest = letter => letter.repeat(64);
const release = (version, cli) => ({
  version, executableSha256: digest(cli),
  binarySha256: { nession: digest(cli), 'nession-agent': digest('2'), 'nession-server': digest('3') },
});
const expected = {
  source: { sha: 'a'.repeat(40), run: 4, attempt: 1, platform: 'darwin' },
  uid: 501,
  registrationPath: '/isolated/LaunchAgents/com.nession.agent.plist',
  statePath: '/isolated/custom.pid',
  current: release('1.4.6', 'b'),
  candidate: release('1.4.7', 'c'),
};

function instance(pid, pgid = pid) {
  return { pid, boot: 'fixture-boot-1', start: String(pid * 10), pgid };
}

const domains = gui => ({ 'gui/501': gui, 'user/501': gui });

function syntheticScenario(rollback) {
  const target = 'gui/501/com.nession.agent';
  const installer = instance(75);
  const recoveryInstaller = rollback ? instance(92) : null;
  const stable = {
    registration: { path: expected.registrationPath, sha256: digest('d'), enablement: 'enabled' },
    configSha256: digest('e'), stateSha256: digest('f'),
    tmux: { server: instance(81), pane: instance(82), createdThroughAgent: true, sentinelSha256: digest('1') },
  };
  const sample = (sequence, release, agent) => {
    const job = { target, instance: agent, executableSha256: release.executableSha256,
      registrationPath: expected.registrationPath, statePath: expected.statePath };
    return {
      ...structuredClone(stable), sequence, agent,
      jobs: [job], domainReadbacks: domains(job),
      listenerOwners: [agent], current: release, servingRelease: release.version, journal: null,
    };
  };
  return {
    before: sample(1, expected.current, instance(74)),
    quiesced: {
      ...structuredClone(stable), sequence: 3, jobs: [], domainReadbacks: domains(null),
      listenerOwners: [], current: expected.current,
      originalInstanceAlive: false, listenerRebindSucceeded: true,
      journal: { phase: 'staging', managerTarget: target, agentStep: 'stopped' },
    },
    published: rollback ? {
      ...structuredClone(stable), sequence: 4, jobs: [], domainReadbacks: domains(null), listenerOwners: [],
      current: structuredClone(expected.candidate),
      journal: { phase: 'binary-swap', mode: 'quiescing', managerTarget: target, agentStep: 'stopped' },
    } : null,
    after: sample(7, rollback ? expected.current : expected.candidate, instance(93)),
    actions: [
      { sequence: 2, executable: '/bin/launchctl', args: ['bootout', target], parent: installer, exitCode: 0 },
      { sequence: 6, executable: '/bin/launchctl', args: ['bootstrap', 'gui/501', expected.registrationPath],
        parent: recoveryInstaller ?? installer, exitCode: 0 },
    ],
    result: {
      installer, recoveryInstaller,
      installerSha256: expected.candidate.executableSha256, receiptCount: 1,
      recoveryInstallerSha256: rollback ? expected.candidate.executableSha256 : null,
      outcome: rollback ? 'rolled-back' : 'committed', abortAfter: rollback ? 'commit' : null,
    },
  };
}

test('accepts the synthetic paired upgradable and recoverable receipt shape', () => {
  verifyInstallerLaunchdEvidence(expected, {
    source: structuredClone(expected.source), upgrade: syntheticScenario(false), rollback: syntheticScenario(true),
  });
});

for (const [name, mutate, failure] of [
  ['different candidate source', sample => { sample.source.sha = 'b'.repeat(40); }, /wrong source/],
  ['incorrect installer digest', sample => { sample.rollback.result.installerSha256 = digest('4'); }, /wrong installer binary/],
  ['verifier-created tmux pane', sample => { sample.upgrade.before.tmux.createdThroughAgent = false; }, /originate/],
  ['tmux shares launchd process group', sample => { sample.upgrade.before.tmux.pane.pgid = 74; }, /process group/],
  ['job still registered during stop', sample => { sample.rollback.quiesced.jobs = sample.rollback.before.jobs; }, /respawned/],
  ['missing user-domain readback', sample => {
    delete sample.upgrade.before.domainReadbacks['user/501'];
  }, /explicit GUI and user domain observations/],
  ['distinct user-domain job', sample => {
    sample.upgrade.before.domainReadbacks['user/501'] = {
      ...sample.upgrade.before.jobs[0], instance: instance(97),
    };
  }, /another job/],
  ['user-domain job survives bootout', sample => {
    sample.rollback.quiesced.domainReadbacks['user/501'] = sample.rollback.before.jobs[0];
  }, /survived GUI quiescence/],
  ['wrong restoration domain', sample => { sample.rollback.after.jobs[0].target = 'user/501/com.nession.agent'; }, /target changed/],
  ['wrong baseline state pin', sample => { sample.rollback.before.jobs[0].statePath = '/elsewhere/agent.pid'; }, /outside the fixture/],
  ['wrong loaded registration', sample => { sample.upgrade.after.jobs[0].registrationPath = '/elsewhere/com.nession.agent.plist'; }, /wrong loaded registration/],
  ['two listeners during upgrade', sample => { sample.upgrade.after.listenerOwners.push(instance(94)); }, /one owning listener/],
  ['lost original pane', sample => { sample.rollback.after.tmux.pane = instance(96); }, /pane/],
  ['stale journal', sample => { sample.rollback.after.journal = { phase: 'staging' }; }, /remained pending/],
  ['incorrect fault point', sample => { sample.rollback.result.abortAfter = 'service-stopped'; }, /commit/],
  ['incorrect recovery installer digest', sample => {
    sample.rollback.result.recoveryInstallerSha256 = expected.current.executableSha256;
  }, /wrong recovery installer binary/],
  ['no candidate publication', sample => { sample.rollback.published.current = expected.current; }, /never published/],
  ['partial binary publication', sample => {
    sample.rollback.published.current.binarySha256['nession-server'] = digest('a');
  }, /never published/],
  ['candidate activation already authorized', sample => {
    sample.rollback.published.journal.mode = 'candidate-may-write';
  }, /already authorized/],
  ['manager restart before the rollback checkpoint', sample => {
    sample.rollback.published.sequence = 6;
  }, /preceded the rollback checkpoint/],
  ['external manager intervention', sample => { sample.upgrade.actions[0].parent = instance(112); }, /installer instance/],
  ['persistent enablement action', sample => { sample.upgrade.actions.push({ args: ['enable'] }); }, /two launchd control actions/],
  ['bootstrap before quiescence', sample => { sample.rollback.actions[1].sequence = 2; }, /transaction interval/],
  ['bootstrap in the wrong domain', sample => { sample.rollback.actions[1].args[1] = 'user/501'; }, /control arguments/],
  ['failed bootout', sample => { sample.rollback.actions[0].exitCode = 5; }, /control action failed/],
  ['rollback with no fresh recovery process', sample => { sample.rollback.result.recoveryInstaller = sample.rollback.result.installer; }, /separate recovery instance/],
]) {
  test(`rejects ${name}`, () => {
    const sample = { source: structuredClone(expected.source), upgrade: syntheticScenario(false), rollback: syntheticScenario(true) };
    mutate(sample);
    assert.throws(() => verifyInstallerLaunchdEvidence(expected, sample), failure);
  });
}
