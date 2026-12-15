'use strict';
// #5312 SC-08: real owner replay, real scheduled wake and public evidence.
//
// Post-merge runtime Case at the exact target main SHA. It reads GitHub-owned
// public records only: an actual BestNathan workflow_dispatch of Metrics /
// Replay Request and its workflow_run Metrics / Repository Health run, an
// actual scheduled Metrics run after the target merge, each run's successful
// authorize/collect/publish jobs and steps, its Run Store receipt artifact,
// the linear three-file metrics projection commit it produced (and its parent
// snapshot for before/after freshness), public SVG source links at that
// commit, and the public Pages data/JS source links rebuilt from a snapshot
// descending from the replay projection. Scheduler gaps are reported as a
// separate observation, never hidden or converted into fabricated evidence.
// Missing replay/scheduled/Pages evidence is Pending; contradictory completed
// evidence is Fail.
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { spawnSync } = require('node:child_process');
const { targetSha } = require('../../../shared/mcp-cases.cjs');
const {
  api, pagesText, readMetricsSnapshot, isAncestor,
  projectionForRun, inspectMetricsRun, listWorkflowRuns, findReplayRequest,
  assertPublicSvg, REPOSITORY, METRICS_WORKFLOW, HEALTH_KEYS, ROOT,
} = require('../../../shared/repository-metrics-readback.cjs');

const GAP_THRESHOLD_MS = 5 * 60 * 60 * 1000;
const RECENT_RUN_MS = 5 * 60 * 1000;

function runReplaySourceSelfTest(evidence) {
  const result = spawnSync(process.execPath,
    [path.join(ROOT, 'scripts/metrics-replay-source.mjs'), 'self-test'], {
      cwd: ROOT,
      encoding: 'utf8',
      timeout: 120000,
      maxBuffer: 16 * 1024 * 1024,
      env: { ...process.env, GH_TOKEN: '', GITHUB_TOKEN: '' },
    });
  assert.equal(result.error, undefined,
    'metrics replay source self-test could not run: ' + String(result.error));
  const output = String(result.stdout || '') + '\n' + String(result.stderr || '');
  assert.equal(result.status, 0,
    'metrics replay source self-test failed: ' + output.slice(-3500));
  assert.ok(output.includes(
    'Metrics Replay trusted-main source provenance: owner, exact SHA, actor, attempt, trigger and fallback negatives passed'),
  'metrics replay source self-test lacked its completion proof');
  evidence.push({
    type: 'runtime',
    value: 'target scripts/metrics-replay-source.mjs re-ran owner/exact-SHA/actor/attempt/trigger/fallback authorization fixtures and passed',
  });
}

function freshness(snapshot) {
  const health = {};
  for (const key of HEALTH_KEYS) {
    const slot = snapshot.health[key];
    health[key] = slot.sample
      ? slot.status + '@' + slot.sample.source_sha.slice(0, 12) +
        '#run' + slot.sample.run_id
      : 'unavailable' +
        (slot.latest_attempt ? '#latest' + slot.latest_attempt.outcome : '');
  }
  return health;
}

function projectionEvidence(label, projection) {
  return label + ' projection ' + projection.commit_sha +
    ' (parent ' + projection.parent_sha + ') changed exactly ' +
    'metrics.json, repo-metrics-dark.svg and repo-metrics-light.svg; ' +
    'before freshness: main ' + projection.before.commit_sha +
    ' generated ' + projection.before.generated_at + ' ' +
    JSON.stringify(freshness(projection.before)) +
    '; after freshness: main ' + projection.snapshot.commit_sha +
    ' generated ' + projection.snapshot.generated_at + ' ' +
    JSON.stringify(freshness(projection.snapshot));
}

