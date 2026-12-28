'use strict';
const { execFileSync } = require('node:child_process');
const { copyFileSync, mkdirSync, mkdtempSync, rmSync } = require('node:fs');
const path = require('node:path');
const { tmpdir } = require('node:os');
const root = path.resolve(__dirname, '../../..');

function withWorkspace(check) {
  const dir = mkdtempSync(path.join(tmpdir(), 'nession-js-'));
  try {
    for (const file of ['package.json', 'pnpm-lock.yaml', 'pnpm-workspace.yaml', '.pnpmfile.cjs']) {
      copyFileSync(path.join(root, file), path.join(dir, file));
    }
    check(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function install(dir, project, options = []) {
  const folder = path.join(dir, project);
  mkdirSync(folder, { recursive: true });
  for (const file of ['package.json', 'pnpm-lock.yaml']) {
    copyFileSync(path.join(root, project, file), path.join(folder, file));
  }
  const args = ['--filter', './' + project, '--fail-if-no-match', 'install', '--frozen-lockfile', ...options];
  execFileSync('pnpm', args, { cwd: dir, timeout: 180000, encoding: 'utf8' });
}
module.exports = { root, withWorkspace, install };
