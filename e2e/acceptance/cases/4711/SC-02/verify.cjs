'use strict';
// #4711 SC-02: a real isolated Session materializes MODE=old; a Profile edit
// leaves the observed old revision/value and reports source-outdated; an
// explicit Reapply materializes the new value; a foreground process keeps its
// old environment while the supported interactive shell converges at its next
// prompt.
const fs = require('node:fs');
const path = require('node:path');
const {
  base,
  effectiveGet,
  keyByName,
  reapplyRaw,
  setBindingRaw,
  tmuxSendKeys,
  waitForBinding,
  waitForFile,
} = require('../../../shared/session-env-capsule-cases.cjs');

async function run() {
  const runtime = base.runtimeFromEnv();
  const profileName = base.unique('sc02-profile') + '.env';
  const sessionName = base.unique('sc02-session');
  const profile = { name: profileName, source: 'server' };
  const oldSecret = 'canary-sc02-old-' + process.pid;
  const newSecret = 'canary-sc02-new-' + process.pid;
  const foregroundMode = path.join(runtime.home, 'sc02-foreground-mode.txt');
  const foregroundPublic = path.join(runtime.home, 'sc02-foreground-public.txt');
  const shellMode = path.join(runtime.home, 'sc02-shell-mode.txt');
  const socket = await base.openSocket('ws://127.0.0.1:' + runtime.server_port + '/ws');
  const created = [];
  const evidence = [];
  try {
    await base.authenticate(socket, 'sc02');
    const agent = await base.waitForAgent(socket, 'sc02');
    evidence.push('agent ' + agent.agent_id + ' online');

    await base.writeProfile(
      socket,
      profileName,
      'MODE=old\nCAPSULE_PUBLIC=public-old\nCAPSULE_SECRET=' + oldSecret + '\n',
    );
    const sessionId = await base.createSession(socket, sessionName, runtime.home);
    created.push(sessionId);
    evidence.push('real tmux Session ' + sessionId + ' created');

    const set = await setBindingRaw(socket, sessionId, [profile]);
    if (!set?.success) throw new Error('initial binding set failed: ' + JSON.stringify(set));
    const initialRevision = set.binding.desired_revision;
    tmuxSendKeys(runtime.tmux_socket, sessionName, '');
    const inSync = await waitForBinding(
      socket,
      sessionId,
      (binding) => binding?.observed?.status === 'in_sync',
      'the supported shell reaches in_sync at its next prompt',
    );
    const shell = inSync.observed.shell;
    if (shell !== 'bash' && shell !== 'zsh') {
      throw new Error('SC-02 requires a supported shell, observed: ' + String(shell));
    }
    evidence.push(
      'revision ' + initialRevision + ' in_sync on ' + shell +
      ' (applied ' + inSync.observed.applied_revision +
      ', shell ' + inSync.observed.shell_revision + ')',
    );

    const effectiveBefore = await effectiveGet(socket, sessionId, false);
    const modeBefore = keyByName(effectiveBefore, 'MODE');
    const publicBefore = keyByName(effectiveBefore, 'CAPSULE_PUBLIC');
    if (modeBefore?.availability !== 'redacted' || publicBefore?.availability !== 'redacted') {
      throw new Error('the default observation must redact values: ' + JSON.stringify(effectiveBefore));
    }
    const revealedBefore = await effectiveGet(socket, sessionId, true);
    if (keyByName(revealedBefore, 'CAPSULE_PUBLIC')?.display_value !== 'public-old') {
      throw new Error('the allowlisted value is not observed: ' + JSON.stringify(revealedBefore));
    }
    base.assertNoSecret(JSON.stringify(revealedBefore), [oldSecret], 'the default observation');
    evidence.push(
      'effective observation revision ' + effectiveBefore.applied_revision +
      ' redacts MODE; CAPSULE_PUBLIC is allowlisted and reads public-old; the ' +
      'canary is absent',
    );

    // The foreground child inherits the currently materialized environment.
    tmuxSendKeys(
      runtime.tmux_socket,
      sessionName,
      "sh -c 'sleep 4; printf %s \"$MODE\" > " + JSON.stringify(foregroundMode) +
        '; printf %s "$CAPSULE_PUBLIC" > ' + JSON.stringify(foregroundPublic) + "'",
    );

    await base.writeProfile(
      socket,
      profileName,
      'MODE=new\nCAPSULE_PUBLIC=public-new\nCAPSULE_SECRET=' + newSecret + '\n',
    );
    const stale = await waitForBinding(
      socket,
      sessionId,
      (binding) =>
        binding?.desired_profiles?.some((entry) => entry.outdated === true),
      'the source edit is reported as outdated',
    );
    const observedOld = await effectiveGet(socket, sessionId, true);
    if (
      observedOld.applied_revision !== initialRevision ||
      keyByName(observedOld, 'CAPSULE_PUBLIC')?.display_value !== 'public-old'
    ) {
      throw new Error(
        'a Profile edit without Reapply changed the applied state: ' +
          JSON.stringify(observedOld),
      );
    }
    base.assertNoSecret(JSON.stringify(observedOld), [newSecret], 'the pre-Reapply observation');
    evidence.push(
      'Profile edit left applied revision ' + observedOld.applied_revision +
      ' and CAPSULE_PUBLIC=public-old; binding desired ' + stale.desired_revision +
      ' reports source outdated',
    );

    const reapplied = await reapplyRaw(socket, sessionId, stale.desired_revision);
    if (!reapplied?.success || !reapplied.binding) {
      throw new Error('reapply failed: ' + JSON.stringify(reapplied));
    }
    const newRevision = reapplied.binding.desired_revision;
    const observedNew = await effectiveGet(socket, sessionId, true);
    if (
      observedNew.applied_revision !== newRevision ||
      keyByName(observedNew, 'CAPSULE_PUBLIC')?.display_value !== 'public-new'
    ) {
      throw new Error(
        'Reapply did not materialize the new value: ' + JSON.stringify(observedNew),
      );
    }
    if (base.tmuxEnvironment(runtime.tmux_socket, sessionName, 'MODE') !== 'new') {
      throw new Error('tmux does not hold MODE=new after Reapply');
    }
    evidence.push(
      'reapply advanced to revision ' + newRevision +
      '; tmux MODE=new and the observation reports CAPSULE_PUBLIC=public-new',
    );

    await waitForFile(foregroundMode, 'old', 'the foreground process keeps MODE=old');
    await waitForFile(foregroundPublic, 'public-old', 'the foreground process keeps its public value');
    evidence.push(
      'the foreground child that started before Reapply wrote MODE=old and ' +
      'CAPSULE_PUBLIC=public-old after the new revision was materialized',
    );

    const converged = await waitForBinding(
      socket,
      sessionId,
      (binding) =>
        binding?.observed?.status === 'in_sync' &&
        binding.observed.shell_revision === newRevision,
      'the supported shell reports convergence at its next prompt',
    );
    tmuxSendKeys(
      runtime.tmux_socket,
      sessionName,
      'printf %s "$MODE" > ' + JSON.stringify(shellMode),
    );
    await waitForFile(shellMode, 'new', 'the converged shell sees MODE=new');
    evidence.push(
      'shell ' + converged.observed.shell + ' reported revision ' +
      converged.observed.shell_revision + ' and its next command saw MODE=new',
    );

    // No value from the observation response or an invalidation notification
    // carried either synthetic canary.
    const notifications = JSON.stringify({
      set,
      reapplied,
      observed: [effectiveBefore, revealedBefore, observedOld, observedNew],
    });
    base.assertNoSecret(notifications, [oldSecret, newSecret], 'the Case artifacts');
    return {
      summary:
        'A real Session kept MODE=old and CAPSULE_PUBLIC=public-old through a Profile edit, ' +
        'reported source-outdated, materialized the new revision only on Reapply, left the ' +
        'foreground process at its old value, and converged a supported shell at its next prompt',
      evidence,
    };
  } finally {
    for (const sessionId of created) {
      try {
        await base.killSession(socket, sessionId, base.unique('sc02-kill'));
      } catch {
        // The verdict already exists; cleanup is best-effort.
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
        evidence: [{ type: 'runtime', value: 'the exact-SHA #4711 SC-02 steps did not pass' }],
      }) + '\n',
    );
    process.exitCode = 1;
  },
);