function scheduledGapEvidence(scheduleRuns, targetTime, now) {
  const runs = scheduleRuns.filter((run) =>
    run.path === METRICS_WORKFLOW && run.event === 'schedule' &&
    run.head_branch === 'main' &&
    Number.isFinite(Date.parse(run.created_at)) &&
    Date.parse(run.created_at) >= targetTime - 48 * 60 * 60 * 1000)
    .slice().sort((a, b) => Date.parse(a.created_at) - Date.parse(b.created_at));
  if (runs.length < 2) {
    return 'observed scheduling gaps (separate from proof): fewer than two ' +
      'scheduled runs in the bounded 7-day window';
  }
  const gaps = [];
  for (let index = 1; index < runs.length; index += 1) {
    const previous = runs[index - 1];
    const current = runs[index];
    const delta = Date.parse(current.created_at) - Date.parse(previous.created_at);
    if (delta > GAP_THRESHOLD_MS) {
      gaps.push({
        from: previous.id + '@' + previous.created_at,
        to: current.id + '@' + current.created_at,
        hours: Math.round((delta / 3600000) * 10) / 10,
      });
    }
  }
  const tail = gaps.slice(-10);
  return 'observed scheduling gaps (separate from proof; cron 17 */4 * * *, ' +
    'interval > 5h in the bounded window ending ' +
    new Date(now).toISOString() + '): ' +
    (tail.length
      ? JSON.stringify(tail)
      : 'none between ' + runs[0].created_at + ' and ' +
        runs[runs.length - 1].created_at);
}

