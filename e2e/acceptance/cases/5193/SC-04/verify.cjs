'use strict';
// #5193 SC-04: migration proof for retiring the legacy CoW target seed.
//
// The exact staging SHA must:
// - keep the worktree hook Git-only (no seed, no target clone, no cleanup);
// - leave a pre-existing seeded target and dirty checkout untouched;
// - continue building an existing worktree with its private target;
// - document and exercise a source-revert rollback without touching developer data.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { run, targetSha, checked } = require('../../../shared/control-mode-cases.cjs');

const root = path.resolve(__dirname, '../../../../..');

function command(args, { cwd = root, env = process.env, timeout = 600_000 } = {}) {
  const result = spawnSync(args[0], args.slice(1), {
    cwd,
    encoding: 'utf8',
    timeout,
    maxBuffer: 32 * 1024 * 1024,
    env: { ...env, GH_TOKEN: '', GITHUB_TOKEN: '' },
  });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(args.join(' ') + ' failed (exit ' + result.status + '): ' +
      String(result.stderr || result.stdout).slice(-4500));
  }
  return String(result.stdout) + '\n' + String(result.stderr);
}

function git(args) {
  return command(['git', ...args]);
}

function assertPresent(file, label) {
  if (!fs.existsSync(file)) throw new Error(label + ' is missing: ' + file);
}

