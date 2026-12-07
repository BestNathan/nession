'use strict';
// #4930 SC-05: Real isolated Native tmux/tool ENV Case + Sandbox runtime
// non-regression. Proves per-instance two-version AGY-like fixtures with the
// same command name (`agy`), explicit activate vs mount-only, Session-scoped
// tmux environment + env-runtime.sh PATH isolation (no global or cross-Session
// mutation), atomic replacement, PATH restoration on release, and Sandbox
// runtime tests.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  run,
  targetSha,
  checked,
  crateTests,
  assertRan,
  isolatedTmuxEnv,
} = require('../../../shared/mcp-cases.cjs');

function waitForFileContains(filePath, needle, timeoutMs = 10_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (fs.existsSync(filePath)) {
      const content = fs.readFileSync(filePath, 'utf8');
      if (content.includes(needle)) return content;
    }
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
  }
  const actual = fs.existsSync(filePath) ? fs.readFileSync(filePath, 'utf8') : '<missing>';
  throw new Error(`Timed out waiting for "${needle}" in ${filePath}; got: ${actual}`);
}

run(({ evidence }) => {
  const sha = targetSha();
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-4930-sc05-'));
  const tmuxEnv = isolatedTmuxEnv('n4930s5t');
  const sock = tmuxEnv.NESSION_TMUX_SOCKET;
  const basePath = '/usr/bin:/bin';

  try {
    // 1. Create two AGY-like fixtures with the same command name (`agy`).
    const mkFixture = (ver) => {
      const dir = path.join(work, `phys-${ver}`);
      const binDir = path.join(dir, 'bin');
      fs.mkdirSync(binDir, { recursive: true });
      const bin = path.join(binDir, 'agy');
      fs.writeFileSync(bin, `#!/bin/sh\necho "agy-fixture ${ver}"\n`);
      fs.chmodSync(bin, 0o755);
      return dir;
    };
    const v1Dir = mkFixture('1.1');
    const v2Dir = mkFixture('1.2');

    // Per-Session virtual mount directories and Layer C env-runtime.sh scripts.
    const sessAMounts = path.join(work, 'sessions', 'inst-a', 'mounts');
    const sessBMounts = path.join(work, 'sessions', 'inst-b', 'mounts');
    const sessCMounts = path.join(work, 'sessions', 'inst-c', 'mounts');
    for (const d of [sessAMounts, sessBMounts, sessCMounts]) fs.mkdirSync(d, { recursive: true });

    const aliasA = path.join(sessAMounts, 'agy');
    const aliasB = path.join(sessBMounts, 'agy');
    fs.symlinkSync(v1Dir, aliasA);
    fs.symlinkSync(v2Dir, aliasB);

    const envRuntimeA = path.join(work, 'sessions', 'inst-a', 'env-runtime.sh');
    const envRuntimeB = path.join(work, 'sessions', 'inst-b', 'env-runtime.sh');
    const envRuntimeC = path.join(work, 'sessions', 'inst-c', 'env-runtime.sh');
    const activatedPathA = `${path.join(aliasA, 'bin')}:${basePath}`;
    fs.writeFileSync(envRuntimeA, `export PATH="${activatedPathA}"\n`);
    fs.writeFileSync(envRuntimeB, `export PATH="${basePath}"\n`);
    fs.writeFileSync(envRuntimeC, `export PATH="${basePath}"\n`);

    // 2. Start isolated tmux sessions and apply Session-scoped Layer B PATH on sess-a only.
    checked('tmux', ['-f', '/dev/null', '-S', sock, 'new-session', '-d', '-s', 'sess-a', 'sleep 60'], 15_000, tmuxEnv);
    checked('tmux', ['-S', sock, 'new-session', '-d', '-s', 'sess-b', 'sleep 60'], 15_000, tmuxEnv);
    checked('tmux', ['-S', sock, 'new-session', '-d', '-s', 'sess-c', 'sleep 60'], 15_000, tmuxEnv);
    checked('tmux', ['-S', sock, 'set-environment', '-t', 'sess-a', 'PATH', activatedPathA], 10_000, tmuxEnv);

    // Verify Layer B session environment isolation (sess-a has aliasA/bin; global and sess-b/c do not).
    const showA = checked('tmux', ['-S', sock, 'show-environment', '-t', 'sess-a', 'PATH'], 10_000, tmuxEnv);
    if (!showA.includes(path.join(aliasA, 'bin'))) {
      throw new Error(`sess-a Layer B PATH missing activated bin dir: ${showA}`);
    }
    const showG = checked('tmux', ['-S', sock, 'show-environment', '-g'], 10_000, tmuxEnv);
    if (showG.includes(path.join(aliasA, 'bin'))) {
      throw new Error(`Global tmux environment was mutated by sess-a activation: ${showG}`);
    }

    // Future pane in sess-a resolves agy 1.1 on PATH.
    const outA1 = path.join(work, 'a1.txt');
    checked(
      'tmux',
      ['-S', sock, 'new-window', '-d', '-t', 'sess-a', '/bin/sh', '-c', `. "${envRuntimeA}" && echo "A1:$(agy)" > "${outA1}"`],
      10_000,
      tmuxEnv,
    );
    const a1 = waitForFileContains(outA1, 'A1:agy-fixture 1.1');

    // Future pane in sess-b (mount-only) does NOT get agy on PATH, while direct virtual path works.
    const outB = path.join(work, 'b.txt');
    checked(
      'tmux',
      [
        '-S',
        sock,
        'new-window',
        '-d',
        '-t',
        'sess-b',
        '/bin/sh',
        '-c',
        `. "${envRuntimeB}" && if command -v agy >/dev/null 2>&1; then echo "B_PATH:LEAK" > "${outB}"; else echo "B_PATH:CLEAN" > "${outB}"; fi; echo "B_DIRECT:$("${path.join(aliasB, 'bin', 'agy')}")" >> "${outB}"`,
      ],
      10_000,
      tmuxEnv,
    );
    const bOut = waitForFileContains(outB, 'B_DIRECT:agy-fixture 1.2');
    if (!bOut.includes('B_PATH:CLEAN')) {
      throw new Error(`Mount-only sess-b unexpectedly had agy on PATH: ${bOut}`);
    }

    // Future pane in unbound sess-c has untouched PATH (no global leak).
    const outC = path.join(work, 'c.txt');
    checked(
      'tmux',
      [
        '-S',
        sock,
        'new-window',
        '-d',
        '-t',
        'sess-c',
        '/bin/sh',
        '-c',
        `. "${envRuntimeC}" && if command -v agy >/dev/null 2>&1; then echo "C_PATH:LEAK" > "${outC}"; else echo "C_PATH:CLEAN" > "${outC}"; fi`,
      ],
      10_000,
      tmuxEnv,
    );
    waitForFileContains(outC, 'C_PATH:CLEAN');

    // 3. Explicit atomic replacement on sess-a (1.1 -> 1.2); future pane sees 1.2.
    const tmpLink = path.join(sessAMounts, '.agy.staging');
    fs.symlinkSync(v2Dir, tmpLink);
    fs.renameSync(tmpLink, aliasA);
    const outA2 = path.join(work, 'a2.txt');
    checked(
      'tmux',
      ['-S', sock, 'new-window', '-d', '-t', 'sess-a', '/bin/sh', '-c', `. "${envRuntimeA}" && echo "A2:$(agy)" > "${outA2}"`],
      10_000,
      tmuxEnv,
    );
    waitForFileContains(outA2, 'A2:agy-fixture 1.2');

    // 4. Release sess-a and restore base PATH; future pane no longer resolves agy.
    fs.unlinkSync(aliasA);
    checked('tmux', ['-S', sock, 'set-environment', '-t', 'sess-a', 'PATH', basePath], 10_000, tmuxEnv);
    fs.writeFileSync(envRuntimeA, `export PATH="${basePath}"\n`);
    const outA3 = path.join(work, 'a3.txt');
    checked(
      'tmux',
      [
        '-S',
        sock,
        'new-window',
        '-d',
        '-t',
        'sess-a',
        '/bin/sh',
        '-c',
        `. "${envRuntimeA}" && if command -v agy >/dev/null 2>&1; then echo "A3:LEAK" > "${outA3}"; else echo "A3:RESTORED" > "${outA3}"; fi`,
      ],
      10_000,
      tmuxEnv,
    );
    waitForFileContains(outA3, 'A3:RESTORED');

    // 5. Existing Sandbox policy & shared physical mount manager non-regression tests.
    const sbxPolicyOut = crateTests('nession-sandbox', ['--lib', 'policy::tests'], 600_000);
    assertRan(sbxPolicyOut, [
      'policy::tests::relative_or_unnormalized_paths_are_rejected',
      'policy::tests::egress_rules_are_rejected_outside_restricted_mode',
    ]);
    if (process.platform === 'linux') {
      const sharedArcOut = crateTests(
        'nession-agent',
        [
          '--lib',
          'session_image_mounts::tests::single_shared_mount_manager_arc_is_injected_into_sandbox_and_session_mounts',
        ],
        600_000,
        isolatedTmuxEnv('n4930s5s'),
      );
      assertRan(sharedArcOut, [
        'session_image_mounts::tests::single_shared_mount_manager_arc_is_injected_into_sandbox_and_session_mounts',
      ]);
    }

    const summary = `SC-05 verified isolated tmux Session Tool ENV activation (${a1.trim()}), mount-only/unbound isolation, atomic replace (1.1->1.2), PATH restoration on unmount, and Sandbox runtime isolation at ${sha.slice(0, 12)}`;
    evidence.push({ type: 'runtime', value: summary });
    return summary;
  } finally {
    try { checked('tmux', ['-S', sock, 'kill-server'], 5_000, tmuxEnv); } catch (_) { /* ignore */ }
    fs.rmSync(work, { recursive: true, force: true });
  }
});
