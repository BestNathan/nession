// Protected preflight verification for candidate Gate runner (`gates/run`) changes.
// Runs from the protected `control` checkout and treats candidate `objects` as data
// until its blob identity, non-runner immutability, syntax, selftests, and catalog
// validation all pass under a sanitized environment.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { repositoryGit } from '../../gates/lib/impact.mjs';

export const runnerProducerFile = 'gates/run';

const SHA_RE = /^[a-f0-9]{40}$/;
const ALLOWED_ENV_KEYS = [
  'PATH',
  'HOME',
  'TMPDIR',
  'RUNNER_TEMP',
  'USER',
  'LANG',
  'LC_ALL',
  'TERM',
  'NODE_PATH',
];

function gitBlobSha1(bytes) {
  return createHash('sha1')
    .update(`blob ${bytes.length}\0`)
    .update(bytes)
    .digest('hex');
}

function only(items, label) {
  assert.equal(items.length, 1, `missing or duplicate ${label}`);
  return items[0];
}

function sanitizedEnv(baseEnv = process.env) {
  const env = {};
  for (const key of ALLOWED_ENV_KEYS) {
    if (typeof baseEnv[key] === 'string' && baseEnv[key].length > 0) {
      env[key] = baseEnv[key];
    }
  }
  return env;
}

function verifyExecutableBlob(filePath, expectedOid, label) {
  const stat = fs.lstatSync(filePath);
  assert.equal(stat.isFile(), true, `${label} must be a regular file`);
  assert.equal(Boolean(stat.mode & 0o111), true, `${label} must be executable`);
  const bytes = fs.readFileSync(filePath);
  const actualOid = gitBlobSha1(bytes);
  assert.equal(actualOid, expectedOid, `${label} blob SHA mismatch`);
  return bytes;
}

function execStep(command, args, { cwd, env, label }) {
  try {
    execFileSync(command, args, {
      cwd,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
      encoding: 'utf8',
    });
  } catch (error) {
    const stdout = typeof error.stdout === 'string' ? error.stdout.trim() : '';
    const stderr = typeof error.stderr === 'string' ? error.stderr.trim() : '';
    const detail = [stderr, stdout].filter(Boolean).join('\n').slice(0, 2000);
    throw new Error(`${label} failed (exit ${error.status ?? 'unknown'})${detail ? `: ${detail}` : ''}`);
  }
}

