#!/usr/bin/env node
// Exact-head workflow contract tests (#4589 SC-05, #4918 comment dispatch): trusted main-only
// execution, fixed dispatch choices, credential scoping, read-only plan,
// receipt-bound apply, shared DNS-authority concurrency, bot-push-independent
// triggers and always() VPN cleanup. These are deterministic source
// assertions; actual protected GitHub server authorization is SCN-04/07.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { SITE_CONFIG_ACTIONS, SITE_CONFIG_ENVIRONMENTS, SITE_CONFIG_SITES,
  workflowTitle } from '../../scripts/github-comment-command.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const text = fs.readFileSync(path.join(ROOT, '.github/workflows/deploy-configure-site.yml'), 'utf8');

function jobSection(id) {
  const lines = text.split('\n');
  const start = lines.findIndex(line => line === '  ' + id + ':');
  assert.notEqual(start, -1, 'job missing: ' + id);
  const body = [];
  for (let i = start + 1; i < lines.length; i++) {
    if (/^  [a-z0-9_-]+:\s*$/.test(lines[i])) break;
    body.push(lines[i]);
  }
  return body.join('\n');
}
function dispatchInputBlock(name) {
  const lines = text.split('\n');
  const start = lines.findIndex(line => line === '      ' + name + ':');
  assert.notEqual(start, -1, 'dispatch input missing: ' + name);
  const body = [];
  for (let i = start + 1; i < lines.length; i++) {
    if (lines[i].trim() !== '' &&
        (lines[i].search(/\S/) < 6 || /^ {6}[a-z0-9_]+:\s*$/.test(lines[i]))) break;
    body.push(lines[i]);
  }
  return body.join('\n');
}
function choiceOptions(block) {
  return [...block.matchAll(/^ {10}- (.+)$/gm)].map(match => match[1].trim());
}

const jobs = ['verify', 'gitops-compare', 'lan-plan', 'public-plan', 'lan-apply', 'public-apply', 'public-ssl-apply', 'issue_tls'];

test('workflow keeps the reviewed delivery identity and runner pin', () => {
  assert.ok(text.startsWith('name: Deploy / Configure Site\n'));
  assert.equal(text.includes('ubuntu-latest'), false);
  for (const id of jobs) {
    assert.ok(jobSection(id).includes('runs-on: ubuntu-24.04'), id);
  }
});

test('every job is trusted main-only', () => {
  for (const id of jobs) {
    const section = jobSection(id);
    assert.ok(section.includes("github.repository == 'BestNathan/nession'"), id);
    assert.ok(section.includes("github.ref == 'refs/heads/main'"), id);
  }
});

test('triggers are main contract changes and manual/scheduled workflow_dispatch only', () => {
  assert.ok(/push:\s*\n\s*branches: \[main\]\s*\n\s*paths:/.test(text));
  assert.ok(text.includes('  workflow_dispatch:'));
  assert.equal(text.includes('  schedule:'), false);
  assert.equal(text.includes('workflow_run:'), false);
  assert.equal(text.includes('pull_request_target:'), false);
  assert.equal(text.includes('pull_request:'), false);
  const pushBlock = text.slice(text.indexOf('  push:'), text.indexOf('permissions:'));
  assert.ok(pushBlock.includes('scripts/ci/site-registry/**'));
  assert.equal(/branches:\s*\[main\]/.test(pushBlock), true);
});

