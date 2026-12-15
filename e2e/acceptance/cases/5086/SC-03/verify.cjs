'use strict';

const {
  assert, fs, path, targetSha, makeRoot, mkdirPrivate, waitForTcp, waitForExit,
  sha256File, makeRealReleaseTarball, BINARIES, main,
} = require('../../../shared/release-hardening-cases.cjs');
const { fixture, command, configure, launchOld, reap } =
  require('../../../shared/persistent-daemon-cases.cjs');

main(async () => {
  const sha = targetSha();
  const evidence = [];
  for (const role of ['agent', 'server']) {
    const root = makeRoot('5086-upgrade-' + role);
    const children = [];
    try {
      const f = fixture(role, root);
      const port = await configure(f);
      const runtimeArtifact = path.join(mkdirPrivate(path.join(f.home, 'runtime')), 'agent.pid');
      fs.writeFileSync(runtimeArtifact, 'archive-exclusion-fixture');
      const identity = path.join(mkdirPrivate(path.join(f.home, 'agent')), 'identity');
      if (role === 'agent') fs.writeFileSync(identity, 'acceptance-5086-agent\n', { mode: 0o600 });
      const version = command(f.current, ['--version'], f.env).trim().split(/\s+/).at(-1);
      const asset = makeRealReleaseTarball(root, version);
      const prior = BINARIES.map(name => sha256File(path.join(f.install, name)));
      const configDigest = sha256File(f.config);
      const identityDigest = role === 'agent' ? sha256File(identity) : null;
      const releaseRoot = path.join(f.home, 'versions');
      const install = success => command(f.current, ['install', version, '--yes', '--local-artifact',
        asset.tarball, '--artifact-sha256', asset.checksum], f.env, success);
      const assertUnchanged = () => {
        assert.deepEqual(BINARIES.map(name => sha256File(path.join(f.install, name))), prior);
        assert.equal(sha256File(f.config), configDigest);
        if (identityDigest) assert.equal(sha256File(identity), identityDigest);
        assert.ok(!fs.existsSync(releaseRoot), 'refusal created an archive');
      };

      const original = await launchOld(f, children);
      await waitForTcp(port);
      fs.unlinkSync(f.state);
      assert.match(install(false), /outcome=unchanged result=failed/);
      assertUnchanged();
      await waitForTcp(port);
      if (role === 'server') {
        const secondConfig = path.join(root, 'second.toml');
        const secondPort = await configure(f, secondConfig, true);
        const second = await launchOld(f, children, secondConfig, path.join(root, 'second.pid'));
        await waitForTcp(secondPort);
        assert.match(install(false), /ambiguous server ownership/);
        assertUnchanged();
        await waitForTcp(port);
        await waitForTcp(secondPort);
        second.kill('SIGTERM');
        await waitForExit(second);
      }

      original.kill('SIGTERM');
      await waitForExit(original);
      assert.match(install(true), /outcome=committed result=ok/);
      const archive = path.join(releaseRoot, '1.2.0');
      assert.deepEqual(BINARIES.map(name => sha256File(path.join(archive, 'bin', name))), prior);
      assert.deepEqual(BINARIES.map(name => sha256File(path.join(f.install, name))),
        BINARIES.map(name => sha256File(path.join(root, 'real-binaries-' + version, name))));
      assert.equal(sha256File(f.config), configDigest);
      if (identityDigest) assert.equal(sha256File(identity), identityDigest);
      assert.ok(!fs.existsSync(path.join(archive, 'runtime')));
      assert.equal(fs.readFileSync(runtimeArtifact, 'utf8'), 'archive-exclusion-fixture');
      evidence.push({ type: 'runtime', value: `${role} custom lost record held Current and archive unchanged; stopped replacement verified by binary and config digests` +
        (role === 'server' ? '; two live candidates refused without terminating either' : ', Agent identity retained') });
    } finally {
      try { await reap(children); } finally { fs.rmSync(root, { recursive: true, force: true }); }
    }
  }
  return { summary: `${process.platform} ${process.arch} live-writer and stopped installation barriers at ${sha}`, evidence };
});
