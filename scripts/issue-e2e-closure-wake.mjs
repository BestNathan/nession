// Wake only the existing Issue reconciler. A Store receipt is a locator;
// reconciliation independently checks the current Issue and exact E2E proof.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';
import { planReceiptEvidence, verifyAuthenticatedReceipt } from './run-store-receipt-live.mjs';

const repository = 'BestNathan/nession';
const ingestWorkflow = '.github/workflows/e2e-test-ingest.yml';
const sourceWorkflow = '.github/workflows/e2e-tests.yml';
const positive = value => Number.isSafeInteger(value) && value > 0;
const readJson = file => JSON.parse(fs.readFileSync(file, 'utf8'));

export function projectedIssueNumbers(receipt, source) {
  if (source?.event !== 'pull_request' || source.path !== sourceWorkflow ||
      source.status !== 'completed' || source.conclusion !== 'success' ||
      source.repository?.full_name !== repository || source.head_repository?.full_name !== repository ||
      !positive(source.id) || !positive(source.run_attempt) ||
      typeof source.created_at !== 'string') return [];
  const day = source.created_at.slice(0, 10);
  if (!/^\d{4}-\d{2}-\d{2}$/.test(day)) return [];
  const prefix = 'runs/' + day + '/' + source.id + '-' + source.run_attempt + '/test/projections/';
  return receipt.records
    .filter(record => record.path.startsWith(prefix))
    .map(record => /^([1-9]\d*)\.json$/.exec(record.path.slice(prefix.length)))
    .filter(Boolean).map(match => Number(match[1])).filter(positive);
}

function api(endpoint) {
  return JSON.parse(execFileSync('gh', ['api', endpoint], {encoding: 'utf8', maxBuffer: 6 * 1024 * 1024}));
}

function main(eventFile, trustedCheckout, storeCheckout, scratch) {
  const event = readJson(eventFile);
  const notice = event.workflow_run;
  if (event.repository?.full_name !== repository || event.action !== 'completed' ||
      notice?.path !== ingestWorkflow || notice.event !== 'workflow_run' ||
      notice.head_branch !== 'main' || notice.conclusion !== 'success' ||
      !positive(notice.id) || !positive(notice.run_attempt))
    throw Error('untrusted E2E Ingest wake event');
  const prefix = 'repos/' + repository + '/actions/runs/';
  const ingester = api(prefix + notice.id);
  const listing = api(prefix + notice.id + '/artifacts?per_page=100');
  assert.ok(listing.total_count === listing.artifacts.length && listing.total_count < 100);
  const plan = planReceiptEvidence(ingester, listing, notice.id, notice.run_attempt);
  assert.equal(plan.workflow, ingestWorkflow);
  assert.equal(plan.store, 'acceptance-results');
  const issues = new Set();
  const sourceCache = new Map();
  for (const artifact of plan.artifacts.filter(entry => entry.suffix === 'pr')) {
    const directory = path.join(scratch, artifact.name);
    execFileSync('gh', ['run', 'download', String(notice.id), '--repo', repository,
      '--name', artifact.name, '--dir', directory], {stdio: ['ignore', 'ignore', 'pipe']});
    const files = fs.readdirSync(directory, {withFileTypes: true});
    assert.ok(files.length > 0 && files.length <= 200, 'unbounded receipt file inventory');
    for (const file of files) {
      assert.ok(file.isFile() && file.name.endsWith('.json'));
      const receiptFile = path.join(directory, file.name);
      assert.ok(fs.statSync(receiptFile).size <= 131072);
      const receipt = readJson(receiptFile);
      const sourceRun = Number(receipt.source?.run_id);
      assert.ok(positive(sourceRun));
      let source = sourceCache.get(sourceRun);
      if (!source) {
        source = api(prefix + sourceRun);
        sourceCache.set(sourceRun, source);
      }
      verifyAuthenticatedReceipt(ingester, listing, plan, artifact.name, receipt, source,
        storeCheckout, trustedCheckout);
      for (const issue of projectedIssueNumbers(receipt, source)) issues.add(issue);
    }
  }
  for (const issue of issues) console.log(issue);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)
  main(...process.argv.slice(2));
