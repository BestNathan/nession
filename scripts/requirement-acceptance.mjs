#!/usr/bin/env node

import fs from 'node:fs';
import { validateAcceptancePlan } from './acceptance-plan.mjs';
import assert from 'node:assert/strict';

const ACCEPTED_RESULTS = new Set(['pass', 'n/a']);
const ALL_RESULTS = new Set(['pass', 'pending', 'fail', 'n/a']);
const ACCEPTANCE_STAGES = new Set(['pr', 'pre-merge', 'staging', 'post-merge']); // legacy report read only
const ACCEPTANCE_ISSUE_LABELS = new Set(['bug', 'requirement']);
const PLACEHOLDER_EVIDENCE = new Set([
  '', '-', 'none', 'n/a', 'na', 'pending', 'tbd', 'todo', 'implementation pending',
]);

// Product classification stays intact: a Bug never needs a Requirement label
// merely to participate in the same trusted SC/Acceptance pipeline.
export function isAcceptanceIssue(issue) {
  // The canonical Issue contract requires exactly one kind: Bug OR Requirement.
  // Do not reclassify a Bug by stacking the Requirement label onto it.
  const kinds = (issue?.labels ?? []).filter((label) => {
    const name = typeof label === 'string' ? label : label?.name;
    return ACCEPTANCE_ISSUE_LABELS.has(name);
  });
  return kinds.length === 1;
}

export function isOpenAcceptanceIssue(issue) {
  return isAcceptanceIssue(issue) && String(issue.state).toLowerCase() === 'open';
}