test('dispatch inputs are fixed choices; no arbitrary hostname/IP/URL/shell/branch input', () => {
  const dispatch = text.slice(text.indexOf('  workflow_dispatch:'), text.indexOf('  push:'));
  for (const input of ['environment', 'site', 'action']) {
    assert.ok(new RegExp(input + ':\\s*\\n[\\s\\S]*?type: choice').test(dispatch), input);
  }
  assert.ok(/plan_run_id:\s*\n[\s\S]*?type: string/.test(dispatch));
  for (const input of ['source_comment_id', 'issue_number', 'source_kind']) {
    const block = dispatchInputBlock(input);
    assert.ok(block.includes('type: string'), input);
    assert.ok(block.includes("default: ''"), input);
  }
  const inputNames = [...dispatch.matchAll(/^      ([a-z_]+):$/gm)].map(match => match[1]);
  assert.deepEqual(inputNames.sort(),
    ['action', 'environment', 'issue_number', 'plan_run_id', 'site', 'source_comment_id',
      'source_kind']);
  for (const forbidden of ['hostname', 'fqdn', 'ip', 'url', 'shell', 'branch', 'ref', 'command',
    'target_sha', 'target_ref']) {
    assert.equal(inputNames.includes(forbidden), false, forbidden);
  }
  assert.ok(dispatch.includes('- staging-mcp'));
  assert.ok(dispatch.includes('- production-mcp'));
  assert.ok(dispatch.includes('- all'));
});

test('Site Config comment grammar mirrors the reviewed workflow choices', () => {
  assert.deepEqual(choiceOptions(dispatchInputBlock('action')), [...SITE_CONFIG_ACTIONS]);
  assert.deepEqual(choiceOptions(dispatchInputBlock('environment')), [...SITE_CONFIG_ENVIRONMENTS]);
  assert.deepEqual(choiceOptions(dispatchInputBlock('site')), [...SITE_CONFIG_SITES]);
  assert.equal(workflowTitle({ handler: 'site-config', kind: 'issue', issue_number: 7,
    action: 'plan', environment: 'staging', site: 'staging-server', comment_id: 9 }),
    'Comment Site Config issue #7 plan staging staging-server comment:9');
  assert.equal(workflowTitle({ handler: 'site-config', kind: 'pull_request', issue_number: 7,
    action: 'verify', environment: 'staging', site: 'staging-mcp', comment_id: 9 }),
    'Comment Site Config pr #7 verify staging staging-mcp comment:9');
  assert.ok(text.includes("format('Comment Site Config {0} #{1} {2} {3} {4} comment:{5}'"));
  assert.ok(text.includes('github.event.inputs.source_kind'));
  assert.ok(text.includes("|| 'Deploy / Configure Site'"));
});

test('comment dispatch revalidates the original source before protected jobs', () => {
  const section = jobSection('verify');
  assert.ok(section.includes('scripts/github-comment-source.mjs verify-site-config'));
  for (const input of ['SOURCE_COMMENT_ID', 'SOURCE_ISSUE_NUMBER', 'SOURCE_KIND',
    'TARGET_ACTION', 'TARGET_ENVIRONMENT', 'TARGET_SITE', 'TARGET_PLAN_RUN_ID']) {
    assert.ok(section.includes(input), input);
  }
  assert.equal(/^ {4}environment:\s*$/m.test(section), false,
    'preflight must not attach a protected Environment');
  for (const secret of ['CLOUDFLARE_API_TOKEN', 'CLOUDFLARE_ORIGIN_IPV4',
    'ADGUARD_PASSWORD', 'ADGUARD_USERNAME', 'GOST_RELAY_URL', 'LAN_GATEWAY_IP']) {
    assert.equal(section.includes(secret), false, 'preflight must not hold ' + secret);
  }
  for (const id of ['lan-plan', 'public-plan', 'lan-apply', 'public-apply',
    'public-ssl-apply', 'issue_tls']) {
    assert.match(jobSection(id), /needs:\s*(?:\[[^\]]*\bverify\b|verify\b)/,
      id + ' must depend on the source preflight');
  }
  assert.equal(text.includes('github.event.pull_request.head.sha'), false,
    'PR HEAD is never a production execution source');
});

