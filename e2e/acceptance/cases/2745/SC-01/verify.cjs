'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { run, targetSha, checked } = require('../../../shared/control-mode-cases.cjs');
const { root, withWorkspace, install } = require('../../../shared/pnpm-install.cjs');

run(({ evidence }) => {
  const sha = targetSha();
  const version = checked('pnpm', ['--version'], 30000).trim();
  assert.equal('pnpm@' + version, require(path.join(root, 'package.json')).packageManager);
  assert.equal(process.versions.node.split('.')[0], '24');
  withWorkspace(first => withWorkspace(second => {
    const store = path.join(first, 'store');
    const frozen = ['--store-dir', store, '--package-import-method=hardlink'];
    for (const [dir, flags] of [[first, frozen], [second, [...frozen, '--offline']]]) {
      install(dir, 'web', flags);
      assert.ok(!fs.existsSync(path.join(dir, 'e2e/node_modules')));
      install(dir, 'e2e', flags);
      assert.ok(!fs.existsSync(path.join(dir, 'pages/node_modules')));
      for (const tool of ['web/node_modules/.bin/vite', 'e2e/node_modules/.bin/playwright']) {
        assert.ok(fs.existsSync(path.join(dir, tool)), tool);
      }
    }
    const manifest = 'web/node_modules/vite/package.json';
    const a = fs.statSync(path.join(first, manifest));
    const b = fs.statSync(path.join(second, manifest));
    assert.deepEqual([a.dev, a.ino], [b.dev, b.ino]);
    const marker = 'web/node_modules/.workspace-marker';
    fs.writeFileSync(path.join(first, marker), sha);
    assert.ok(!fs.existsSync(path.join(second, marker)));
    evidence.push({type: 'runtime', value: sha + ': pnpm ' + version +
      ' bootstrapped Web/E2E in isolated workspaces, offline reuse of Vite inode ' +
      a.ino + ' with independent dependency paths and no Pages install'});
  }));
  return 'Frozen Web/E2E installs reused immutable package content offline in an independent workspace.';
});