run(({ evidence }) => {
  const sha = targetSha();
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-5193-sc04-'));
  const oldWorktree = path.join(tmp, 'old-worktree');
  let worktreeAdded = false;

  try {
    // 1. The committed, source-aligned hook test: Git-only creation, empty
    // private target, seeded/dirty preservation, idempotent reuse and the
    // documented source-revert rollback fixture.
    const hookTest = checked('bash', ['scripts/worktree-create-hook-selftest.sh'], 180_000);
    for (const marker of [
      'the legacy seed mechanism stays retired',
      'fresh worktree is Git-only and preserves an existing seeded/dirty worktree',
      'reuse is idempotent and never seeds',
      'the documented source-revert rollback restores the retired seed surface',
    ]) {
      if (!hookTest.includes(marker)) {
        throw new Error('the worktree hook selftest did not prove: ' + marker);
      }
    }

    // The retirement must not leave live seed entrypoints in the target tree.
    // The `worktree-target-seed` Gate ID is retained by the protected Quality
    // policy as the retirement guard, so the *entrypoint scripts* must be gone
    // while the guard stays and invokes only the post-retirement selftest.
    for (const retired of [
      'scripts/seed-worktree-target.sh',
      'scripts/seed-worktree-base.sh',
      'scripts/lib/seed-worktree.sh',
    ]) {
      if (fs.existsSync(path.join(root, retired))) {
        throw new Error('the retired seed path is still present: ' + retired);
      }
    }
    const hookSource = fs.readFileSync(path.join(root, '.claude/hooks/create-worktree.sh'), 'utf8');
    if (/seed-worktree|target seed|_seed-base/.test(hookSource)) {
      throw new Error('the worktree hook still references the retired seed');
    }
    const guard = path.join(root, 'gates/checks/worktree-target-seed.sh');
    assertPresent(guard, 'the legacy seed retirement guard Gate');
    const guardSource = fs.readFileSync(guard, 'utf8');
    // The guard keeps the historical input globs (protected policy compares
    // declarations), but it must not execute any retired entrypoint.
    for (const invocation of [
      /GATE_COMMAND=.*seed-worktree/,
      /gate_run_invariant\s+bash\s+\.\/scripts\/seed-worktree/,
      /gate_require_path\s+'\.\/scripts\/seed-worktree/,
    ]) {
      if (invocation.test(guardSource)) {
        throw new Error('the retirement guard still invokes a retired seed entrypoint: ' + invocation);
      }
    }
    if (!guardSource.includes("GATE_COMMAND='bash ./scripts/worktree-create-hook-selftest.sh'")) {
      throw new Error('the retirement guard does not run the post-retirement worktree selftest');
    }

    // 2. An existing worktree created before the retirement keeps its private
    // target and dirty checkout, and still builds from the exact target SHA.
    git(['worktree', 'add', '--detach', oldWorktree, sha]);
    worktreeAdded = true;
    fs.mkdirSync(path.join(oldWorktree, 'target'), { recursive: true });
    fs.writeFileSync(path.join(oldWorktree, 'target', 'migration-marker'), 'seed-artifact\n');
    fs.writeFileSync(path.join(oldWorktree, 'dirty-migration.txt'), 'dirty-line\n');

    const buildEnv = { ...process.env, RUSTC_WRAPPER: '' };
    delete buildEnv.CARGO_TARGET_DIR;
    const started = Date.now();
    const build = command(
      ['cargo', 'check', '-p', 'nession-common', '--locked'],
      { cwd: oldWorktree, env: buildEnv, timeout: 600_000 },
    );
    const buildSeconds = ((Date.now() - started) / 1000).toFixed(1);
    if (!fs.existsSync(path.join(oldWorktree, 'target', 'migration-marker'))) {
      throw new Error('the build removed the pre-existing target marker');
    }
    if (fs.readFileSync(path.join(oldWorktree, 'dirty-migration.txt'), 'utf8').trim() !== 'dirty-line') {
      throw new Error('the build changed the dirty checkout marker');
    }
    if (!fs.existsSync(path.join(oldWorktree, 'target', 'debug'))) {
      throw new Error('the build did not populate the private target');
    }
    if (!build.includes('Finished') && !build.includes('Checking')) {
      throw new Error('cargo check produced no build progress output');
    }

    // 3. Rollback and cleanup remain documented source operations; no hook or
    // diagnostic script automatically removes a base, target or backup.
    const doc = fs.readFileSync(
      path.join(root, '.claude/skills/nession-development/references/local-build-cache.md'),
      'utf8',
    );
    for (const required of [
      'Rollback is the source revert of the retirement commit',
      'Machine cleanup is a separate, owner-authorized operation',
      'Never blanket `rm -rf`',
    ]) {
      if (!doc.includes(required)) throw new Error('rollback/cleanup documentation is missing: ' + required);
    }
    for (const script of [
      '.claude/hooks/create-worktree.sh',
      'scripts/build-cache-status.sh',
      'scripts/build-cache-verify.sh',
    ]) {
      const body = fs.readFileSync(path.join(root, script), 'utf8');
      if (/_seed-base|target-seed|\.target-seed/.test(body)) {
        throw new Error(script + ' still performs or deletes a seed/base operation');
      }
    }

    evidence.push({
      type: 'runtime',
      value: 'exact SHA ' + sha + ': the committed worktree hook selftest passed; a fixture with a pre-existing ' +
        'seeded target marker and dirty checkout kept both while the hook created a fresh worktree with no ' +
        'target/ or seed invocation',
    });
    evidence.push({
      type: 'runtime',
      value: 'a detached worktree at the exact SHA with a pre-existing target marker and dirty file built ' +
        '`cargo check -p nession-common --locked` in ' + buildSeconds + ' s; both markers survived and the ' +
        'worktree kept its private target/debug output',
    });
    evidence.push({
      type: 'runtime',
      value: 'the documented source-revert rollback fixture restored the deleted seed script and hook seed block; ' +
        'the target tree has no live seed entrypoints, and cleanup remains explicit, owner-authorized and ' +
        'never automatic in the hook or cache diagnostics',
    });
    return 'the retirement is migration-safe: Git-only worktree creation preserves existing seeded targets and ' +
      'dirty checkouts, old worktrees still build, and rollback/cleanup are explicit source operations';
  } finally {
    if (worktreeAdded) {
      try {
        git(['worktree', 'remove', '--force', oldWorktree]);
      } catch {
        // The disposable fixture is removed below even if Git metadata cleanup fails.
      }
    }
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});
