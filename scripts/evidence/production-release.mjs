// A published source is separate from live Deployment Identity.
const RELEASE_WORKFLOW = '.github/workflows/release-production.yml';
const SHA = /^[0-9a-f]{40}$/;
const RELEASE_TAG = /^v[0-9]+\.[0-9]+\.[0-9]+$/;
const RELEASE_TITLE = /^chore\(release\): bump version to ([0-9]+\.[0-9]+\.[0-9]+)(?: \((#[1-9][0-9]*(?:, #[1-9][0-9]*)*)\))?$/;
const RELEASE_REF_LINE = /^\s*(?:[-*+]\s+)?(?:refs?|close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s*:?\s+(.+?)\s*$/i;

function dedupeSortedIssues(numbers) {
  return [...new Set(numbers.filter(n => Number.isSafeInteger(n) && n > 0))].sort((a, b) => a - b);
}

function sameIssueSet(left, right) {
  return left.length === right.length && left.every((n, index) => n === right[index]);
}

function escapeRegExp(value) {
  return String(value).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

export function parseReleaseTitle(title) {
  const match = RELEASE_TITLE.exec(String(title ?? '').trim());
  if (!match) return null;
  const issues = match[2]
    ? dedupeSortedIssues(match[2].split(', ').map(ref => Number(ref.slice(1))))
    : [];
  return { tag: 'v' + match[1], issues };
}

function parseReleaseRefToken(token, repository = '') {
  const trimmed = String(token ?? '').trim();
  if (!trimmed) return null;
  const bare = /^#([1-9][0-9]*)$/.exec(trimmed);
  if (bare) return Number(bare[1]);
  const repoMatch = /^([A-Za-z0-9_.-]+)\/([A-Za-z0-9_.-]+)$/.exec(String(repository ?? '').trim());
  if (!repoMatch) return null;
  const repoPattern = escapeRegExp(repoMatch[1]) + '\\/' + escapeRegExp(repoMatch[2]);
  const qualified = new RegExp('^' + repoPattern + '#([1-9][0-9]*)$', 'i').exec(trimmed);
  if (qualified) return Number(qualified[1]);
  const url = new RegExp('^https:\\/\\/github\\.com\\/' + repoPattern + '\\/issues\\/([1-9][0-9]*)$', 'i').exec(trimmed);
  if (url) return Number(url[1]);
  return null;
}

// Parse only canonical explicit Issue provenance lines from a release PR body
// (e.g. `Refs #5095`, `Refs #5095, #5096`, `Fixes #5095`). Ignores code fences,
// HTML comments, blockquotes, prose mentions, PR references, and cross-repo refs.
export function parseReleaseBodyIssues(body, repository = '') {
  const text = String(body ?? '').replace(/<!--[\s\S]*?-->/g, '');
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  const numbers = [];
  let fence = null;
  for (const rawLine of lines) {
    const fenceMatch = rawLine.match(/^\s*(`{3,}|~{3,})/);
    if (fenceMatch) {
      const marker = fenceMatch[1][0];
      if (fence === marker) fence = null;
      else if (fence == null) fence = marker;
      continue;
    }
    if (fence || /^\s*>/.test(rawLine)) continue;
    const lineMatch = RELEASE_REF_LINE.exec(rawLine);
    if (!lineMatch) continue;
    const tokens = lineMatch[1]
      .split(/(?:\s*,\s*|\s*&\s*|\s+and\s+|\s+)/i)
      .flatMap(token => /^#[1-9][0-9]*(?:\/#[1-9][0-9]*)+$/.test(token) ? token.split('/') : [token])
      .filter(Boolean);
    if (tokens.length === 0) continue;
    const parsedLine = tokens.map(token => parseReleaseRefToken(token, repository));
    if (parsedLine.some(n => n == null)) continue;
    numbers.push(...parsedLine);
  }
  return dedupeSortedIssues(numbers);
}

export function parseReleaseLink(title, body = '', repository = '') {
  const titleLink = parseReleaseTitle(title);
  if (!titleLink) return null;
  const bodyIssues = parseReleaseBodyIssues(body, repository);
  if (titleLink.issues.length > 0 && bodyIssues.length > 0 &&
      !sameIssueSet(titleLink.issues, bodyIssues)) {
    return null;
  }
  const issues = titleLink.issues.length > 0 ? titleLink.issues : bodyIssues;
  if (issues.length === 0) return null;
  return { tag: titleLink.tag, issues };
}

export async function readIssueReleaseMerge({ repository, sha, get, pulls }) {
  if (!SHA.test(sha)) return null;
  const base = '/repos/' + repository;
  const [merge, comparison, associated] = await Promise.all([
    get(base + '/git/commits/' + sha),
    get(base + '/compare/' + sha + '...main?per_page=1'),
    pulls ?? get(base + '/commits/' + sha + '/pulls?per_page=10'),
  ]);
  if (merge?.sha !== sha || merge.parents?.length !== 2 ||
      !merge.parents.every(parent => SHA.test(parent.sha)) ||
      comparison?.base_commit?.sha !== sha || comparison.merge_base_commit?.sha !== sha ||
      comparison.behind_by !== 0 || !['ahead','identical'].includes(comparison.status) ||
      !Array.isArray(associated) || associated.length >= 10) return null;
  const lines = String(merge.message ?? '').split(/\r?\n/);
  const prNumber = Number(/^Merge pull request #([1-9][0-9]*) from /.exec(lines[0])?.[1]);
  const commitTitle = parseReleaseTitle(lines[2]);
  if (!commitTitle || !Number.isSafeInteger(prNumber)) return null;
  const candidates = associated.filter(pr => pr.number === prNumber && pr.merged_at &&
    pr.merge_commit_sha === sha && pr.head?.sha === merge.parents[1].sha &&
    pr.head?.repo?.full_name === repository && pr.base?.ref === 'main' &&
    pr.base?.repo?.full_name === repository);
  if (candidates.length !== 1) return null;
  const pr = candidates[0];
  const hasPrProvenance = pr.title !== undefined || pr.body !== undefined;
  const link = hasPrProvenance
    ? parseReleaseLink(pr.title ?? lines[2], pr.body ?? '', repository)
    : parseReleaseLink(lines[2], '', repository);
  if (!link || link.tag !== commitTitle.tag) return null;
  if (commitTitle.issues.length > 0 && !sameIssueSet(commitTitle.issues, link.issues)) return null;
  return { ...link, pr_number: prNumber, merge_sha: sha, source_sha: merge.parents[1].sha };
}

// Publication is a fact about the exact source revision, independent of any
// Issue reference in the merge PR title. A lightweight release tag pointing at
// the queried commit plus the settled Release/Production attempt and its
// required jobs authenticates it. Issue linkage remains a selector concern.
export async function readReleasePublicationAtSha({ repository, sha, get }) {
  if (!SHA.test(sha)) return null;
  const base = '/repos/' + repository;
  for (let page = 1; page <= 3; page += 1) {
    const tags = await get(base + '/tags?per_page=100&page=' + page);
    if (!Array.isArray(tags) || tags.length === 0) return null;
    for (const entry of tags) {
      if (!RELEASE_TAG.test(String(entry?.name ?? '')) || entry?.commit?.sha !== sha) continue;
      const receipt = await readProductionRelease({ repository, sha, tag: entry.name, get });
      if (receipt) return receipt;
    }
    if (tags.length < 100) return null;
  }
  return null;
}

export function trustedProductionReleaseRun(run, repository, sha) {
  return run?.repository?.full_name === repository &&
    run.head_repository?.full_name === repository && run.path === RELEASE_WORKFLOW &&
    run.event === 'push' && run.head_branch === 'main' && run.head_sha === sha &&
    run.status === 'completed' && run.conclusion === 'success' &&
    Number.isSafeInteger(run.id) && run.id > 0 &&
    Number.isSafeInteger(run.run_attempt) && run.run_attempt > 0;
}

export async function readProductionRelease({ repository, sha, tag, get, source }) {
  if (!SHA.test(sha) || !RELEASE_TAG.test(tag)) return null;
  const base = '/repos/' + repository;
  const path = base + '/actions';
  // Missing tags/releases are ordinary before publication settles.
  const optional = async endpoint => {
    try { return await get(endpoint); }
    catch (error) {
      if (/\b404\b/.test(String(error?.message))) return null;
      throw error;
    }
  };
  const [ref, release, runs] = await Promise.all([
    optional(base + '/git/ref/tags/' + tag),
    optional(base + '/releases/tags/' + tag),
    source ? Promise.resolve({workflow_runs:[source]}) :
      get(path + '/workflows/release-production.yml/runs?head_sha=' + sha + '&per_page=50'),
  ]);
  if (ref?.ref !== 'refs/tags/' + tag || ref.object?.type !== 'commit' ||
      ref.object.sha !== sha || release?.tag_name !== tag ||
      release.draft !== false || release.prerelease !== false) return null;
  for (const run of runs?.workflow_runs ?? []) {
    if (!trustedProductionReleaseRun(run, repository, sha)) continue;
    const attemptPath = path + '/runs/' + run.id + '/attempts/' + run.run_attempt;
    const [attempt, inventory] = await Promise.all([
      get(attemptPath),
      get(attemptPath + '/jobs?per_page=100'),
    ]);
    if (!trustedProductionReleaseRun(attempt, repository, sha) ||
        attempt.id !== run.id || attempt.run_attempt !== run.run_attempt ||
        !Array.isArray(inventory?.jobs) || inventory.total_count !== inventory.jobs.length) continue;
    const required = ['reserve-release-source', 'promote-production', 'create-release'];
    const authenticatedJobs = inventory.jobs.filter(job => job.run_id === run.id &&
      job.run_attempt === run.run_attempt && job.head_sha === sha &&
      job.status === 'completed' && job.conclusion === 'success');
    if (!required.every(name => authenticatedJobs.filter(job => job.name === name).length === 1)) continue;
    return {
      source_sha: sha, tag, run_id: run.id, run_attempt: run.run_attempt,
      assets: (release.assets ?? []).filter(asset =>
        /^nession-plugin(?:-claude|-agy|-skills)?-[0-9]+\.[0-9]+\.[0-9]+\.zip$/.test(asset.name) &&
        /^sha256:[0-9a-f]{64}$/.test(asset.digest)).slice(0, 4).map(({name,digest}) => ({name,digest})),
      plugin_distribution: authenticatedJobs.some(job => job.name === 'distribute-agent-plugins'),
    };
  }
  return null;
}
