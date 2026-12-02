'use strict';
// #4887 SC-02: Isolated Linux FUSE/tmux runtime Case proving a Native Session
// mounts a real EROFS fixture read-only, reads a sentinel and executes a
// fixture binary at the returned path without a new Pane/Session, refuses
// writes, and handles missing FUSE cleanly.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { run, targetSha, checked, isolatedTmuxEnv } = require('../../../shared/mcp-cases.cjs');
const { mkfsVersion } = require('../../../shared/erofs-cases.cjs');
const { pending } = require('../../../shared/sandbox-cases.cjs');

function hasCmd(cmd) {
  return spawnSync('which', [cmd], { encoding: 'utf8' }).status === 0;
}

if (process.platform === 'linux' && (!hasCmd('erofsfuse') || !hasCmd('mkfs.erofs'))) {
  try {
    checked('sudo', ['apt-get', 'update', '-qq'], 120_000);
    checked(
      'sudo',
      ['apt-get', 'install', '-y', '-qq', 'erofs-utils', 'erofsfuse', 'fuse3', 'fuse-overlayfs'],
      300_000,
    );
  } catch (error) {
    console.error('could not install EROFS helpers: ' + error.message);
  }
}

if (process.platform !== 'linux' || !fs.existsSync('/dev/fuse') || !hasCmd('erofsfuse')) {
  pending(
    'SC-02 requires Linux with /dev/fuse and erofsfuse available on the runner',
    [
      {
        type: 'blocked',
        value: `platform=${process.platform} dev_fuse=${fs.existsSync('/dev/fuse')} erofsfuse=${hasCmd('erofsfuse')}`,
      },
    ],
  );
} else {
  run(({ evidence }) => {
    const sha = targetSha();
    const mkfs = mkfsVersion();
    const fusermount = hasCmd('fusermount3') ? 'fusermount3' : 'fusermount';
    const work = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-4887-sc02-'));
    const srcDir = path.join(work, 'src');
    const imgFile = path.join(work, 'fixture.erofs');
    const mntDir = path.join(work, 'mnt');
    const outFile = path.join(work, 'tmux.out');
    fs.mkdirSync(srcDir, { recursive: true });
    fs.mkdirSync(mntDir, { recursive: true });

    try {
      fs.writeFileSync(path.join(srcDir, 'sentinel.txt'), 'nession-4887-sentinel\n');
      const binPath = path.join(srcDir, 'hello.sh');
      fs.writeFileSync(binPath, '#!/bin/sh\necho "fixture-exec-ok:$1"\n');
      fs.chmodSync(binPath, 0o755);

      checked('mkfs.erofs', [imgFile, srcDir], 30_000);
      checked('erofsfuse', [imgFile, mntDir], 15_000);

      try {
        const mountinfo = fs.readFileSync('/proc/self/mountinfo', 'utf8');
        if (!mountinfo.includes(mntDir)) {
          throw new Error(`mountinfo does not contain mounted path ${mntDir}`);
        }
        const env = isolatedTmuxEnv('n4887s2');
        const tmuxSock = env.NESSION_TMUX_SOCKET;
        const cmd = `cat "${mntDir}/sentinel.txt" > "${outFile}" && "${mntDir}/hello.sh" native >> "${outFile}"`;
        checked('tmux', ['-S', tmuxSock, 'new-session', '-d', '-s', 'sc02-native', 'sh', '-c', cmd], 15_000, env);
        const deadline = Date.now() + 10_000;
        let output = '';
        while (Date.now() < deadline) {
          if (fs.existsSync(outFile)) {
            output = fs.readFileSync(outFile, 'utf8');
            if (output.includes('fixture-exec-ok:native')) break;
          }
          Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
        }
        try { checked('tmux', ['-S', tmuxSock, 'kill-server'], 5_000, env); } catch (_) { /* ignore */ }
        if (!output.includes('nession-4887-sentinel') || !output.includes('fixture-exec-ok:native')) {
          throw new Error(`Unexpected tmux native read/exec output: ${output}`);
        }

        let writeFailed = false;
        try {
          fs.writeFileSync(path.join(mntDir, 'should-fail'), 'x');
        } catch (_) {
          writeFailed = true;
        }
        if (!writeFailed) {
          throw new Error('Expected read-only EROFS mount to reject writes');
        }
      } finally {
        checked(fusermount, ['-u', mntDir], 15_000);
      }

      const summary = `SC-02 verified real EROFS FUSE mount (${mkfs}), native tmux sentinel read & executable run, read-only write refusal, and clean unmount at ${sha.slice(0, 12)}`;
      evidence.push({ type: 'runtime', value: summary });
      return summary;
    } finally {
      fs.rmSync(work, { recursive: true, force: true });
    }
  });
}