async function verifyPages(target, replay, replayProjection, evidence) {
  const siteBody = await pagesText('data/site.json', { allowMissing: true });
  if (siteBody === null) {
    return { pending: 'public Pages data/site.json is not available yet' };
  }
  const site = JSON.parse(siteBody);
  assert.ok(site && typeof site === 'object', 'public Pages site.json invalid');
  const siteGenerated = Date.parse(site.generated_at);
  assert.ok(Number.isFinite(siteGenerated),
    'public Pages site.json generated_at invalid');
  if (siteGenerated <= Date.parse(replay.run.updated_at)) {
    return {
      pending: 'public Pages snapshot ' + site.generated_at +
        ' predates the owner replay completion ' + replay.run.updated_at,
    };
  }
  assert.ok(site.repository?.health && typeof site.repository.health === 'object',
    'public Pages snapshot after replay has no repository health projection');
  const mainSha = site.source?.main_sha;
  assert.match(String(mainSha), /^[a-f0-9]{40}$/,
    'public Pages source.main_sha invalid');
  if (!await isAncestor(target, mainSha)) {
    return {
      pending: 'public Pages main ' + mainSha +
        ' does not include target ' + target.slice(0, 12) + ' yet',
    };
  }
  const metricsSha = site.source?.metrics_sha;
  assert.match(String(metricsSha), /^[a-f0-9]{40}$/,
    'public Pages source.metrics_sha invalid');
  if (!await isAncestor(replayProjection.commit_sha, metricsSha)) {
    return {
      pending: 'public Pages metrics ' + metricsSha +
        ' does not descend from replay projection ' +
        replayProjection.commit_sha.slice(0, 12) + ' yet',
    };
  }
  const rawSnapshot = await readMetricsSnapshot(metricsSha);
  assert.ok(Date.parse(rawSnapshot.generated_at) >=
    Date.parse(replayProjection.snapshot.generated_at),
  'public Pages metrics snapshot predates the replay projection');
  const { makeProjection } = await import(pathToFileURL(
    path.join(ROOT, 'pages/scripts/project.mjs')).href);
  const projected = makeProjection({
    repository: rawSnapshot,
    meta: { main_sha: site.source.main_sha, metrics_sha: metricsSha },
  });
  assert.deepEqual(site.repository.health, projected.repository.health,
    'public Pages repository.health does not match raw metrics.json at ' +
    'source.metrics_sha');

  const index = await pagesText('');
  assert.ok(index.includes('<script type="module"'),
    'public Pages index shell is not the Vite application');
  const queue = [...new Set([...index.matchAll(
    /(?:src|href)="\.\/(assets\/[A-Za-z0-9_.-]{1,120}\.js)"/g,
  )].map((match) => match[1]))];
  assert.ok(queue.length > 0, 'public Pages shell references no JS assets');
  const seen = new Set();
  const bundles = [];
  let bytes = 0;
  while (queue.length && seen.size < 30) {
    const asset = queue.shift();
    if (seen.has(asset)) continue;
    seen.add(asset);
    const body = await pagesText(asset);
    bytes += body.length;
    assert.ok(bytes <= 30 * 1024 * 1024,
      'public Pages JavaScript closure exceeds bound');
    bundles.push([asset, body]);
    for (const match of body.matchAll(
      /["'`](assets\/[A-Za-z0-9_.-]{1,120}\.js)["'`]/g,
    )) {
      if (!seen.has(match[1])) queue.push(match[1]);
    }
  }
  const sourceAssets = bundles.filter(([, body]) =>
    body.includes('latest_run_id')).map(([asset]) => asset);
  const linkAssets = bundles.filter(([, body]) =>
    body.includes('https://github.com/BestNathan/nession/actions/runs/'))
    .map(([asset]) => asset);
  assert.ok(sourceAssets.length > 0,
    'public Pages JavaScript does not contain the latest-attempt source-link owner (latest_run_id)');
  assert.ok(linkAssets.length > 0,
    'public Pages JavaScript lacks the GitHub Actions run source-link prefix');
  evidence.push({
    type: 'runtime',
    value: 'public Pages site generated ' + site.generated_at +
      ' sources main ' + site.source.main_sha + ' and metrics ' + metricsSha +
      ' (descending from replay projection ' + replayProjection.commit_sha +
      '); repository.health exactly matches raw metrics.json; served JS assets ' +
      sourceAssets.join(',') + ' contain latest_run_id and ' +
      linkAssets.join(',') + ' contain actions/runs source links',
  });
  return { pass: true };
}

async function verify(target, evidence) {
  runReplaySourceSelfTest(evidence);
  const targetCommit = await api('commits/' + target);
  assert.equal(targetCommit?.sha, target, 'target commit is not public');
  const targetTime = Date.parse(targetCommit.commit?.committer?.date ||
    targetCommit.commit?.author?.date);
  assert.ok(Number.isFinite(targetTime), 'target commit timestamp invalid');
  const now = Date.now();

  // 1. Actual owner replay request -> workflow_run Metrics publication.
  const replayRuns = await listWorkflowRuns(METRICS_WORKFLOW,
    'event=workflow_run');
  const postTargetReplay = replayRuns.filter((run) =>
    run.path === METRICS_WORKFLOW && run.event === 'workflow_run' &&
    run.head_branch === 'main' &&
    Number.isFinite(Date.parse(run.created_at)) &&
    Date.parse(run.created_at) >= targetTime - 120000)
    .slice().sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at));
  const replayInProgress = postTargetReplay.find((run) =>
    ['queued', 'in_progress', 'waiting', 'requested', 'pending'].includes(run.status));
  let replaySelected = null;
  for (const candidate of postTargetReplay) {
    if (candidate.status !== 'completed' || candidate.conclusion !== 'success') continue;
    if (!await isAncestor(target, candidate.head_sha)) continue;
    const inspected = await inspectMetricsRun(candidate, 'workflow_run');
    const request = await findReplayRequest(inspected.run);
    if (!request) {
      if (now - Date.parse(inspected.run.updated_at) < RECENT_RUN_MS) {
        return {
          pending: 'owner replay Metrics run ' + inspected.run.id +
            ' completed very recently; awaiting its owner workflow_dispatch source run',
        };
      }
      throw new Error('owner replay Metrics run ' + inspected.run.id +
        ' has no matching BestNathan Metrics / Replay Request workflow_dispatch');
    }
    const projection = await projectionForRun(inspected.run);
    if (!projection) {
      if (now - Date.parse(inspected.run.updated_at) < RECENT_RUN_MS) {
        return {
          pending: 'owner replay Metrics run ' + inspected.run.id +
            ' succeeded; awaiting its metrics branch projection commit',
        };
      }
      throw new Error('owner replay Metrics run ' + inspected.run.id +
        ' has no readable three-file metrics projection commit');
    }
    replaySelected = { run: inspected, request, projection };
    break;
  }
  if (!replaySelected) {
    if (replayInProgress) {
      return {
        pending: 'owner replay Metrics run ' + replayInProgress.id +
          ' is ' + replayInProgress.status,
      };
    }
    const failed = postTargetReplay.find((run) =>
      run.status === 'completed' && run.conclusion !== 'success');
    if (failed) {
      throw new Error('post-target workflow_run Metrics run ' + failed.id +
        ' did not succeed (' + failed.conclusion + ')');
    }
    return {
      pending: 'no successful owner replay workflow_run Metrics run after target ' +
        target.slice(0, 12) + ' yet',
    };
  }
  const { run: replay, request: replayRequest, projection: replayProjection } =
    replaySelected;
  const replaySvg = await assertPublicSvg(replayProjection.commit_sha,
    replayProjection.snapshot, 'replay');
  evidence.push({
    type: 'runtime',
    value: 'owner replay: request Run ' + replayRequest.id + '/' +
      replayRequest.run_attempt + ' (' + replayDescription(replayRequest) +
      ') triggered Metrics Run ' + replay.run.id + '/' +
      replay.run.run_attempt + ' at ' + replay.run.created_at +
      ' head ' + replay.run.head_sha + '; received receipt artifact ' +
      replay.receipt.id + ' ' + replay.receipt.name + ' digest ' +
      replay.receipt.digest + ' expires ' + replay.receipt.expires_at,
  });
  evidence.push({ type: 'runtime', value: projectionEvidence('replay', replayProjection) });
  evidence.push({
    type: 'runtime',
    value: 'public SVGs at ' + replaySvg.label + ' commit ' +
      replayProjection.commit_sha + ' contain main ' +
      replayProjection.snapshot.commit_sha + ' / updated ' +
      replayProjection.snapshot.generated_at + ' and source links ' +
      JSON.stringify(replaySvg.themes),
  });

  // 2. Real scheduled wake after target, plus reporting of scheduler gaps.
  const scheduleRuns = await listWorkflowRuns(METRICS_WORKFLOW,
    'event=schedule');
  const postTargetSchedule = scheduleRuns.filter((run) =>
    run.path === METRICS_WORKFLOW && run.event === 'schedule' &&
    run.head_branch === 'main' &&
    Number.isFinite(Date.parse(run.created_at)) &&
    Date.parse(run.created_at) >= targetTime - 120000)
    .slice().sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at));
  const scheduleInProgress = postTargetSchedule.find((run) =>
    ['queued', 'in_progress', 'waiting', 'requested', 'pending'].includes(run.status));
  let scheduledSelected = null;
  for (const candidate of postTargetSchedule) {
    if (candidate.status !== 'completed' || candidate.conclusion !== 'success') continue;
    if (!await isAncestor(target, candidate.head_sha)) continue;
    const inspected = await inspectMetricsRun(candidate, 'schedule');
    const projection = await projectionForRun(inspected.run);
    if (!projection) {
      if (now - Date.parse(inspected.run.updated_at) < RECENT_RUN_MS) {
        return {
          pending: 'scheduled Metrics run ' + inspected.run.id +
            ' succeeded; awaiting its metrics branch projection commit',
        };
      }
      throw new Error('scheduled Metrics run ' + inspected.run.id +
        ' has no readable three-file metrics projection commit');
    }
    scheduledSelected = { run: inspected, projection };
    break;
  }
  if (!scheduledSelected) {
    if (scheduleInProgress) {
      return {
        pending: 'scheduled Metrics run ' + scheduleInProgress.id +
          ' is ' + scheduleInProgress.status,
      };
    }
    const failed = postTargetSchedule.find((run) =>
      run.status === 'completed' && run.conclusion !== 'success');
    if (failed) {
      throw new Error('post-target scheduled Metrics run ' + failed.id +
        ' did not succeed (' + failed.conclusion + ')');
    }
    return {
      pending: 'no real scheduled Metrics run after target ' +
        target.slice(0, 12) + ' has been observed yet',
    };
  }
  const { run: scheduled, projection: scheduledProjection } = scheduledSelected;
  const scheduledSvg = await assertPublicSvg(scheduledProjection.commit_sha,
    scheduledProjection.snapshot, 'scheduled');
  evidence.push({
    type: 'runtime',
    value: 'scheduled wake: Metrics Run ' + scheduled.run.id + '/' +
      scheduled.run.run_attempt + ' at ' + scheduled.run.created_at +
      ' head ' + scheduled.run.head_sha + '; received receipt artifact ' +
      scheduled.receipt.id + ' ' + scheduled.receipt.name + ' digest ' +
      scheduled.receipt.digest + ' expires ' + scheduled.receipt.expires_at,
  });
  evidence.push({
    type: 'runtime',
    value: projectionEvidence('scheduled', scheduledProjection),
  });
  evidence.push({
    type: 'runtime',
    value: 'public SVGs at scheduled projection ' + scheduledProjection.commit_sha +
      ' contain main ' + scheduledProjection.snapshot.commit_sha +
      ' / updated ' + scheduledProjection.snapshot.generated_at +
      ' and source links ' + JSON.stringify(scheduledSvg.themes),
  });
  evidence.push({
    type: 'runtime',
    value: scheduledGapEvidence(scheduleRuns, targetTime, now),
  });

  // 3. Public Pages rebuilt from the replay-era snapshot with source links.
  const pages = await verifyPages(target, replaySelected, replayProjection, evidence);
  if (pages.pending) return { pending: pages.pending };

  return 'Owner replay ' + replay.run.id + ' (request ' + replayRequest.id +
    '), real scheduled run ' + scheduled.run.id + ' and public Pages/SVG ' +
    'source links prove metrics branch write/readback, receipts and ' +
    'before/after freshness at target ' + target.slice(0, 12) + '.';
}

