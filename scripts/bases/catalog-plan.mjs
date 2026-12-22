#!/usr/bin/env node
// #4254: source-pinned Base Runtime catalog selector (<distro>/<version>/<profile>/build.sh).
// No registry access and no arbitrary command input.
import assert from 'node:assert/strict';
import { readdirSync, lstatSync, existsSync, mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { execFileSync } from 'node:child_process';

const COMMIT = /^[a-f0-9]{40}$/;
const COMPONENT = /^[A-Za-z0-9][A-Za-z0-9._-]{0,100}$/;

function valid(v) {
  return COMPONENT.test(v) && !v.includes('..') && v !== '.' && v !== '..' && v !== 'latest';
}

function recipe(root, distro, version, profile) {
  if (!valid(distro) || !valid(version) || !valid(profile)) {
    throw Error('unsafe distro/version/profile selector');
  }
  const path = join(root, distro, version, profile, 'build.sh');
  if (!existsSync(path) || !lstatSync(path).isFile() || lstatSync(path).isSymbolicLink()) {
    throw Error(`missing regular build.sh: ${distro}/${version}/${profile}`);
  }
  return path;
}

function catalog(root) {
  const result = [];
  for (const distro of readdirSync(root, { withFileTypes: true }).filter((x) => x.isDirectory())) {
    if (distro.name === '.github' || distro.name === '.git') continue;
    if (!valid(distro.name)) throw Error('invalid distro directory: ' + distro.name);
    for (const version of readdirSync(join(root, distro.name), { withFileTypes: true }).filter((x) => x.isDirectory())) {
      if (!valid(version.name)) throw Error('invalid version directory: ' + version.name);
      for (const profile of readdirSync(join(root, distro.name, version.name), { withFileTypes: true }).filter((x) => x.isDirectory())) {
        if (!valid(profile.name)) throw Error('invalid profile directory: ' + profile.name);
        recipe(root, distro.name, version.name, profile.name);
        result.push({ distro: distro.name, version: version.name, profile: profile.name });
      }
    }
  }
  return result.sort((a, b) =>
    `${a.distro}/${a.version}/${a.profile}`.localeCompare(`${b.distro}/${b.version}/${b.profile}`)
  );
}

function git(root, ...args) {
  return execFileSync('git', ['-C', root, ...args], {
    encoding: 'utf8',
    timeout: 30000,
    maxBuffer: 1024 * 1024,
    env: { PATH: process.env.PATH ?? '/usr/bin:/bin', HOME: '/nonexistent', GIT_NO_REPLACE_OBJECTS: '1' },
  }).trim();
}

function changed(root, sourceSha) {
  if (!COMMIT.test(sourceSha) || git(root, 'rev-parse', 'HEAD') !== sourceSha) {
    throw Error('stale or forged orphan source SHA');
  }
  const parents = git(root, 'rev-list', '--parents', '-n', '1', sourceSha).split(/\s+/).slice(1);
  if (parents.length > 2) throw Error('unexpected orphan commit parent count');
  if (parents.length === 0) {
    if (git(root, 'rev-parse', '--is-shallow-repository') === 'true') {
      throw Error('orphan checkout is too shallow for source-parent diff');
    }
    return catalog(root);
  }
  if (!COMMIT.test(parents[0])) throw Error('invalid parent');
  const output = git(root, 'diff-tree', '--no-commit-id', '--name-only', '-r', parents[0], sourceSha);
  const entries = new Map();
  for (const file of output.split('\n').filter(Boolean)) {
    const m = /^([^/]+)\/([^/]+)\/([^/]+)\/build\.sh$/.exec(file);
    if (!m) continue;
    const [, distro, version, profile] = m;
    if (!valid(distro) || !valid(version) || !valid(profile)) {
      throw Error('malformed changed base recipe selector');
    }
    const script = join(root, distro, version, profile, 'build.sh');
    if (!existsSync(script)) continue; // deletion never removes historical OCI digests
    recipe(root, distro, version, profile);
    entries.set(`${distro}/${version}/${profile}`, { distro, version, profile });
  }
  return [...entries.values()].sort((a, b) =>
    `${a.distro}/${a.version}/${a.profile}`.localeCompare(`${b.distro}/${b.version}/${b.profile}`)
  );
}

function targets(root, distro, version, profile, platform = 'all', arch = 'all') {
  const script = recipe(root, distro, version, profile);
  const output = execFileSync('bash', [script, 'targets'], {
    encoding: 'utf8',
    timeout: 30000,
    env: { PATH: process.env.PATH ?? '/usr/bin:/bin', HOME: '/nonexistent' },
  });
  const lines = output.trim().split('\n').filter(Boolean);
  if (!lines.length || lines.length > 8 || new Set(lines).size !== lines.length) {
    throw Error('empty/duplicate/unbounded targets');
  }
  const supported = lines.map((s) => {
    if (!/^(linux)\/(amd64|arm64)$/.test(s)) throw Error('unsupported target: ' + s);
    const [os, cpu] = s.split('/');
    return { platform: os, arch: cpu, target: `${os}-${cpu}` };
  });
  const selected = supported.filter(
    (x) => (platform === 'all' || x.platform === platform) && (arch === 'all' || x.arch === arch)
  );
  if (!selected.length) throw Error('requested target not supported');
  return {
    targets: selected,
    all_supported: selected.length === supported.length,
    list: lines,
    target_csv: selected.map((x) => `${x.platform}/${x.arch}`).join(','),
  };
}

function selfTest() {
  const root = mkdtempSync(join(tmpdir(), 'base-catalog-4254-'));
  try {
    assert.equal(catalog(root).length, 0);
    assert.throws(() => recipe(root, '../bad', '24.04', 'minimal'), /unsafe/);
    assert.throws(() => recipe(root, 'ubuntu', 'latest', 'dev'), /unsafe/);
    assert.throws(() => recipe(root, 'ubuntu', '24.04', 'missing'), /missing/);
    mkdirSync(join(root, 'ubuntu', '24.04', 'minimal'), { recursive: true });
    writeFileSync(
      join(root, 'ubuntu', '24.04', 'minimal', 'build.sh'),
      '#!/bin/bash\nif [ "$1" = targets ]; then printf "linux/amd64\\nlinux/arm64\\n"; fi\n'
    );
    mkdirSync(join(root, '.git'));
    mkdirSync(join(root, '.github', 'workflows'), { recursive: true });
    assert.deepEqual(catalog(root), [{ distro: 'ubuntu', version: '24.04', profile: 'minimal' }]);
    assert.equal(targets(root, 'ubuntu', '24.04', 'minimal', 'linux', 'arm64').target_csv, 'linux/arm64');
    assert.equal(targets(root, 'ubuntu', '24.04', 'minimal').all_supported, true);
    assert.equal(targets(root, 'ubuntu', '24.04', 'minimal', 'linux', 'amd64').all_supported, false);
    assert.throws(() => targets(root, 'ubuntu', '24.04', 'minimal', 'darwin'), /not supported/);

    const work = join(root, 'orphan');
    mkdirSync(work, { recursive: true });
    git(work, 'init', '-q');
    const commit = (msg) => {
      git(work, 'add', '-A');
      git(work, '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', msg);
      return git(work, 'rev-parse', 'HEAD');
    };
    mkdirSync(join(work, 'ubuntu', '24.04', 'minimal'), { recursive: true });
    writeFileSync(join(work, 'ubuntu', '24.04', 'minimal', 'build.sh'), '#!/bin/bash\nprintf "linux/amd64\\n"\n');
    const initial = commit('initial minimal');
    assert.deepEqual(changed(work, initial), [{ distro: 'ubuntu', version: '24.04', profile: 'minimal' }]);

    writeFileSync(join(work, 'README.md'), 'docs only\n');
    const readmeOnly = commit('readme only');
    assert.deepEqual(changed(work, readmeOnly), []);

    mkdirSync(join(work, 'ubuntu', '24.04', 'dev'), { recursive: true });
    writeFileSync(join(work, 'ubuntu', '24.04', 'dev', 'build.sh'), '#!/bin/bash\nprintf "linux/amd64\\nlinux/arm64\\n"\n');
    const addedDev = commit('add dev');
    assert.deepEqual(changed(work, addedDev), [{ distro: 'ubuntu', version: '24.04', profile: 'dev' }]);
    assert.throws(() => changed(work, initial), /stale or forged/);

    rmSync(join(work, 'ubuntu', '24.04', 'dev', 'build.sh'));
    const deleted = commit('delete dev');
    assert.deepEqual(changed(work, deleted), []);

    const shallow = join(root, 'shallow');
    git(root, 'clone', '--quiet', '--depth=1', 'file://' + work, shallow);
    assert.throws(() => changed(shallow, git(shallow, 'rev-parse', 'HEAD')), /too shallow/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
  process.stdout.write('bases catalog-plan deterministic selectors and targets: PASS\n');
}

const [mode, rootArg, ...args] = process.argv.slice(2);
if (mode === 'self-test') selfTest();
else if (mode === 'discover') {
  const root = resolve(rootArg);
  const [intent, a1, a2, a3] = args;
  if (!['all', 'one', 'changed'].includes(intent)) throw Error('intent must be all, one or changed');
  const entries =
    intent === 'all'
      ? catalog(root)
      : intent === 'changed'
        ? changed(root, a1)
        : (recipe(root, a1, a2, a3), [{ distro: a1, version: a2, profile: a3 }]);
  process.stdout.write(JSON.stringify({ include: entries }) + '\n');
} else if (mode === 'targets') {
  const root = resolve(rootArg);
  const [distro, version, profile, platform = 'all', arch = 'all'] = args;
  process.stdout.write(JSON.stringify(targets(root, distro, version, profile, platform, arch)) + '\n');
} else {
  throw Error(
    'usage: catalog-plan.mjs self-test | discover CATALOG_ROOT all|one|changed [distro|source_sha version profile] | targets CATALOG_ROOT distro version profile [platform|all arch|all]'
  );
}
