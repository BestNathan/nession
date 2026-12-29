'use strict';
// #5777 SC-07: Post-merge main Case verifying:
// 1. Checked-out main invariants:
//    - NESSION_GATE_SCOPE_MODE: full enforced on release/full-E2E/full-sweep workflows.
//    - web-coverage present in gates/suites/release.gates.
//    - Unified scope selftest, Rust route/acyclicity validator, and Repository
//      Health full/scoped isolation self-tests pass.
// 2. Live GitHub receipts on main & scheduler (read-only):
//    - schedules/ci-full-sweep.yaml exists on scheduler branch targeting ci-full-sweep.yml.
//    - Completed success run of CI / Quality Full Sweep on main with Health artifacts.
//    - Completed success run of CI / Quality Gate on main with scope job and quality-impact artifact.
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const REPO = 'BestNathan/nession';
const API = 'https://api.github.com/repos/' + REPO;
const REPO_ROOT = path.resolve(__dirname, '../../../../..');

const FORCED_FULL_WORKFLOWS = [
  '.github/workflows/release-production.yml',
  '.github/workflows/release-staging.yml',
  '.github/workflows/e2e-full-regression.yml',
  '.github/workflows/ci-full-sweep.yml',
];

function runNode(args, label) {
  const output = execFileSync(process.execPath, args, {
    cwd: REPO_ROOT,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  return { label, ok: true, summary: output.trim().split('\n').slice(-2).join(' | ') };
}

function verifyStaticMainInvariants() {
  const checks = [];
  for (const rel of FORCED_FULL_WORKFLOWS) {
    const fullPath = path.join(REPO_ROOT, rel);
    const content = fs.readFileSync(fullPath, 'utf8');
    assert.match(
      content,
      /NESSION_GATE_SCOPE_MODE:\s*['"]?full['"]?/,
      `${rel} must enforce NESSION_GATE_SCOPE_MODE: full`,
    );
    checks.push({ check: `forced-full:${rel}`, ok: true });
  }

  const releaseSuite = fs.readFileSync(path.join(REPO_ROOT, 'gates/suites/release.gates'), 'utf8');
  const releaseEntries = releaseSuite.split(/\r?\n/).map((line) => line.trim()).filter((line) => line && !line.startsWith('#'));
  assert.ok(releaseEntries.includes('web-coverage'), 'gates/suites/release.gates must include web-coverage');
  checks.push({ check: 'release-suite:web-coverage', ok: true });

  checks.push(runNode(['--test', 'gates/lib/scope-selftest.mjs'], 'scope-selftest'));
  checks.push(runNode(['scripts/rust-test-route.mjs', '--validate'], 'rust-test-route-validate'));
  checks.push(runNode(['scripts/collect-repo-health.mjs', '--self-test'], 'collect-repo-health-selftest'));
  checks.push(runNode(['scripts/repository-health-latest.mjs', '--self-test'], 'repository-health-latest-selftest'));
  return checks;
}

async function githubJson(route) {
  const headers = {
    Accept: 'application/vnd.github+json',
    'User-Agent': 'nession-5777-sc07-case',
  };
  const token = process.env.GITHUB_TOKEN || process.env.GH_TOKEN;
  if (token) headers.Authorization = `Bearer ${token}`;
  const res = await fetch(API + route, { headers, signal: AbortSignal.timeout(20000) });
  if (!res.ok) {
    const err = new Error(`GitHub API ${res.status} on ${route}`);
    if (res.status === 403 || res.status === 429) err.unobservable = true;
    throw err;
  }
  return res.json();
}

async function verifyLiveReceipts() {
  const receipts = {};

  // 1. Scheduler entry exists on orphan scheduler branch.
  const schedEntry = await githubJson('/contents/schedules/ci-full-sweep.yaml?ref=scheduler');
  const schedText = Buffer.from(schedEntry.content || '', 'base64').toString('utf8');
  assert.match(schedText, /ci-full-sweep\.yml/, 'schedules/ci-full-sweep.yaml must dispatch ci-full-sweep.yml');
  receipts.scheduler = { path: 'schedules/ci-full-sweep.yaml', sha: schedEntry.sha };

  // 2. Latest completed success CI / Quality Full Sweep run on main has Health artifacts.
  const sweepRuns = await githubJson('/actions/workflows/ci-full-sweep.yml/runs?branch=main&status=completed&per_page=10');
  const sweep = (sweepRuns.workflow_runs || []).find((run) => run.conclusion === 'success');
  assert.ok(sweep, 'expected at least one successful CI / Quality Full Sweep run on main');
  const sweepArtifacts = await githubJson(`/actions/runs/${sweep.id}/artifacts?per_page=100`);
  const sweepHealth = (sweepArtifacts.artifacts || []).filter((a) => a.name.startsWith('repository-health-'));
  assert.ok(sweepHealth.length > 0, `CI / Quality Full Sweep run ${sweep.id} must publish repository-health-* artifacts`);
  receipts.fullSweep = {
    runId: sweep.id,
    headSha: sweep.head_sha,
    conclusion: sweep.conclusion,
    healthArtifacts: sweepHealth.map((a) => a.name).sort(),
  };

  // 3. Completed success CI / Quality Gate run on main has succeeded scope job + quality-impact artifact.
  const qgRuns = await githubJson('/actions/workflows/ci-quality.yml/runs?branch=main&event=push&status=completed&per_page=15');
  const qg = (qgRuns.workflow_runs || []).find((run) => run.conclusion === 'success');
  assert.ok(qg, 'expected at least one successful CI / Quality Gate push run on main');
  const qgJobs = await githubJson(`/actions/runs/${qg.id}/attempts/${qg.run_attempt}/jobs?per_page=100`);
  const scopeJob = (qgJobs.jobs || []).find((job) => job.name === 'scope');
  assert.ok(scopeJob && scopeJob.conclusion === 'success', `CI / Quality Gate run ${qg.id} scope job must succeed`);
  const qgArtifacts = await githubJson(`/actions/runs/${qg.id}/artifacts?per_page=100`);
  const impactArtifact = (qgArtifacts.artifacts || []).find((a) => a.name.startsWith('quality-impact-'));
  assert.ok(impactArtifact, `CI / Quality Gate run ${qg.id} must publish quality-impact-* artifact`);
  receipts.qualityGate = {
    runId: qg.id,
    attempt: qg.run_attempt,
    headSha: qg.head_sha,
    scopeJobId: scopeJob.id,
    impactArtifact: impactArtifact.name,
  };

  return receipts;
}

async function main() {
  const staticChecks = verifyStaticMainInvariants();
  let liveReceipts = null;
  let unobservableReason = null;
  try {
    liveReceipts = await verifyLiveReceipts();
  } catch (error) {
    if (error && error.unobservable) {
      unobservableReason = error.message;
    } else {
      throw error;
    }
  }
  const result = {
    issue: 5777,
    criterion: 'SC-07',
    status: unobservableReason ? 'pending' : 'pass',
    staticChecks,
    liveReceipts,
    ...(unobservableReason ? { reason: unobservableReason } : {}),
  };
  console.log(JSON.stringify(result, null, 2));
}

main().catch((error) => {
  console.error('SC-07 verification failed:', error && error.stack ? error.stack : error);
  process.exit(1);
});