export function verifyCandidateRunnerPreflight(controlRoot, objectsRoot, report, options = {}) {
  assert.ok(report && typeof report === 'object', 'invalid preflight report');
  assert.ok(Array.isArray(report.baseline?.objects?.runner), 'missing baseline runner inventory');
  assert.ok(Array.isArray(report.candidate?.objects?.runner), 'missing candidate runner inventory');

  const controlHead = repositoryGit(controlRoot, ['rev-parse', 'HEAD']).toString('utf8').trim();
  const objectsHead = repositoryGit(objectsRoot, ['rev-parse', 'HEAD']).toString('utf8').trim();
  assert.match(controlHead, SHA_RE, 'invalid control HEAD SHA');
  assert.match(objectsHead, SHA_RE, 'invalid objects HEAD SHA');
  assert.equal(report.baseline.revision, controlHead, 'baseline revision differs from protected control HEAD');
  assert.equal(report.candidate.revision, objectsHead, 'candidate revision differs from objects HEAD');

  // Non-`gates/run` runner entries (notably `gates/lib/common.sh`) remain strictly fail-closed.
  const baselineOther = report.baseline.objects.runner.filter(entry => entry.file !== runnerProducerFile);
  const candidateOther = report.candidate.objects.runner.filter(entry => entry.file !== runnerProducerFile);
  assert.deepEqual(candidateOther, baselineOther, 'non-runner shared runtime component changed');

  const baselineRunner = only(
    report.baseline.objects.runner.filter(entry => entry.file === runnerProducerFile),
    'baseline gates/run entry',
  );
  const candidateRunner = only(
    report.candidate.objects.runner.filter(entry => entry.file === runnerProducerFile),
    'candidate gates/run entry',
  );
  assert.equal(baselineRunner.mode, '100755', 'baseline gates/run must have mode 100755');
  assert.equal(candidateRunner.mode, '100755', 'candidate gates/run must have mode 100755');
  assert.match(baselineRunner.oid, SHA_RE, 'invalid baseline gates/run blob SHA');
  assert.match(candidateRunner.oid, SHA_RE, 'invalid candidate gates/run blob SHA');

  const candidateRunPath = path.join(objectsRoot, runnerProducerFile);
  verifyExecutableBlob(candidateRunPath, candidateRunner.oid, 'candidate gates/run');

  if (baselineRunner.oid === candidateRunner.oid) {
    return {
      changed: false,
      baselineOid: baselineRunner.oid,
      candidateOid: candidateRunner.oid,
    };
  }

  const runEnv = sanitizedEnv(options.env ?? process.env);
  execStep('bash', ['-n', candidateRunPath], {
    cwd: objectsRoot,
    env: runEnv,
    label: 'candidate gates/run syntax check',
  });

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'nession-runner-preflight-'));
  const tmpTar = path.join(tmpRoot, 'control.tar');
  const tmpProtected = path.join(tmpRoot, 'protected');
  try {
    fs.mkdirSync(tmpProtected);
    repositoryGit(controlRoot, ['archive', '--format=tar', '-o', tmpTar, 'HEAD']);
    execStep('tar', ['-xf', tmpTar, '-C', tmpProtected], {
      cwd: tmpRoot,
      env: runEnv,
      label: 'extract protected control tree',
    });
    fs.unlinkSync(tmpTar);

    const stagedRunnerPath = path.join(tmpProtected, runnerProducerFile);
    fs.copyFileSync(candidateRunPath, stagedRunnerPath);
    fs.chmodSync(stagedRunnerPath, 0o755);
    verifyExecutableBlob(stagedRunnerPath, candidateRunner.oid, 'staged candidate gates/run');

    // Run protected Main's selftests against the candidate runner so a PR cannot weaken them.
    execStep('bash', [path.join(tmpProtected, 'gates/lib/common-selftest.sh')], {
      cwd: tmpProtected,
      env: runEnv,
      label: 'protected gates/lib/common-selftest.sh',
    });
    execStep('bash', [path.join(tmpProtected, 'gates/run-selftest.sh')], {
      cwd: tmpProtected,
      env: runEnv,
      label: 'protected gates/run-selftest.sh',
    });

    // Run candidate's own selftests and full catalog validation in the candidate tree.
    execStep('bash', [path.join(objectsRoot, 'gates/lib/common-selftest.sh')], {
      cwd: objectsRoot,
      env: runEnv,
      label: 'candidate gates/lib/common-selftest.sh',
    });
    execStep('bash', [path.join(objectsRoot, 'gates/run-selftest.sh')], {
      cwd: objectsRoot,
      env: runEnv,
      label: 'candidate gates/run-selftest.sh',
    });
    execStep(candidateRunPath, ['--validate'], {
      cwd: objectsRoot,
      env: runEnv,
      label: 'candidate gates/run --validate',
    });
  } finally {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }

  return {
    changed: true,
    baselineOid: baselineRunner.oid,
    candidateOid: candidateRunner.oid,
  };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const [controlRoot, objectsRoot, preflightJsonPath] = process.argv.slice(2);
    assert.ok(
      controlRoot && objectsRoot && preflightJsonPath,
      'usage: quality-plan-runner-preflight.mjs CONTROL_ROOT OBJECTS_ROOT PREFLIGHT_JSON',
    );
    const report = JSON.parse(fs.readFileSync(preflightJsonPath, 'utf8'));
    const result = verifyCandidateRunnerPreflight(
      path.resolve(controlRoot),
      path.resolve(objectsRoot),
      report,
    );
    console.log(
      result.changed
        ? `Verified candidate gates/run contract (${result.baselineOid} -> ${result.candidateOid})`
        : `Candidate gates/run unchanged (${result.candidateOid})`,
    );
  } catch (error) {
    const diagnostic = String(error.message).replace(/[\x00-\x1f\x7f]/g, ' ').slice(0, 1000);
    console.error('Quality runner preflight: ' + diagnostic);
    process.exitCode = 1;
  }
}
