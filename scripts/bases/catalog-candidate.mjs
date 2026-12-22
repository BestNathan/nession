#!/usr/bin/env node
// #4254: deterministic, credential-free selector for orphan bases PR candidates.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { existsSync, lstatSync, mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const selector = join(dirname(fileURLToPath(import.meta.url)), 'catalog-plan.mjs');
const NAME = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,100}$/;
const safe = (v) => NAME.test(v) && !v.includes('..') && v !== 'latest';
const digest = (file) => createHash('sha256').update(readFileSync(file)).digest('hex');

function catalog(path) {
  const root = resolve(path);
  if (!existsSync(root) || !lstatSync(root).isDirectory() || lstatSync(root).isSymbolicLink()) {
    throw Error('candidate catalog must be an existing real directory');
  }
  const result = new Map();
  for (const distro of readdirSync(root, { withFileTypes: true })) {
    if (distro.name === '.git' || distro.name === '.github') continue;
    if (distro.isSymbolicLink()) {
      if (distro.name === 'CLAUDE.md') continue;
      throw Error('unsafe symlink in catalog root: ' + distro.name);
    }
    if (!distro.isDirectory()) continue;
    if (!safe(distro.name)) throw Error('invalid distro selector: ' + distro.name);
    for (const version of readdirSync(join(root, distro.name), { withFileTypes: true })) {
      if (version.isSymbolicLink() || !version.isDirectory() || !safe(version.name)) {
        throw Error(`invalid version directory: ${distro.name}/${version.name}`);
      }
      for (const profile of readdirSync(join(root, distro.name, version.name), { withFileTypes: true })) {
        if (profile.isSymbolicLink() || !profile.isDirectory() || !safe(profile.name)) {
          throw Error(`invalid profile directory: ${distro.name}/${version.name}/${profile.name}`);
        }
        const key = `${distro.name}/${version.name}/${profile.name}`;
        const script = join(root, key, 'build.sh');
        if (!existsSync(script) || !lstatSync(script).isFile() || lstatSync(script).isSymbolicLink()) {
          throw Error('missing regular build.sh: ' + key);
        }
        result.set(key, digest(script));
      }
    }
  }
  return result;
}

function plan(base, candidate) {
  const old = catalog(base);
  const current = catalog(candidate);
  const items = [];
  for (const key of [...current.keys()].sort()) {
    if (old.get(key) === current.get(key)) continue;
    const [distro, version, profile] = key.split('/');
    const result = JSON.parse(
      execFileSync(process.execPath, [selector, 'targets', resolve(candidate), distro, version, profile], {
        encoding: 'utf8',
        timeout: 30000,
        maxBuffer: 4096,
        env: { PATH: process.env.PATH ?? '/usr/bin:/bin', HOME: '/nonexistent' },
      })
    );
    for (const target of result.targets) {
      if (target.platform !== 'linux' || !['amd64', 'arm64'].includes(target.arch)) {
        throw Error('unexpected native candidate target: ' + key);
      }
      items.push({ distro, version, profile, platform: target.platform, arch: target.arch });
    }
  }
  if (items.length > 40) throw Error('unbounded native base candidate matrix');
  return { include: items };
}

function selfTest() {
  const root = mkdtempSync(join(tmpdir(), 'nession-base-candidate-'));
  try {
    const old = join(root, 'old');
    const cand = join(root, 'cand');
    mkdirSync(join(old, 'ubuntu', '24.04', 'minimal'), { recursive: true });
    mkdirSync(join(cand, 'ubuntu', '24.04', 'minimal'), { recursive: true });
    const script = '#!/bin/bash\nif [ "$1" = targets ]; then printf "linux/amd64\\nlinux/arm64\\n"; fi\n';
    writeFileSync(join(old, 'ubuntu', '24.04', 'minimal', 'build.sh'), script);
    writeFileSync(join(cand, 'ubuntu', '24.04', 'minimal', 'build.sh'), script);
    assert.deepEqual(plan(old, cand), { include: [] });
    writeFileSync(join(cand, 'ubuntu', '24.04', 'minimal', 'build.sh'), script + '# change\n');
    assert.deepEqual(plan(old, cand).include.map((x) => x.arch), ['amd64', 'arm64']);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
  console.log('bases candidate selector positive/negative fixtures: PASS');
}

const [mode, ...args] = process.argv.slice(2);
if (mode === 'self-test') selfTest();
else if (mode === 'plan' && args.length === 2) process.stdout.write(JSON.stringify(plan(...args)) + '\n');
else throw Error('usage: catalog-candidate.mjs self-test | plan BASE_CATALOG CANDIDATE_CATALOG');