test('Cloudflare credentials never reach LAN jobs; VPN/AdGuard credentials never reach public jobs', () => {
  for (const id of ['lan-plan', 'lan-apply']) {
    const section = jobSection(id);
    for (const secret of ['CLOUDFLARE_API_TOKEN', 'CLOUDFLARE_ORIGIN_IPV4', 'CLOUDFLARE_ZONE_ID']) {
      assert.equal(section.includes(secret), false, id + ' must not hold ' + secret);
    }
    assert.ok(section.includes('ADGUARD_PASSWORD'), id);
    assert.ok(section.includes('GOST_RELAY_URL'), id);
  }
  for (const id of ['public-plan', 'public-apply', 'public-ssl-apply']) {
    const section = jobSection(id);
    for (const secret of ['ADGUARD_PASSWORD', 'ADGUARD_USERNAME', 'GOST_RELAY_URL', 'LAN_GATEWAY_IP']) {
      assert.equal(section.includes(secret), false, id + ' must not hold ' + secret);
    }
    assert.ok(section.includes('CLOUDFLARE_API_TOKEN'), id);
  }
  assert.equal(jobSection('issue_tls').includes('ADGUARD_PASSWORD'), false);
  assert.equal(jobSection('verify').includes('CLOUDFLARE_API_TOKEN'), false);
  assert.equal(jobSection('gitops-compare').includes('CLOUDFLARE_API_TOKEN'), false);
});

test('public-only site dispatch skips the LAN lane', () => {
  for (const id of ['lan-plan', 'lan-apply']) {
    const section = jobSection(id);
    assert.ok(section.includes("inputs.site != 'staging-mcp'"), id);
    assert.ok(section.includes("inputs.site != 'production-mcp'"), id);
  }
});

test('private-only site dispatch skips the public plan/apply lane', () => {
  for (const id of ['public-plan', 'public-apply']) {
    const condition = jobSection(id).split('    needs:')[0];
    assert.ok(condition.includes("(inputs.site == 'all' || inputs.site == 'staging-mcp' || inputs.site == 'production-mcp')"), id);
  }
});

test('LAN jobs start the AdGuard-only tunnel and clean up on always()', () => {
  for (const id of ['lan-plan', 'lan-apply']) {
    const section = jobSection(id);
    assert.ok(section.includes('bash scripts/ci/site-dns-tunnel.sh start'), id);
    assert.ok(section.includes('bash scripts/ci/site-dns-tunnel.sh run "$TARGET_ACTION"'), id);
    assert.ok(/if: always\(\)\s*\n\s*env:\s*\n\s*ADGUARD_API_URL: \$\{\{ vars\.ADGUARD_API_URL \}\}\s*\n\s*run: bash scripts\/ci\/site-dns-tunnel\.sh cleanup/.test(section), id);
  }
});

test('mutations serialize by shared DNS authority and never cancel in-flight runs', () => {
  const concurrency = text.slice(text.indexOf('concurrency:'), text.indexOf('permissions:'));
  assert.ok(concurrency.includes('cancel-in-progress: false'));
  assert.ok(concurrency.includes('site-dns-'));
  assert.ok(concurrency.includes("'writer'"));
  assert.ok(concurrency.includes("'plan'"));
  assert.ok(concurrency.includes("inputs.action == 'apply'"));
  assert.ok(concurrency.includes("inputs.action == 'reconcile'"));
  assert.ok(concurrency.includes("inputs.action == 'delete'"));
  assert.ok(concurrency.includes("inputs.action == 'ssl-apply'"));
  const issueTls = jobSection('issue_tls');
  assert.ok(issueTls.includes('group: gitops-writer'));
  assert.ok(issueTls.includes('cancel-in-progress: false'));
});