export function extractSection(body, heading) {
  const lines = String(body ?? '').replace(/\r\n?/g, '\n').split('\n');
  const wanted = heading.trim().toLowerCase();
  let start = -1;
  let level = null;
  for (let i = 0; i < lines.length; i += 1) {
    const match = lines[i].match(/^(#{2,6})\s+(.+?)\s*$/);
    if (match && match[2].trim().toLowerCase() === wanted) {
      start = i + 1;
      level = match[1].length;
      break;
    }
  }
  if (start < 0 || level == null) return null;
  let end = lines.length;
  for (let i = start; i < lines.length; i += 1) {
    const match = lines[i].match(/^(#{2,6})\s+/);
    if (match && match[1].length <= level) {
      end = i;
      break;
    }
  }
  return lines.slice(start, end).join('\n').trim();
}

function splitMarkdownRow(line) {
  const trimmed = line.trim();
  if (!trimmed.startsWith('|') || !trimmed.endsWith('|')) return null;
  const cells = [];
  let current = '';
  let escaped = false;
  for (let i = 1; i < trimmed.length - 1; i += 1) {
    const ch = trimmed[i];
    if (escaped) {
      current += ch;
      escaped = false;
    } else if (ch === '\\') {
      escaped = true;
      current += ch;
    } else if (ch === '|') {
      cells.push(current.trim().replace(/\\\|/g, '|'));
      current = '';
    } else {
      current += ch;
    }
  }
  cells.push(current.trim().replace(/\\\|/g, '|'));
  return cells;
}

export function parseSuccessCriteria(section) {
  const errors = [];
  const criteria = new Map();
  if (section == null) {
    return { criteria, errors: ['missing Success Criteria section'] };
  }

  const checkboxLines = section.split('\n').filter((line) => /^\s*-\s+\[[ xX]\]\s+/.test(line));
  for (const line of checkboxLines) {
    const match = line.match(/^\s*-\s+\[([ xX])\]\s+(SC-\d{2,})\b\s*(.*)$/i);
    if (!match) {
      errors.push(`criterion is missing a stable SC-xx id: ${line.trim()}`);
      continue;
    }
    const id = match[2].toUpperCase();
    if (criteria.has(id)) {
      errors.push(`duplicate Success Criterion id ${id}`);
      continue;
    }
    criteria.set(id, {
      id,
      checked: match[1].toLowerCase() === 'x',
      text: match[3].trim(),
    });
  }

  if (criteria.size === 0) {
    errors.push('`## Success Criteria` must contain at least one `- [ ] SC-xx ...` criterion');
  }
  return { criteria, errors };
}

export function parseAcceptanceReport(section) {
  const errors = [];
  const rows = new Map();
  if (section == null) {
    return { rows, errors: ['missing Acceptance Report section'] };
  }

  const tableLines = section.split('\n').map(splitMarkdownRow).filter(Boolean);
  let headerIndex = -1;
  let staged = false;
  for (let i = 0; i < tableLines.length; i += 1) {
    const cells = tableLines[i].map((cell) => cell.toLowerCase());
    if (cells[0] === 'criterion' && cells[1] === 'stage' && cells[2] === 'result' && cells[3] === 'evidence') {
      headerIndex = i;
      staged = true;
      break;
    }
    if (cells[0] === 'criterion' && cells[1] === 'result' && cells[2] === 'evidence') {
      headerIndex = i;
      break;
    }
  }
  if (headerIndex < 0) {
    errors.push('Acceptance Report must contain a `| Criterion | Stage | Result | Evidence |` table (legacy three-column reports remain supported)');
    return { rows, errors };
  }

  for (let i = headerIndex + 1; i < tableLines.length; i += 1) {
    const cells = tableLines[i];
    if (cells.length < (staged ? 4 : 3)) continue;
    if (cells.every((cell) => /^:?-{3,}:?$/.test(cell))) continue;
    const id = cells[0].trim().toUpperCase();
    if (!/^SC-\d{2,}$/.test(id)) continue;
    if (rows.has(id)) {
      errors.push(`duplicate Acceptance Report row for ${id}`);
      continue;
    }

    const stage = staged ? cells[1].trim().toLowerCase() : 'staging';
    const result = (staged ? cells[2] : cells[1]).trim();
    const evidence = cells.slice(staged ? 3 : 2).join(' | ').trim();
    rows.set(id, { id, stage, explicitStage: staged, result, evidence });
  }
  return { rows, errors };
}

export function validateRequirementBody(body, { mode = 'closure', targetBranch = null } = {}) {
  if (!new Set(['pr', 'pre-merge', 'merge', 'closure']).has(mode)) {
    throw new Error(`unsupported acceptance validation mode: ${mode}`);
  }

  const success = parseSuccessCriteria(extractSection(body, 'Success Criteria'));
  const report = parseAcceptanceReport(extractSection(body, 'Acceptance Report'));
  const plan = validateAcceptancePlan(body, success.criteria.keys(), report.rows);
  const errors = [...success.errors, ...report.errors, ...plan.errors];
  let deferredPostMergeCount = 0;
  let deferredStagingCount = 0;
  let releaseQualificationCount = 0;

  for (const criterion of success.criteria.values()) {
    const row = report.rows.get(criterion.id);
    if (!row) {
      errors.push(`${criterion.id} has no Acceptance Report row`);
      continue;
    }

    if (!ACCEPTANCE_STAGES.has(row.stage)) {
      errors.push(`${criterion.id} has unsupported acceptance stage \`${row.stage || '(empty)'}\``);
    }

    const normalizedResult = row.result.trim().toLowerCase();
    if (!ALL_RESULTS.has(normalizedResult)) {
      errors.push(`${criterion.id} has unsupported result \`${row.result || '(empty)'}\``);
      continue;
    }

    if (['pr', 'pre-merge'].includes(mode) && !['pr', 'pre-merge'].includes(row.stage)) {
      continue;
    }

    const deferredPostMerge =
      mode === 'merge'
      && row.stage === 'post-merge'
      && normalizedResult === 'pending';

    const planEntry = plan.plan?.get(criterion.id);
    // Deferral is allowed only on the staging PR whose merge creates
    // the target SHA, not on a main PR or on Issue closure.
    const deferredStaging = mode === 'merge'
      && targetBranch === 'staging'
      && row.stage === 'staging'
      && planEntry?.when === 'merged'
      && planEntry.branch === 'staging'
      && normalizedResult === 'pending';

    if (deferredPostMerge || deferredStaging) {
      if (deferredPostMerge) deferredPostMergeCount += 1;
      else deferredStagingCount += 1;
      if (criterion.checked) {
        errors.push(`${criterion.id} is checked but deferred merged-stage acceptance is still Pending`);
      }
      if (PLACEHOLDER_EVIDENCE.has(row.evidence.trim().toLowerCase())) {
        errors.push(`${criterion.id} ${deferredPostMerge ? 'post-merge' : 'staging merged-SHA'} Pending must describe the blocking merge/deployment/observation condition and planned verification`);
      }
      continue;
    }

    // All declared SCs are mandatory at Issue closure, regardless of when
    // their plan permits proof. A merged-main/deployed Pending SC is an
    // acceptance obligation, not permission to close the Issue.
    // This counter is retained for legacy diagnostics; it grants no exemption.
    if (mode === 'closure' && row.stage === 'post-merge') {
      releaseQualificationCount += 1;
    }

    if (!criterion.checked) {
      errors.push(`${criterion.id} is not checked`);
    }
    if (!ACCEPTED_RESULTS.has(normalizedResult)) {
      const expectation = mode === 'merge'
        ? 'expected Pass or N/A before merge unless this is an explicit post-merge Pending criterion'
        : ['pr', 'pre-merge'].includes(mode)
          ? 'expected Pass or N/A before the PR acceptance gate'
          : 'expected Pass or N/A before closure';
      errors.push(`${criterion.id} result is ${row.result}; ${expectation}`);
    }
    if (PLACEHOLDER_EVIDENCE.has(row.evidence.trim().toLowerCase())) {
      errors.push(`${criterion.id} must include concrete acceptance evidence`);
    }
  }

  for (const row of report.rows.values()) {
    if (!success.criteria.has(row.id)) {
      errors.push(`Acceptance Report contains unknown criterion ${row.id}`);
    }
  }

  return {
    ok: errors.length === 0,
    errors,
    criteriaCount: success.criteria.size,
    deferredPostMergeCount,
    deferredStagingCount,
    releaseQualificationCount,
  };
}

function formatErrors(issueNumber, errors, context = 'acceptance') {
  const label =
    context === 'merge'
      ? 'is not merge-ready'
      : ['pr', 'pre-merge'].includes(context)
        ? 'has incomplete PR acceptance'
        : 'acceptance is incomplete';
  return [
    `Requirement #${issueNumber} ${label}:`,
    ...errors.map((error) => `- ${error}`),
  ].join('\n');
}

async function githubRequest(path, { token, method = 'GET', body } = {}) {
  if (!token) throw new Error('GITHUB_TOKEN/GH_TOKEN is required');
  const response = await fetch(`https://api.github.com${path}`, {
    method,
    headers: {
      Accept: 'application/vnd.github+json',
      Authorization: `Bearer ${token}`,
      'X-GitHub-Api-Version': '2022-11-28',
      'User-Agent': 'nession-requirement-acceptance',
      ...(body ? { 'Content-Type': 'application/json' } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  if (!response.ok) {
    const text = await response.text();
    throw new Error(`GitHub API ${method} ${path} failed: ${response.status} ${text}`);
  }
  if (response.status === 204) return null;
  return response.json();
}

async function graphql(query, variables, token) {
  const payload = await githubRequest('/graphql', { token, method: 'POST', body: { query, variables } });
  if (payload.errors?.length) {
    throw new Error(`GitHub GraphQL failed: ${payload.errors.map((e) => e.message).join('; ')}`);
  }
  return payload.data;
}

export function parseClosingIssueNumbers(body, owner, name) {
  const text = String(body ?? '').replace(/<!--[^]*?-->/g, '');
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  const numbers = new Set();
  let fence = null;
  const escapedOwner = owner.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const escapedName = name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const reference = `(?:#(\\d+)|${escapedOwner}\\/${escapedName}#(\\d+)|https:\\/\\/github\\.com\\/${escapedOwner}\\/${escapedName}\\/issues\\/(\\d+))`;
  const closing = new RegExp(`\\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\\s+${reference}\\b`, 'gi');

  for (const rawLine of lines) {
    const fenceMatch = rawLine.match(/^\s*(`{3,}|~{3,})/);
    if (fenceMatch) {
      const marker = fenceMatch[1][0];
      if (fence === marker) fence = null;
      else if (fence == null) fence = marker;
      continue;
    }
    if (fence || /^\s*>/.test(rawLine)) continue;
    const line = rawLine.replace(/`[^`]*`/g, '');
    for (const match of line.matchAll(closing)) {
      const value = match[1] ?? match[2] ?? match[3];
      if (value) numbers.add(Number(value));
    }
  }
  return [...numbers];
}

function issueReferencePattern(owner, name) {
  const escapedOwner = owner.replace(/[.*+?^$(){}|[\]\\]/g, '\\$&');
  const escapedName = name.replace(/[.*+?^$(){}|[\]\\]/g, '\\$&');
  // Match complete local references, including slash-separated bare lists.
  const end = '(?![\\w/-]|\\.[\\w])';
  const bare = '(?<![\\w./#-])(#\\d+(?:/#\\d+)*)' + end;
  const qualified = '(?<![\\w./-])' + escapedOwner + '\\/' + escapedName + '#(\\d+)' + end;
  const url = '(?<![\\w./-])https:\\/\\/github\\.com\\/' + escapedOwner + '\\/' + escapedName +
    '\\/issues\\/(\\d+)' + end;
  return '(?:' + bare + '|' + qualified + '|' + url + ')';
}

function collectIssueReferences(text, owner, name) {
  const numbers = new Set();
  const reference = new RegExp(issueReferencePattern(owner, name), 'gi');
  const source = String(text ?? '');
  for (const match of source.matchAll(reference)) {
    // A source PR may mention another pull request in its explanation.
    // GitHub exposes PRs via the Issues API, but they are not Acceptance Issues.
    // Only explicit Issue associations may create release obligations.
    const preceding = source.slice(0, match.index);
    if (/\b(?:PRs?|pull[\s-]+requests?)\s*:?\s*$/i.test(preceding)) continue;
    const values = match[1] ? match[1].split('/').map(value => value.slice(1)) : [match[2] ?? match[3]];
    for (const value of values) numbers.add(Number(value));
  }
  return numbers;
}

function parseAssociatedIssueNumbers(body, owner, name) {
  const text = String(body ?? '').replace(/<!--[^]*?-->/g, '');
  const lines = text.replace(/\r\n?/g, '\n').split('\n');
  const numbers = new Set();
  let fence = null;

  // Explicit implementation/association language seen in historical PRs.
  // Dependency-only language (Depends on / Blocked by) is intentionally excluded:
  // a dependency is not evidence that this PR implements that requirement.
  const actionAssociation = /\b(?:implement(?:s|ed|ing)?|address(?:es|ed|ing)?)\b/i;
  const leadingAssociation = /^\s*(?:[-*+]\s+)?(?:\x60+\s*)?(?:refs?|references?|related\s+to|relates\s+to|part\s+of|follow[- ]up\s+(?:to|from)|issues?)\b\s*:?[^\S\r\n]*/i;

  for (const rawLine of lines) {
    const fenceMatch = rawLine.match(/^\s*(\x60{3,}|~{3,})/);
    if (fenceMatch) {
      const marker = fenceMatch[1][0];
      if (fence === marker) fence = null;
      else if (fence == null) fence = marker;
      continue;
    }
    if (fence || /^\s*>/.test(rawLine)) continue;

    const leading = rawLine.match(leadingAssociation);
    const action = rawLine.match(actionAssociation);
    const associationStart = leading
      ? (leading.index ?? 0) + leading[0].length
      : action
        ? (action.index ?? 0) + action[0].length
        : -1;
    if (associationStart < 0) continue;

    // An em dash starts a descriptive/explanatory clause, not another Issue
    // association. E.g. "Addresses #3624 — ... PR #3627 ... publisher #3632".
    // Keep genuine comma/slash-separated Issue lists before that boundary.
    const association = rawLine.slice(associationStart).split(/\s+[—–]\s+/)[0];
    for (const number of collectIssueReferences(association, owner, name)) {
      numbers.add(number);
    }
  }
  return [...numbers];
}

function parseTitleIssueNumbers(title, owner, name) {
  const numbers = new Set();
  const text = String(title ?? '');

  // Historical PR titles commonly carry their issue as "(#123)" or
  // "(#123 SC-04)"; treat those as explicit implementation associations.
  for (const match of text.matchAll(/\(([^)]*#\d+[^)]*)\)/g)) {
    for (const number of collectIssueReferences(match[1], owner, name)) numbers.add(number);
  }

  // Also honor explicit action/association language in a title, e.g. "close #1455".
  for (const number of parseClosingIssueNumbers(text, owner, name)) numbers.add(number);
  for (const number of parseAssociatedIssueNumbers(text, owner, name)) numbers.add(number);

  return [...numbers];
}

export function parsePreMergeIssueNumbers(body, owner, name, title = '') {
  const numbers = new Set(parseClosingIssueNumbers(body, owner, name));
  for (const number of parseAssociatedIssueNumbers(body, owner, name)) numbers.add(number);
  for (const number of parseTitleIssueNumbers(title, owner, name)) numbers.add(number);
  return [...numbers].sort((a, b) => a - b);
}

async function closingRequirementIssues({ owner, name, body, token }) {
  const issues = [];
  const numbers = parseClosingIssueNumbers(body, owner, name);
  for (const number of numbers) {
    const issue = await githubRequest(`/repos/${owner}/${name}/issues/${number}`, { token });
    if (isAcceptanceIssue(issue)) issues.push(issue);
  }
  return issues;
}
async function preMergeRequirementIssues({ owner, name, title = '', body, token }) {
  const issues = [];
  const numbers = parsePreMergeIssueNumbers(body, owner, name, title);
  for (const number of numbers) {
    const issue = await githubRequest(`/repos/${owner}/${name}/issues/${number}`, { token });
    if (isOpenAcceptanceIssue(issue)) issues.push(issue);
  }
  return issues;
}

/**
 * The Requirements one merged ref owns.
 *
 * GitHub's commit→pulls association returns every PR whose branch contains the
 * commit, including open PRs based on a newer tip and later merges that carry
 * it. Only the PR that merged **as this exact commit** settles what the ref
 * introduced; letting the others contribute Issue links makes an unrelated
 * in-flight PR add or block obligations on a historical merged SHA.
 */
export function issuesFromAssociatedPulls(pulls, targetSha, owner, name) {
  const target = String(targetSha ?? '').toLowerCase();
  const numbers = new Set();
  for (const pr of pulls ?? []) {
    if (!pr?.merged_at) continue;
    if (String(pr.merge_commit_sha ?? '').toLowerCase() !== target) continue;
    for (const number of parsePreMergeIssueNumbers(pr.body, owner, name, pr.title)) {
      numbers.add(number);
    }
  }
  return [...numbers].sort((a, b) => a - b);
}

// A merge event can race GitHub's automatic Issue closure. The close guard
// reopens an incomplete Issue asynchronously, but the merged-SHA planner may
// observe its briefly closed snapshot first. Such a source-bound obligation
// must remain discoverable, without treating completed or not_planned Issues
// as eligible work.
export function isMergedRefAcceptanceCandidate(issue) {
  if (!isAcceptanceIssue(issue) || issue.state_reason === 'not_planned') return false;
  if (isOpenAcceptanceIssue(issue)) return true;
  return String(issue.state).toLowerCase() === 'closed' &&
    completedIssueAcceptanceDecision(issue).kind === 'reopen';
}

async function requirementIssuesForRef({ owner, name, sha, token }) {
  const targetSha = String(sha ?? '').trim();
  if (!/^[0-9a-f]{40}$/i.test(targetSha)) {
    throw new Error('exact 40-character target SHA is required');
  }
  const pulls = await githubRequest(
    `/repos/${owner}/${name}/commits/${targetSha}/pulls?per_page=100`,
    { token },
  );
  const numbers = issuesFromAssociatedPulls(pulls, targetSha, owner, name);

  const issues = [];
  for (const number of numbers) {
    const issue = await githubRequest(`/repos/${owner}/${name}/issues/${number}`, { token });
    if (isMergedRefAcceptanceCandidate(issue)) {
      issues.push(issue);
    }
  }
  return issues;
}

async function discoverRefRequirements(shaArg) {
  const [owner, name] = process.env.GITHUB_REPOSITORY.split('/');
  if (!owner || !name) throw new Error('GITHUB_REPOSITORY is required');
  const token = process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN;
  const requirements = await requirementIssuesForRef({
    owner,
    name,
    sha: shaArg,
    token,
  });
  process.stdout.write(
    JSON.stringify(requirements.map((issue) => String(issue.number))) + '\n',
  );
}

async function discoverPreMergeRequirements() {
  const event = JSON.parse(fs.readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'));
  const [owner, name] = process.env.GITHUB_REPOSITORY.split('/');
  const pr = event.pull_request;
  if (!owner || !name || !pr) throw new Error('pull_request event context is required');
  const token = process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN;
  const requirements = await preMergeRequirementIssues({ owner, name, title: pr.title, body: pr.body, token });
  process.stdout.write(JSON.stringify(requirements.map((issue) => String(issue.number)).sort((a, b) => Number(a) - Number(b))) + '\n');
}

// Gate failure must block merge without taking ownership of the PR lifecycle.
// Keeping a PR open permits the author to push a fix and rerun the required check.
function enforcePrAcceptance({ mode, number, failures }) {
  if (!failures.length) return;
  const label = ['pr', 'pre-merge'].includes(mode)
    ? 'PR requirement acceptance gate failed'
    : 'Requirement acceptance gate failed';
  throw new Error(`${label} for PR #${number} (PR remains open; merge blocked):\n\n${failures.join('\n\n')}`);
}

async function runPrGate({ mode = 'merge', discovery = 'closing' } = {}) {
  const event = JSON.parse(fs.readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'));
  const [owner, name] = process.env.GITHUB_REPOSITORY.split('/');
  const pr = event.pull_request;
  const number = pr?.number ?? event.number;
  if (!owner || !name || !number || !pr) throw new Error('pull_request event context is required');
  const token = process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN;
  const requirements = ['pr', 'pre-merge'].includes(discovery)
    ? await preMergeRequirementIssues({ owner, name, title: pr.title, body: pr.body, token })
    : await closingRequirementIssues({ owner, name, body: pr.body, token });
  const failures = [];
  for (const issue of requirements) {
    const result = validateRequirementBody(issue.body, { mode, targetBranch: pr.base?.ref });
    if (!result.ok) failures.push(formatErrors(issue.number, result.errors, mode));
    else if (mode === 'merge' && (result.deferredPostMergeCount + result.deferredStagingCount > 0)) {
      console.log(`Requirement #${issue.number}: merge-ready with ${result.deferredStagingCount} staging-SHA and ${result.deferredPostMergeCount} post-merge deferred criterion/criteria.`);
    } else {
      console.log(
        ['pr', 'pre-merge'].includes(mode)
          ? `Requirement #${issue.number}: PR criteria accepted.`
          : `Requirement #${issue.number}: ${result.criteriaCount} criteria accepted before merge.`,
      );
    }
  }
  enforcePrAcceptance({ mode, number, failures });
  console.log(
    ['pr', 'pre-merge'].includes(mode)
      ? `PR requirement acceptance gate passed for PR #${number} (${requirements.length} requirement issue(s)).`
      : `Requirement acceptance gate passed for PR #${number} (${requirements.length} requirement issue(s)).`,
  );
}
// Shared by the real closure handler and regression fixtures; this is a
// decision only, not permission to update Issues. The trusted close guard
// remains the sole mutator and preserves the not_planned exemption.
export function completedIssueAcceptanceDecision(issue) {
  if (!isAcceptanceIssue(issue)) return { kind: 'ignore' };
  if (issue.state_reason === 'not_planned') return { kind: 'not-planned' };
  const result = validateRequirementBody(issue.body, { mode: 'closure' });
  if (result.ok) return { kind: 'accepted', result };
  const mergeReadiness = validateRequirementBody(issue.body, { mode: 'merge' });
  return {
    kind: 'reopen', result, mergeReadiness,
    deferredOnly: mergeReadiness.ok && mergeReadiness.deferredPostMergeCount > 0,
  };
}

async function runIssueCloseGuard() {
  const event = JSON.parse(fs.readFileSync(process.env.GITHUB_EVENT_PATH, 'utf8'));
  const hinted = event.issue;
  if (!hinted) throw new Error('issues event context is required');
  // Native GitHub closing keywords may bypass our deterministic lifecycle
  // writer. Always evaluate the LIVE Issue, not a stale event body.
  const [owner,name] = process.env.GITHUB_REPOSITORY.split('/');
  const token = process.env.GITHUB_TOKEN ?? process.env.GH_TOKEN;
  const issue = await githubRequest(`/repos/${owner}/${name}/issues/${hinted.number}`,
    {token});
  if(issue?.state !== 'closed'){
    console.log('Issue was already reopened; stale close-guard event ignored');
    return;
  }
  const decision = completedIssueAcceptanceDecision(issue);
  if (decision.kind === 'ignore') {
    console.log(`Issue #${issue.number} has no bug or requirement label; nothing to guard.`);
    return;
  }
  if (decision.kind === 'not-planned') {
    console.log(`Issue #${issue.number} closed as not_planned; acceptance is not required.`);
    return;
  }
  // A syntactically valid Acceptance Report is NOT sufficient for a
  // native GitHub close. Reuse canonical lifecycle/Quality owner, including
  // exact PR source HEAD, Run/Attempt/Job/Step and merged relation.
  let nativeSource = null;
  if (decision.kind === 'accepted') {
    const {assessNativeCompletedIssueSource} = await import('./issue-lifecycle-reconcile.mjs');
    nativeSource = await assessNativeCompletedIssueSource(
      process.env.GITHUB_REPOSITORY,issue.number,token);
    if (nativeSource.qualified) {
      console.log(`Issue #${issue.number}: acceptance and exact-source Quality verified; closure stands.`);
      return;
    }
  }
  const { result, mergeReadiness, deferredOnly } = decision.kind === 'accepted'
    ? {result:{...decision.result,errors:[
        'native GitHub completion lacks qualified source: '+nativeSource.reason]},
      mergeReadiness:{...decision.result,deferredPostMergeCount:0},
      deferredOnly:false}
    : decision;
  const diagnostic = formatErrors(issue.number, result.errors);
  await githubRequest(`/repos/${owner}/${name}/issues/${issue.number}`, {
    token,
    method: 'PATCH',
    body: { state: 'open' },
  });
  await githubRequest(`/repos/${owner}/${name}/issues/${issue.number}/comments`, {
    token,
    method: 'POST',
    body: {
      body: deferredOnly
        ? `<!-- requirement-acceptance-guard -->\n## Post-merge acceptance pending\n\nThis requirement was reopened intentionally: the release was merge-ready, but ${mergeReadiness.deferredPostMergeCount} Success Criterion/Criteria are explicitly staged as **post-merge** and still Pending. Merge/release is not considered a failed acceptance; the requirement remains open until those criteria can run and are accepted.\n\n${diagnostic}\n\nRun the post-merge verification described in each pending row, record concrete evidence, check the accepted criteria, then close the requirement.`
        : `<!-- requirement-acceptance-guard -->\n## Requirement acceptance guard\n\nThis requirement was reopened because completed requirements must pass every Success Criterion AND independently qualified exact-source Quality and merged implementation provenance before closure.\n\n${diagnostic}\n\nUpdate the Acceptance Report with concrete evidence, check the accepted criteria, then close it again. Use **Close as not planned** only when the requirement is intentionally cancelled rather than completed.`,
    },
  });
  console.log(
    deferredOnly
      ? `Requirement #${issue.number} reopened for deferred post-merge acceptance.`
      : `Requirement #${issue.number} reopened because acceptance is incomplete.`,
  );
}

function validBody() {
  return `### Success Criteria\n\n- [x] SC-01 works\n- [x] SC-02 behaves\n\n## Acceptance Report\n\n| Criterion | Stage | Result | Evidence |\n|---|---|---|---|\n| SC-01 | pre-merge | Pass | unit test: scripts/foo.test |\n| SC-02 | staging | N/A | superseded by #88 after requirement amendment |`;
}

function validLegacyBody() {
  return `### Success Criteria\n\n- [x] SC-01 works\n\n## Acceptance Report\n\n| Criterion | Result | Evidence |\n|---|---|---|\n| SC-01 | Pass | legacy accepted evidence |`;
}

function postMergePendingBody(evidence = 'requires production deployment; verify release smoke test after deploy') {
  return `### Success Criteria\n\n- [x] SC-01 works before merge\n- [ ] SC-02 works after merge\n\n## Acceptance Report\n\n| Criterion | Stage | Result | Evidence |\n|---|---|---|---|\n| SC-01 | staging | Pass | staging smoke test passed |\n| SC-02 | post-merge | Pending | ${evidence} |`;
}

// A deployed criterion derives the post-merge compatibility stage, but its
// Pending report still blocks Issue completion until deployment proof exists.
function deployedPendingBody() {
  return `### Success Criteria

- [x] SC-01 works before merge
- [ ] SC-02 works in production

## Acceptance Plan

\`\`\`yaml
acceptance:
  SC-01:
    when: pr
    method: agent
  SC-02:
    when: deployed
    environment: production
    method: case
\`\`\`

## Acceptance Report

| Criterion | Stage | Result | Evidence |
|---|---|---|---|
| SC-01 | pre-merge | Pass | unit test: scripts/foo.test |
| SC-02 | post-merge | Pending | requires production deployment; verify release smoke after rollout |`;
}

function runSelfTest() {
  const labelFixtures = [
    [{ labels: ['bug'], state: 'open' }, true, true],
    [{ labels: [{ name: 'bug' }, { name: 'ci' }], state: 'open' }, true, true],
    [{ labels: ['requirement'], state: 'open' }, true, true],
    [{ labels: [{ name: 'requirement' }], state: 'closed' }, true, false],
    [{ labels: ['bug'], state: 'closed' }, true, false],
    [{ labels: ['bug', 'requirement'], state: 'open' }, false, false],
    [{ labels: ['ci', 'test'], state: 'open' }, false, false],
    [{ labels: [], state: 'open' }, false, false],
    [{ state: 'open' }, false, false],
  ];
  for (const [issue, accepted, discoverable] of labelFixtures) {
    assert.equal(isAcceptanceIssue(issue), accepted);
    assert.equal(isOpenAcceptanceIssue(issue), discoverable);
  }
  // Bug and Requirement follow the identical close/reopen decision,
  // including the not_planned exemption and rejection of ambiguous kinds.
  for (const label of ['bug', 'requirement']) {
    const base={number:42,labels:[{name:label}],state:'closed',body:validBody()};
    assert.equal(completedIssueAcceptanceDecision(base).kind,'accepted');
    // Post-merge SCs remain mandatory even when their execution is deferred
    // until the exact main/deployment source is available.
    assert.equal(completedIssueAcceptanceDecision({...base,body:postMergePendingBody()}).kind,'reopen');
    assert.equal(completedIssueAcceptanceDecision({...base,body:postMergePendingBody()}).result.releaseQualificationCount,1);
    assert.equal(completedIssueAcceptanceDecision({...base,body:validBody().replace('- [x] SC-01','- [ ] SC-01')}).kind,'reopen');
    assert.equal(completedIssueAcceptanceDecision({...base,state_reason:'not_planned',body:'invalid'}).kind,'not-planned');
  }
  for (const labels of [[],[{name:'ci'}],[{name:'bug'},{name:'requirement'}]]) {
    assert.equal(completedIssueAcceptanceDecision({number:42,labels,body:'invalid'}).kind,'ignore');
  }
  const cases = [
    ['valid accepted requirement', validBody(), 'closure', true, null],
    ['pre-merge ignores later-stage pending criteria', validBody()
      .replace('- [x] SC-02 behaves', '- [ ] SC-02 behaves')
      .replace('| SC-02 | staging | N/A | superseded by #88 after requirement amendment |', '| SC-02 | staging | Pending | verify after staging deployment |'), 'pre-merge', true, null],
    ['pre-merge still requires pre-merge criteria', validBody()
      .replace('- [x] SC-01 works', '- [ ] SC-01 works')
      .replace('| SC-01 | pre-merge | Pass | unit test: scripts/foo.test |', '| SC-01 | pre-merge | Pending | implementation not yet verified |'), 'pre-merge', false, 'SC-01 is not checked'],
    ['h2 success criteria remains supported', validBody().replace('### Success Criteria', '## Success Criteria'), 'closure', true, null],
    ['legacy three-column report remains supported', validLegacyBody(), 'closure', true, null],
    ['missing success criteria', '## Acceptance Report\n\n| Criterion | Stage | Result | Evidence |\n|---|---|---|---|', 'closure', false, 'missing Success Criteria section'],
    ['criterion without id', '## Success Criteria\n\n- [x] works\n\n## Acceptance Report\n\n| Criterion | Stage | Result | Evidence |\n|---|---|---|---|', 'closure', false, 'missing a stable SC-xx id'],
    ['unchecked criterion', validBody().replace('- [x] SC-01', '- [ ] SC-01'), 'closure', false, 'SC-01 is not checked'],
    ['missing report row', validBody().replace('| SC-02 | staging | N/A | superseded by #88 after requirement amendment |', ''), 'closure', false, 'SC-02 has no Acceptance Report row'],
    ['staging pending blocks merge', validBody().replace('| SC-01 | pre-merge | Pass | unit test: scripts/foo.test |', '| SC-01 | staging | Pending | staging verification |'), 'merge', false, 'SC-01 result is Pending'],
    ['post-merge pending is merge-ready', postMergePendingBody(), 'merge', true, null],
    ['post-merge pending blocks closure', postMergePendingBody(), 'closure', false, 'SC-02 is not checked'],
    ['post-merge pending without evidence blocks closure', postMergePendingBody('pending'), 'closure', false, 'SC-02 must include concrete acceptance evidence'],
    ['deployed pending blocks closure', deployedPendingBody(), 'closure', false, 'SC-02 is not checked'],
    ['observed post-merge failure blocks closure', postMergePendingBody().replace('| SC-02 | post-merge | Pending |', '| SC-02 | post-merge | Fail |'), 'closure', false, 'SC-02 result is Fail'],
    ['checked post-merge pending is invalid at closure', postMergePendingBody().replace('- [ ] SC-02', '- [x] SC-02'), 'closure', false, 'SC-02 result is Pending'],
    ['post-merge Pass with checked SC permits closure', postMergePendingBody()
      .replace('- [ ] SC-02', '- [x] SC-02')
      .replace('| SC-02 | post-merge | Pending |', '| SC-02 | post-merge | Pass |'), 'closure', true, null],
    ['deployed Pass with checked SC permits closure', deployedPendingBody()
      .replace('- [ ] SC-02', '- [x] SC-02')
      .replace('| SC-02 | post-merge | Pending |', '| SC-02 | post-merge | Pass |'), 'closure', true, null],
    ['post-merge pending needs actionable evidence', postMergePendingBody('implementation pending'), 'merge', false, 'post-merge Pending must describe'],
    ['post-merge fail blocks merge', postMergePendingBody().replace('| SC-02 | post-merge | Pending |', '| SC-02 | post-merge | Fail |'), 'merge', false, 'SC-02 result is Fail'],
    ['checked post-merge pending is invalid', postMergePendingBody().replace('- [ ] SC-02', '- [x] SC-02'), 'merge', false, 'checked but deferred merged-stage acceptance is still Pending'],
    ['invalid stage fails', validBody().replace('| SC-01 | pre-merge | Pass |', '| SC-01 | production | Pass |'), 'closure', false, 'unsupported acceptance stage'],
    ['missing evidence', validBody().replace('| SC-01 | pre-merge | Pass | unit test: scripts/foo.test |', '| SC-01 | pre-merge | Pass | - |'), 'closure', false, 'SC-01 must include concrete acceptance evidence'],
    ['unknown report criterion', `${validBody()}\n| SC-99 | staging | Pass | ghost |`, 'closure', false, 'unknown criterion SC-99'],
    ['duplicate success id', validBody().replace('- [x] SC-02 behaves', '- [x] SC-01 duplicate'), 'closure', false, 'duplicate Success Criterion id SC-01'],
    ['duplicate report id', validBody().replace('| SC-02 | staging | N/A | superseded by #88 after requirement amendment |', '| SC-01 | staging | Pass | second |'), 'closure', false, 'duplicate Acceptance Report row for SC-01'],
  ];

  for (const [name, body, mode, expectedOk, expectedError] of cases) {
    const result = validateRequirementBody(body, { mode });
    assert.equal(result.ok, expectedOk, `${name}: expected ok=${expectedOk}, got ${JSON.stringify(result)}`);
    if (expectedError) {
      assert.ok(result.errors.some((error) => error.includes(expectedError)), `${name}: missing ${expectedError}; got ${result.errors.join('; ')}`);
    }
  }

  // Original #3491 failure: an unchecked merged/main SC must be merge-ready
  // (the merge creates its SHA) but must never authorize Issue closure.
  const mergedMainPending = [
    '## Success Criteria', '- [x] SC-01 source protocol verified',
    '- [ ] SC-02 source-bound main Store/Publisher behavior',
    '', '## Acceptance Plan', '```yaml', 'acceptance:',
    '  SC-01:', '    when: pr', '    method: agent',
    '  SC-02:', '    when: merged', '    branch: main', '    method: agent',
    '```', '', '## Acceptance Report', '| Criterion | Result | Evidence |',
    '|---|---|---|', '| SC-01 | Pass | verified exact PR SHA |',
    '| SC-02 | Pending | await merged main SHA Store readback and Publisher |',
  ].join('\n');
  assert.equal(validateRequirementBody(mergedMainPending,
    { mode: 'merge', targetBranch: 'main' }).ok, true);
  assert.equal(validateRequirementBody(mergedMainPending, { mode: 'closure' }).ok, false);
  assert.equal(completedIssueAcceptanceDecision({
    number: 3491, labels: [{ name: 'bug' }], state: 'closed',
    body: mergedMainPending,
  }).kind, 'reopen');

  // Live merge race: GitHub may close a referenced Issue for seconds before
  // the close guard reopens it. Merged-SHA selection must not lose Pending SCs.
  const mergedMainClosed = { number: 3491, state: 'closed',
    state_reason: 'completed', labels: [{ name: 'bug' }], body: mergedMainPending };
  assert.equal(isMergedRefAcceptanceCandidate(mergedMainClosed), true);
  assert.equal(isMergedRefAcceptanceCandidate({ ...mergedMainClosed, state: 'open' }), true);
  assert.equal(isMergedRefAcceptanceCandidate({ ...mergedMainClosed,
    state_reason: 'not_planned' }), false);
  assert.equal(isMergedRefAcceptanceCandidate({ ...mergedMainClosed,
    body: mergedMainPending.replace('- [ ] SC-02', '- [x] SC-02')
      .replace('| SC-02 | Pending |', '| SC-02 | Pass |') }), false);
  assert.equal(isMergedRefAcceptanceCandidate({ ...mergedMainClosed,
    labels: [{ name: 'ci' }] }), false);

  // Staging-target PR may defer only explicitly declared merged-staging
  // proof. Main promotion and Issue closure must still reject Pending.
  const stagingDeferred = validBody()
    .replace('- [x] SC-02 behaves', '- [ ] SC-02 behaves')
    .replace('| SC-02 | staging | N/A | superseded by #88 after requirement amendment |',
      '| SC-02 | staging | Pending | requires exact staging merge SHA then source Case |')
    .replace('## Acceptance Report',
      '## Acceptance Plan\n\n```yaml\nacceptance:\n' +
      '  SC-01:\n    when: pr\n    method: agent\n' +
      '  SC-02:\n    when: merged\n    branch: staging\n    method: case\n' +
      '```\n\n## Acceptance Report');
  // Canonical authoring format: when/method live in the Plan only, while
  // the Acceptance Report is a three-column result/evidence projection.
  const canonicalReport = stagingDeferred
    .replace('| Criterion | Stage | Result | Evidence |', '| Criterion | Result | Evidence |')
    .replace('|---|---|---|---|', '|---|---|---|')
    .replace('| SC-01 | pre-merge | Pass |', '| SC-01 | Pass |')
    .replace('| SC-02 | staging | Pending |', '| SC-02 | Pending |');
  assert.deepEqual(
    [...parseAcceptanceReport(extractSection(canonicalReport, 'Acceptance Report')).rows.values()]
      .map((x) => x.explicitStage), [false, false]);
  assert.equal(validateRequirementBody(canonicalReport, { mode: 'merge', targetBranch: 'staging' }).ok, true);
  assert.equal(validateRequirementBody(canonicalReport, { mode: 'merge', targetBranch: 'main' }).ok, false);
  assert.equal(validateRequirementBody(canonicalReport, { mode: 'closure' }).ok, false);
  assert.equal(validateRequirementBody(
    canonicalReport.replace('method: agent', 'method: invalid'),
    { mode: 'merge', targetBranch: 'staging' }).ok, false);
  // Explicit stage is still verified for old four-column Report data.
  assert.equal(validateRequirementBody(
    stagingDeferred.replace('| SC-01 | pre-merge |', '| SC-01 | staging |'),
    { mode: 'merge', targetBranch: 'staging' }).ok, false);

  assert.equal(validateRequirementBody(stagingDeferred, { mode: 'merge', targetBranch: 'staging' }).ok, true);
  assert.equal(validateRequirementBody(stagingDeferred, { mode: 'merge', targetBranch: 'main' }).ok, false);
  assert.equal(validateRequirementBody(stagingDeferred, { mode: 'closure' }).ok, false);
  assert.equal(validateRequirementBody(stagingDeferred.replace(
    'requires exact staging merge SHA then source Case', 'implementation pending'
  ), { mode: 'merge', targetBranch: 'staging' }).ok, false);

  assert.deepEqual(
    parseClosingIssueNumbers('Closes #12\nFixes BestNathan/nession#13\nResolves https://github.com/BestNathan/nession/issues/14', 'BestNathan', 'nession'),
    [12, 13, 14],
  );
  assert.deepEqual(
    parsePreMergeIssueNumbers(
      [
        'Implements #30',
        'Closes #31',
        'Refs #32, #33',
        'Refs: #34',
        'References BestNathan/nession#35',
        'Related to #36',
        'Relates to #37',
        'Addresses the remaining acceptance gap in #38',
        'Follow-up to the review on #39',
        'Part of #40',
        'Issue #41 — implementation slice',
        'Implements the first architecture slice of #42 / #43',
        '\x60Refs #44\x60。',
      ].join('\n'),
      'BestNathan',
      'nession',
      'fix(test): historical title linkage (#45 SC-04)',
    ),
    [30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45],
  );
  assert.deepEqual(
    parsePreMergeIssueNumbers(
      'Depends on #50\nBlocked by #51\nMentions #52\n> Refs #53\n\x60\x60\x60md\nRefs #54\n\x60\x60\x60',
      'BestNathan',
      'nession',
    ),
    [],
  );
  assert.deepEqual(
    parsePreMergeIssueNumbers(
      'Implements other/repo#50, Refs other/nession#51 and other-BestNathan/nession#52\n' +
      'Implements BestNathan/nession#53, #54 and https://github.com/BestNathan/nession/issues/55\n' +
      'Related to #57/#58, https://example.org/#59, #60-typo',
      'BestNathan', 'nession', 'Follow-up (other/repo#56)',
    ),
    [53, 54, 55, 57, 58],
    'a qualified Issue reference can name only its own repository',
  );

  // #3688: a historical PR reference and prose after an em dash must not
  // manufacture a non-acceptance Issue obligation during Main promotion.
  assert.deepEqual(
    parsePreMergeIssueNumbers(
      [
        'Refs #3653',
        'Implements #3653',
        'Addresses #3624 — SC-04 integrated MCP Pages incremental ' +
          'projection, verified on merged staging SHA abc123 after the ' +
          'separately merged trusted publisher #3632; SC-01..03 ' +
          'remain owned by PR #3627.',
      ].join('\n'),
      'BestNathan', 'nession',
      'feat(pages): skip source-verified unchanged exporter',
    ),
    [3624, 3653],
  );
  assert.deepEqual(
    parsePreMergeIssueNumbers(
      'Refs #40, #41; see PR #42 and pull request #43',
      'BestNathan', 'nession',
    ),
    [40, 41],
    'an explicitly identified PR is never a Requirement association',
  );
  assert.deepEqual(
    parsePreMergeIssueNumbers('Implements the first slice of #42 / #43',
      'BestNathan', 'nession'),
    [42, 43],
    'multiple genuine Issue associations remain mandatory',
  );

  // A merged ref owns only the PR that merged as that exact commit. GitHub
  // also returns open PRs based on a newer tip (their bodies may link an
  // unrelated in-flight Requirement) and later merges that carry the commit;
  // neither may add obligations to the historical merge SHA.
  assert.deepEqual(
    issuesFromAssociatedPulls(
      [
        {
          number: 3305,
          merged_at: '2026-11-11T14:33:58Z',
          merge_commit_sha: 'a'.repeat(40),
          title: 'refactor: extract EROFS mechanics (#3303)',
          body: 'Refs #3303',
        },
        {
          number: 3309,
          merged_at: null,
          merge_commit_sha: 'b'.repeat(40),
          title: 'feat(images): capability (#3181)',
          body: 'Refs #3181',
        },
        {
          number: 3208,
          merged_at: '2026-11-11T15:00:00Z',
          merge_commit_sha: 'c'.repeat(40),
          title: 'release: promote staging to main',
          body: 'Refs #3181',
        },
      ],
      'A'.repeat(40),
      'BestNathan',
      'nession',
    ),
    [3303],
  );
  // A PR that was never merged cannot own a ref even if its tentative
  // merge_commit_sha happens to match.
  assert.deepEqual(
    issuesFromAssociatedPulls(
      [{ number: 1, merged_at: null, merge_commit_sha: 'a'.repeat(40), body: 'Refs #9' }],
      'a'.repeat(40),
      'BestNathan',
      'nession',
    ),
    [],
  );
  assert.deepEqual(
    parseClosingIssueNumbers('`Closes #20`\n> Closes #21\n```md\nCloses #22\n```\n<!-- Closes #23 -->\nCloses #24', 'BestNathan', 'nession'),
    [24],
  );

  assert.doesNotThrow(() => enforcePrAcceptance({ mode: 'pre-merge', number: 99, failures: [] }));
  assert.throws(() => enforcePrAcceptance({ mode: 'pre-merge', number: 99,
    failures: ['SC-01 remains Pending'] }), error =>
      error.message.includes('PR requirement acceptance gate failed') &&
      error.message.includes('PR remains open; merge blocked') &&
      error.message.includes('SC-01 remains Pending'));
  assert.throws(() => enforcePrAcceptance({ mode: 'merge', number: 99,
    failures: ['SC-02 is Fail'] }), error =>
      error.message.includes('Requirement acceptance gate failed') &&
      error.message.includes('PR remains open; merge blocked') &&
      error.message.includes('SC-02 is Fail'));

  console.log(`requirement-acceptance self-test: ${cases.length + 3 + labelFixtures.length * 2} cases passed`);
}

async function main() {
  const command = process.argv[2];
  if (command === 'self-test') return runSelfTest();
  if (command === 'discover-pr' || command === 'discover-pre-merge') return discoverPreMergeRequirements();
  if (command === 'discover-ref') return discoverRefRequirements(process.argv[3]);
  if (command === 'pr-acceptance-gate' || command === 'pre-merge-pr-gate') return runPrGate({ mode: 'pr', discovery: 'pr' });
  if (command === 'pr-gate') return runPrGate();
  if (command === 'issue-close-guard') return runIssueCloseGuard();
  throw new Error('usage: node scripts/requirement-acceptance.mjs <self-test|discover-pr|discover-ref SHA|pr-acceptance-gate|pr-gate|issue-close-guard>');
}

if (import.meta.url === `file://${process.argv[1]}`) {
  main().catch((error) => {
    console.error(error instanceof Error ? error.message : error);
    process.exitCode = 1;
  });
}
