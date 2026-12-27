// Resolve the declared Case without checking out or executing target code.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { pathToFileURL } from 'node:url';
import {
  REMOTE_STAGING_PROFILE, STAGING_MCP_CATALOG_ASSERTION, ISSUE_SESSION_ASSERTION, GIT_ORDER_ASSERTION, CHROME_STAGING_ASSERTIONS, parseCaseYaml, validateCaseManifest, validateRemoteStagingAssertion,
} from '../../e2e/acceptance/contract/cases.mjs';
import { buildAcceptanceContext } from '../acceptance-executor.mjs';
import { githubGet } from '../acceptance-ci-evidence.mjs';
import { issueDeploymentHeld } from '../issue-environment-demand.mjs';
import { isAcceptanceIssue, isOpenAcceptanceIssue } from '../requirement-acceptance.mjs';

const repository = 'BestNathan/nession';
const prefix = '/repos/' + repository + '/';
const SHA = /^[a-f0-9]{40}$/;
const LOCATOR = /^([1-9]\d*)\/(SC-\d{2,})$/;

async function readTree(get, treeSha) {
  assert.match(treeSha ?? '', SHA);
  const tree = await get(prefix + 'git/trees/' + treeSha);
  assert.equal(tree.sha, treeSha);
  assert.equal(tree.truncated, false);
  assert.ok(Array.isArray(tree.tree));
  return tree.tree;
}

async function walkTrees(get, treeSha, paths) {
  let current = treeSha;
  for (const name of paths) {
    const entries = (await readTree(get, current)).filter(entry => entry.path === name);
    if (!entries.length) return null;
    assert.equal(entries.length, 1, 'ambiguous Case path');
    assert.equal(entries[0].mode, '040000', 'Case directories must be real Git trees');
    assert.equal(entries[0].type, 'tree');
    current = entries[0].sha;
  }
  return current;
}

async function readCaseFile(get, files, name) {
  const entries = files.filter(file => file.path === name);
  assert.equal(entries.length, 1, 'require one source-bound ' + name);
  const [entry] = entries;
  assert.equal(entry.mode, '100644', 'remote Case declarations must be regular data files');
  assert.equal(entry.type, 'blob');
  assert.match(entry.sha, SHA);
  const blob = await get(prefix + 'git/blobs/' + entry.sha);
  assert.equal(blob.sha, entry.sha);
  assert.equal(blob.encoding, 'base64');
  assert.ok(Number.isSafeInteger(blob.size) && blob.size > 0 && blob.size <= 1024);
  const bytes = Buffer.from(blob.content, 'base64');
  assert.equal(bytes.length, blob.size);
  return bytes.toString('utf8');
}

export async function readStagingMcpCaseBinding({locator, target, runId,
  get = githubGet, requirePending = true, environment = 'staging', expectedOperation = null}) {
  const gitOrder = environment === 'staging-02';
  if (gitOrder) assert.equal(locator, '974/SC-04');
  else assert.ok(['staging', 'staging-01'].includes(environment));
  const match = LOCATOR.exec(locator ?? '');
  assert.ok(match && Number.isSafeInteger(Number(match[1])), 'expected exact Issue/SC locator');
  assert.match(target ?? '', SHA);
  const [, issueNumber, criterion] = match;
  const [issue, commit] = await Promise.all([
    get(prefix + 'issues/' + issueNumber), get(prefix + 'git/commits/' + target),
  ]);
  assert.equal(issue.number, Number(issueNumber));
  assert.ok(isAcceptanceIssue(issue), 'Case requires an Acceptance Issue');
  if (requirePending) {
    assert.ok(isOpenAcceptanceIssue(issue), 'Case execution requires an open Acceptance Issue');
    assert.ok(!issueDeploymentHeld(issue), 'Issue is held');
  }
  const context = buildAcceptanceContext(issue, 'post-merge', {
    method: 'case', targetRef: target, runId,
    deploymentBinding: {environment_id: environment, attested: true},
  });
  const selected = context.criteria.find(entry => entry.criterion === criterion);
  assert.ok(selected, 'Issue contract does not select this deployed Staging Case');
  if (requirePending) assert.equal(selected.current_result, 'Pending', 'Case criterion is already decided');

  assert.equal(commit.sha, target);
  const paths = ['acceptance', 'cases', issueNumber, criterion];
  const [treeSha, legacy] = await Promise.all([
    walkTrees(get, commit.tree?.sha, ['e2e', ...paths]), walkTrees(get, commit.tree?.sha, paths),
  ]);
  assert.match(treeSha ?? '', SHA, 'exact deployed source lacks the declared Case tree');
  assert.equal(legacy, null, 'duplicate legacy Case tree');
  const files = await readTree(get, treeSha);
  assert.equal(files.length, 2, 'remote Case tree must contain only its manifest and assertion');
  const [manifestText, assertionText] = await Promise.all([
    readCaseFile(get, files, 'case.yaml'), readCaseFile(get, files, 'assertion.json'),
  ]);
  const manifest = validateCaseManifest(parseCaseYaml(manifestText));
  assert.equal(manifest.runtime, REMOTE_STAGING_PROFILE);
  assert.equal(manifest.issue, Number(issueNumber));
  assert.equal(manifest.criterion, criterion);
  const operation = validateRemoteStagingAssertion(JSON.parse(assertionText));

  const allowed = Array.isArray(expectedOperation)
    ? expectedOperation
    : [expectedOperation ?? (environment === 'staging' ? STAGING_MCP_CATALOG_ASSERTION : gitOrder ? GIT_ORDER_ASSERTION : ISSUE_SESSION_ASSERTION)];
  assert.ok(allowed.length > 0 && allowed.every(op => environment === 'staging'
    ? [STAGING_MCP_CATALOG_ASSERTION, ...CHROME_STAGING_ASSERTIONS].includes(op)
    : op === (gitOrder ? GIT_ORDER_ASSERTION : ISSUE_SESSION_ASSERTION)));
  assert.ok(allowed.includes(operation), 'unexpected remote Staging assertion operation: ' + operation);
  return {issue: Number(issueNumber), criterion, criterion_text: selected.text, target_sha: target,
    case_tree_sha: treeSha, contract_sha256: context.contract_sha256, operation};
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const [output] = process.argv.slice(2);
  readStagingMcpCaseBinding({locator: process.env.STAGING_MCP_CASE,
    target: process.env.EXPECTED_STAGING_SOURCE, runId: process.env.GITHUB_RUN_ID})
    .then(binding => fs.writeFileSync(output, JSON.stringify(binding) + '\n', {flag: 'wx'}))
    .catch(error => {
      console.error(error.message);
      process.exitCode = 1;
    });
}