test('plan jobs are read-only; apply jobs require an authenticated reviewed plan receipt', () => {
  for (const id of ['lan-plan', 'public-plan']) {
    const section = jobSection(id);
    assert.equal(section.includes("inputs.action == 'apply'"), false, id);
    assert.equal(section.includes("'reconcile'"), false, id);
    assert.ok(section.includes('SITE_PLAN_OUT'), id);
    assert.ok(section.includes('actions/upload-artifact@v4'), id);
  }
  for (const id of ['lan-apply', 'public-apply', 'public-ssl-apply']) {
    const section = jobSection(id);
    assert.ok(section.includes('[[ "$PLAN_RUN_ID" =~ ^[1-9][0-9]*$ ]]'), id);
    assert.ok(section.includes("r.path==='.github/workflows/deploy-configure-site.yml'"), id);
    assert.ok(section.includes("r.head_branch==='main'"), id);
    assert.ok(section.includes('r.head_sha===process.env.GITHUB_SHA'), id);
    assert.ok(section.includes("r.conclusion==='success'"), id);
    assert.ok(section.includes('SITE_PLAN_RECEIPT'), id);
    assert.ok(section.includes('gh run download'), id);
  }
  assert.ok(jobSection('lan-apply').includes('site-registry.mjs lan-readiness'));
  assert.ok(jobSection('lan-apply').includes('SITE_READY_SITES'));
});

test('SSL apply is plan-receipt-bound and scoped to the readback host', () => {
  const section = jobSection('public-ssl-apply');
  assert.ok(section.includes("inputs.action == 'ssl-apply'"));
  assert.ok(section.includes('site-ssl-readback-'));
  assert.ok(section.includes('SITE_PLAN_RECEIPT'));
  assert.ok(section.includes('scripts/ci/cloudflare-ssl-apply.mjs'));
  assert.ok(section.includes('site-ssl-result-'));
  assert.equal(section.includes('CLOUDFLARE_ORIGIN_IPV4'), false);
});

test('public plan includes a read-only SSL/ruleset readback artifact', () => {
  const section = jobSection('public-plan');
  assert.ok(section.includes('SITE_SSL_OUT'));
  assert.ok(section.includes('scripts/ci/cloudflare-ssl-readback.mjs'));
  assert.ok(section.includes('site-ssl-readback-'));
  assert.equal(section.includes("inputs.action == 'apply'"), false);
});

test('verify job executes the full deterministic site contract suite', () => {
  const section = jobSection('verify');
  for (const file of [
    'scripts/ci/site-registry/site-registry.test.mjs',
    'scripts/ci/configure-cloudflare-site.test.mjs',
    'scripts/ci/configure-adguard-dns.test.mjs',
    'scripts/ci/site-registry/edge-policy.test.mjs',
    'scripts/ci/site-registry/gateway-policy.test.mjs',
    'scripts/ci/site-registry/gateway-rollout.test.mjs',
    'scripts/ci/site-registry/retire-origin-ca.test.mjs',
    'scripts/ci/issue-cloudflare-origin-ca.test.mjs',
    'scripts/ci/cloudflare-ssl-readback.test.mjs',
    'scripts/ci/cloudflare-ssl-apply.test.mjs',
    'scripts/ci/site-workflow-contract.test.mjs'
  ]) {
    assert.ok(section.includes(file), file);
  }
  assert.ok(section.includes('site-registry.mjs validate'));
  assert.ok(section.includes('edge-policy.mjs check-fixture'));
  assert.ok(section.includes('gateway-policy.mjs check-fixture'));
  assert.ok(section.includes('retire-origin-ca.mjs check-source'));
  assert.ok(section.includes('bash scripts/ci/site-dns-tunnel.sh self-test'));
});

test('GitOps comparison runs at a pinned revision and receipts are retained', () => {
  const compare = jobSection('gitops-compare');
  assert.ok(compare.includes('ref: gitops'));
  assert.ok(compare.includes('site-registry.mjs compare'));
  assert.ok(compare.includes('git -C gitops rev-parse HEAD'));
  assert.ok(compare.includes('name: site-gitops-comparison'));
  for (const id of ['lan-plan', 'public-plan', 'lan-apply', 'public-apply']) {
    assert.ok(jobSection(id).includes('retention-days: 90'), id);
  }
});