function replayDescription(request) {
  return 'workflow_dispatch ' + request.path + ', actor ' +
    request.actor?.login + ', triggering_actor ' +
    request.triggering_actor?.login + ', head ' + request.head_sha;
}

async function main() {
  const target = targetSha();
  const evidence = [];
  try {
    const result = await verify(target, evidence);
    if (result.pending) {
      process.stdout.write(JSON.stringify({
        status: 'pending', summary: result.pending, evidence,
      }) + '\n');
      return;
    }
    process.stdout.write(JSON.stringify({
      status: 'pass', summary: result, evidence,
    }) + '\n');
  } catch (error) {
    const message = String(error && error.message ? error.message : error);
    if (error && error.transient) {
      process.stdout.write(JSON.stringify({
        status: 'pending',
        summary: 'Public readback is temporarily unavailable: ' +
          message.slice(-4000),
        evidence,
      }) + '\n');
      return;
    }
    process.stdout.write(JSON.stringify({
      status: 'fail',
      summary: message.slice(-4400),
      evidence: evidence.length ? evidence : [{
        type: 'runtime',
        value: 'the exact-SHA public replay/scheduled/Pages records did not establish SC-08',
      }],
    }) + '\n');
    process.exitCode = 1;
  }
}

main().catch((error) => {
  process.stderr.write(String(error && error.stack ? error.stack : error) + '\n');
  process.exitCode = 1;
});
