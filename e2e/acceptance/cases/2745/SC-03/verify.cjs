'use strict';
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const { run, targetSha } = require('../../../shared/control-mode-cases.cjs');
const { root, withWorkspace, install } = require('../../../shared/pnpm-install.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  withWorkspace(dir => {
    const pages = path.join(dir, 'pages');
    execFileSync('git', ['archive', '--format=tar', '--output', path.join(dir, 'source.tar'),
      sha, 'pages', 'scripts', '.github/workflows'], {cwd: root});
    execFileSync('tar', ['-xf', 'source.tar'], {cwd: dir});
    assert.ok(!fs.existsSync(path.join(pages, 'node_modules')));
    assert.ok(!fs.existsSync(path.join(dir, 'web')));
    const output = execFileSync(process.execPath, ['--test', 'tests/project.test.mjs',
      'tests/publish-prototypes.test.mjs', 'tests/mcp-export-gate.test.mjs'],
      {cwd: pages, encoding: 'utf8', timeout: 120000});
    assert.match(output, /pass [1-9]/);
    install(dir, 'pages', ['--ignore-scripts']);
    for (const command of ['typecheck', 'build:ui']) {
      execFileSync('pnpm', ['run', command], {cwd: pages, timeout: 120000});
    }
    for (const file of ['index.html', 'workflows.html']) {
      assert.ok(fs.statSync(path.join(pages, '.build/ui', file)).size > 0);
    }
    evidence.push({type: 'runtime', value: sha + ': ' + output.match(/pass \d+/)[0] +
      ' native projection/security checks without dependencies, frozen Pages typecheck and two Vite entrypoints without Web'});
  });
  return 'Native projection and publication checks precede the independent UI install.';
});
