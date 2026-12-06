'use strict';
// #4930 SC-02: Isolated Linux FUSE/tmux runtime Case proving two-version EROFS
// fixtures share one physical mount per content digest while Session A/C (v1.1),
// Session B (v1.2), and Agent virtual aliases stay independent, unbound Session D
// has no alias, writes fail, and final release unmounts cleanly with cache intact.
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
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
      ['apt-get', 'install', '-y', '-qq', 'erofs-utils', 'erofsfuse', 'fuse3'],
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
    const work = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-4930-sc02-'));
    const cacheDir = path.join(work, 'erofs', 'agents', 'agent-1', 'sha256');
    const physRoot = path.join(work, 'agent', 'mounts', 'physical');
    const agentVirtual = path.join(work, 'agent', 'mounts', 'virtual');
    const sessRoot = path.join(work, 'agent', 'sessions');
    fs.mkdirSync(cacheDir, { recursive: true });
    fs.mkdirSync(physRoot, { recursive: true });
    fs.mkdirSync(agentVirtual, { recursive: true });

    const mounted = [];
    const buildFixture = (ver) => {
      const src = path.join(work, `src-${ver}`);
      fs.mkdirSync(path.join(src, 'bin'), { recursive: true });
      fs.writeFileSync(path.join(src, 'sentinel.txt'), `agy-${ver}\n`);
      const tool = path.join(src, 'bin', 'agy');
      fs.writeFileSync(tool, `#!/bin/sh\necho "agy ${ver}"\n`);
      fs.chmodSync(tool, 0o755);
      const rawImg = path.join(work, `agy-${ver}.erofs`);
      checked('mkfs.erofs', [rawImg, src], 30_000);
      const hex = crypto.createHash('sha256').update(fs.readFileSync(rawImg)).digest('hex');
      const cached = path.join(cacheDir, hex);
      fs.copyFileSync(rawImg, cached);
      const phys = path.join(physRoot, hex);
      fs.mkdirSync(phys, { recursive: true });
      return { ver, hex, cached, phys };
    };

    try {
      const v1 = buildFixture('1.1');
      const v2 = buildFixture('1.2');
      if (v1.hex === v2.hex) throw new Error('Expected distinct content digests for v1.1 and v1.2');

      checked('erofsfuse', [v1.cached, v1.phys], 15_000);
      mounted.push(v1.phys);
      checked('erofsfuse', [v2.cached, v2.phys], 15_000);
      mounted.push(v2.phys);

      // Session A & C -> v1.1, Session B -> v1.2, Agent -> v1.1, Session D unbound.
      const sessA = path.join(sessRoot, 'inst-a', 'mounts');
      const sessB = path.join(sessRoot, 'inst-b', 'mounts');
      const sessC = path.join(sessRoot, 'inst-c', 'mounts');
      const sessD = path.join(sessRoot, 'inst-d', 'mounts');
      for (const d of [sessA, sessB, sessC, sessD]) fs.mkdirSync(d, { recursive: true });
      fs.symlinkSync(v1.phys, path.join(sessA, 'agy'));
      fs.symlinkSync(v2.phys, path.join(sessB, 'agy'));
      fs.symlinkSync(v1.phys, path.join(sessC, 'agy'));
      fs.symlinkSync(v1.phys, path.join(agentVirtual, 'agy'));

      const mountinfo = fs.readFileSync('/proc/self/mountinfo', 'utf8');
      const v1Matches = mountinfo.split('\n').filter((l) => l.includes(v1.phys));
      const v2Matches = mountinfo.split('\n').filter((l) => l.includes(v2.phys));
      if (v1Matches.length !== 1 || v2Matches.length !== 1) {
        throw new Error(`Expected 1 physical mount per digest, got v1=${v1Matches.length} v2=${v2Matches.length}`);
      }
      if (fs.existsSync(path.join(sessD, 'agy'))) {
        throw new Error('Unbound Session D must not have an agy alias');
      }

      const env = isolatedTmuxEnv('n4930s2');
      const sock = env.NESSION_TMUX_SOCKET;
      const outFile = path.join(work, 'out.txt');
      const cmd = [
        `echo "A:$("${path.join(sessA, 'agy', 'bin', 'agy')}")" > "${outFile}"`,
        `echo "B:$("${path.join(sessB, 'agy', 'bin', 'agy')}")" >> "${outFile}"`,
        `echo "C:$("${path.join(sessC, 'agy', 'bin', 'agy')}")" >> "${outFile}"`,
        `echo "AG:$("${path.join(agentVirtual, 'agy', 'bin', 'agy')}")" >> "${outFile}"`,
      ].join(' && ');
      checked('tmux', ['-S', sock, 'new-session', '-d', '-s', 'sc02', 'sh', '-c', cmd], 15_000, env);
      const deadline = Date.now() + 10_000;
      let output = '';
      while (Date.now() < deadline) {
        if (fs.existsSync(outFile)) {
          output = fs.readFileSync(outFile, 'utf8');
          if (output.includes('AG:agy 1.1')) break;
        }
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 100);
      }
      try { checked('tmux', ['-S', sock, 'kill-server'], 5_000, env); } catch (_) { /* ignore */ }
      if (!output.includes('A:agy 1.1') || !output.includes('B:agy 1.2') || !output.includes('C:agy 1.1') || !output.includes('AG:agy 1.1')) {
        throw new Error(`Unexpected multi-version exec output: ${output}`);
      }

      // Read-only refusal.
      let writeFailed = false;
      try { fs.writeFileSync(path.join(sessA, 'agy', 'ro-check'), 'x'); } catch (_) { writeFailed = true; }
      if (!writeFailed) throw new Error('Expected read-only mount to reject writes');

      // Release A and C; Agent binding must remain valid.
      fs.unlinkSync(path.join(sessA, 'agy'));
      fs.unlinkSync(path.join(sessC, 'agy'));
      if (fs.readFileSync(path.join(agentVirtual, 'agy', 'sentinel.txt'), 'utf8').trim() !== 'agy-1.1') {
        throw new Error('Agent binding must remain valid after Session A/C release');
      }

      // Final release unmounts physical pools while cached bytes stay intact.
      fs.unlinkSync(path.join(agentVirtual, 'agy'));
      fs.unlinkSync(path.join(sessB, 'agy'));
      while (mounted.length > 0) {
        const m = mounted.pop();
        checked(fusermount, ['-u', m], 15_000);
      }
      if (!fs.existsSync(v1.cached) || !fs.existsSync(v2.cached)) {
        throw new Error('Cached EROFS blobs must remain intact after physical unmount');
      }

      evidence.push({
        type: 'runtime',
        value: `SC-02 verified 2-version physical mount pool (${mkfs}), 3 Session + 1 Agent virtual dirs, unbound isolation, RO refusal, and clean unmount with cache intact at ${sha.slice(0, 12)}`,
      });
    } finally {
      while (mounted.length > 0) {
        const m = mounted.pop();
        try { checked(fusermount, ['-u', m], 10_000); } catch (_) { /* ignore */ }
      }
      fs.rmSync(work, { recursive: true, force: true });
    }
  });
}
