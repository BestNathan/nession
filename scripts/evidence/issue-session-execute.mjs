// The runner holds only a one-use broker capability. The broker owns the
// isolated upstream credential and refuses calls outside the disposable Session.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import { createHash } from 'node:crypto';
import { setTimeout as delay } from 'node:timers/promises';
import { githubGet } from '../acceptance-ci-evidence.mjs';
import { selectFreshDeploymentBinding } from '../deployment-binding-lookup.mjs';
import { validateStoredRecord } from '../deployment-attestation-ingest.mjs';
import { readStagingMcpCaseBinding } from './staging-mcp-case-binding.mjs';
import { ISSUE_SESSION_PROFILE, sessionEnvironment, verifySessionObservation } from './issue-session-case.mjs';

const hash = value => createHash('sha256').update(value).digest('hex');
const repo = '/repos/BestNathan/nession/';
const {CASE_ISSUE, CASE_CRITERION, CASE_TARGET, CASE_TICKET, CASE_PORT, GITHUB_RUN_ID, GITHUB_RUN_ATTEMPT} = process.env;

async function checkedPoll(probe) {
  for (let attempt = 0; attempt < 120; attempt += 1) {
    const value = await probe();
    if (value) return value;
    await delay(500);
  }
  throw new Error('terminal observation did not converge');
}

const lane = sessionEnvironment(Number(CASE_ISSUE), CASE_CRITERION);

async function currentAllocation(receipt) {
  const revision = (await githubGet(repo + 'git/ref/heads/gitops')).object.sha;
  if (revision !== receipt.gitops_revision) {
    const [expectedEntries, currentEntries] = await Promise.all([
      githubGet(`${repo}contents/environments/${lane}?ref=${receipt.gitops_revision}`),
      githubGet(`${repo}contents/environments/${lane}?ref=${revision}`),
    ]);
    const normalize = entries => {
      assert.ok(Array.isArray(entries) && entries.length > 0);
      return entries.map(x => `${x.name}:${x.type}:${x.sha}`).sort();
    };
    assert.deepEqual(normalize(currentEntries), normalize(expectedEntries));
  }
  const file = await githubGet(repo + 'contents/environments/issue-pool.json?ref=' + revision);
  const pool = JSON.parse(Buffer.from(file.content, 'base64'));
  const slot = pool.slots.find(x => x.environment_id === lane);
  assert.equal(slot.state, 'allocated');
  assert.equal(slot.owner_issue, Number(CASE_ISSUE));
  assert.equal(slot.allocation_id, receipt.issue_deployment.allocation_id);
  assert.equal(slot.desired.source_sha, CASE_TARGET);
  assert.equal(slot.desired_request_id, receipt.issue_deployment.request_id);
}

async function main() {
  assert.match(CASE_PORT ?? '', /^[1-9][0-9]{3,4}$/);
  assert.ok(Number(CASE_PORT) <= 65535);
  assert.match(CASE_TICKET ?? '', /^[a-f0-9]{64}$/);
  const [recordsFile, output] = process.argv.slice(2);
  const records = JSON.parse(fs.readFileSync(recordsFile));
  const binding = await readStagingMcpCaseBinding({locator: CASE_ISSUE + '/' + CASE_CRITERION,
    target: CASE_TARGET, runId: GITHUB_RUN_ID, environment: lane});
  const deployment = selectFreshDeploymentBinding({environmentId: lane, sourceSha: CASE_TARGET, records});
  const entry = records.find(x => x.record.execution_id === deployment.attestation_execution_id);
  const receipt = validateStoredRecord(entry.record).item;
  assert.equal(receipt.issue_deployment.issue_number, binding.issue);
  await currentAllocation(receipt);
  const started_at = new Date().toISOString();
  const headers = {'Authorization': 'Bearer ' + CASE_TICKET, 'Content-Type': 'application/json'};
  async function broker(route, data) {
    return new Promise((resolve, reject) => {
      const body = JSON.stringify(data);
      const request = http.request({hostname:'127.0.0.1', port:Number(CASE_PORT), path:route, method:'POST',
        headers:{...headers,'Content-Length':Buffer.byteLength(body)}, timeout:60000}, response => {
        if (response.statusCode !== 200) {
          response.resume(); reject(new Error('isolated Session broker refused request')); return;
        }
        const chunks = []; let size = 0;
        response.on('data', chunk => {
          size += chunk.length;
          if (size > 4 * 1024 * 1024) request.destroy(new Error('broker response too large'));
          else chunks.push(chunk);
        });
        response.on('end', () => {
          try {resolve(JSON.parse(Buffer.concat(chunks)));} catch (error) {reject(error);}
        });
        response.on('error', reject);
      });
      request.on('timeout', () => request.destroy(new Error('broker timeout')));
      request.on('error', reject);
      request.end(body);
    });
  }
  const fence = {issue: binding.issue, criterion: binding.criterion, target_sha: CASE_TARGET,
    allocation_id: receipt.issue_deployment.allocation_id, gitops_revision: receipt.gitops_revision,
    run_id: Number(GITHUB_RUN_ID), run_attempt: Number(GITHUB_RUN_ATTEMPT), workloads: receipt.issue_deployment.workloads};
  const setup = await broker('/begin', fence);
  assert.deepEqual(setup.workloads, fence.workloads);
  assert.match(setup.nonce, /^[a-f0-9]{16}$/);
  assert.match(setup.project_id, /^project-[a-f0-9-]{36}$/);
  assert.match(setup.attempt_id, /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/);
  const name = 'issue-session-' + setup.nonce;
  const root = '/tmp/' + name;
  const workspace = root + '/work';
  const prompt = 'Reply with exactly BLUE-' + setup.nonce;
  const reply = 'ACK-' + setup.nonce;
  const agent_id = setup.agent_id;
  const call = (name, args) => broker('/call', {name, args});
  let instance, gitOrder;
  const captures = [], snapshots = [], operations = [];
  let conversationDigest;
  try {
    const created = await call('nession_session_create', {scope: {kind: 'project', project_id: setup.project_id},
      attempt_id: setup.attempt_id, agent_id, name,
      target: {kind: 'existing', working_dir: workspace}, environment: {mode: 'replace', env_files: [{name: name + '.env', source: 'server'}]}});
    instance = created.instance_id;
    assert.equal(created.project_id, setup.project_id);
    const scoped = await call('nession_server_project_session_list', {project_id: setup.project_id, agent_id, force: true});
    assert.equal(scoped.project_id, setup.project_id);
    assert.ok(scoped.sessions.some(x => x.name === name && x.instance_id === instance));
    if (lane === 'staging-01') {
      const general = await call('nession_agent_list_sessions', {agent_id});
      assert.ok(general.sessions.some(x => x.name === name && x.instance_id === instance && x.project_id === setup.project_id));
    }
    if (lane === 'staging-02') {
      gitOrder = await broker('/git-order', {...fence, instance_id: instance});
    } else {
      const bound = {agent_id, name, expected_instance_id: instance};
      const capture = async () => {
        const result = await call('nession_agent_session_capture', {...bound, mode: 'text', history_lines: 0});
        assert.equal(result.instance_id, instance);
        return {screen:result.text.screen, snapshot:result.snapshot_id, fixtureRequests:result.fixture_requests};
      };
      const read = async (predicate, modelRequests = 0) => {
        const value = await checkedPoll(async () => {const result = await capture(); return predicate(result.screen) && result;});
        assert.equal(value.fixtureRequests, modelRequests);
        captures.push(hash(value.screen));
        snapshots.push(value.snapshot);
        return value.screen;
      };
      const send = async actions => {
        const result = await call('nession_agent_session_input', {...bound, actions});
        assert.equal(result.instance_id, instance);
        assert.equal(result.delivery, 'applied');
        assert.equal(result.applied_actions, actions.length);
        operations.push(result.operation_id);
      };
      const text = value => [{type:'text', text:value}];
      const enter = [{type:'key', key:'enter'}];
      const launch = `HOME=${root}/home CODEX_HOME=${root}/home ../pkg/bin/codex --no-alt-screen`;
      await read(screen => !screen.includes(launch));
      await send(text(launch));
      await read(screen => screen.replaceAll('\n', '').includes('../pkg/bin/codex --no-alt-screen'));
      await send(enter);
      await read(screen => screen.toLowerCase().includes('openai codex') && screen.includes('›') && !screen.toLowerCase().includes('error:') && !screen.toLowerCase().includes('press enter') && !screen.includes(prompt));
      await send(text(prompt));
      await read(screen => screen.includes(prompt) && !screen.includes(reply));
      await send(enter);
      await read(screen => screen.includes(reply), 1);
      await checkedPoll(async () => {
        const history = (await call('nession_coding_agent_list_conversations', {agent_id, provider_id:'codex', session:name, cwd:workspace})).result;
        if (history.items.length !== 1 || history.next_cursor) return false;
        const messages = (await call('nession_coding_agent_get_conversation', {agent_id, conversation_ref:history.items[0].conversation_ref})).result;
        if (messages.next_cursor) return false;
        const matching = (kind, text) => messages.items.filter(x => x.kind === kind && x.blocks.some(b => b.text === text));
        assert.ok(matching('user', prompt).length <= 1);
        if (matching('user', prompt).length !== 1 || matching('assistant', reply).length === 0) return false;
        conversationDigest = hash(JSON.stringify(history.items[0].conversation_ref));
        return true;
      });
    }
  } finally {
    if (instance) await call('nession_agent_kill_session', {agent_id, name, expected_instance_id:instance});
  }
  const end = await broker('/finish', fence);
  assert.deepEqual(end.workloads, fence.workloads);
  assert.equal(end.cleanup_readback, true);
  await currentAllocation(receipt);
  const finished_at = new Date().toISOString();
  const evidence = {deployment_record: entry.path, allocation_id: fence.allocation_id, workloads:fence.workloads,
    project_id: setup.project_id, instance_id:instance,
    project_readback:true, cleanup_readback:true};
  if (lane === 'staging-02') evidence.git_order = gitOrder;
  else Object.assign(evidence, {prompt_sha256:hash(prompt), reply_sha256:hash(reply),
    native_user_messages:1, native_reply_readback:true,
    capture_hashes:captures, snapshots, operations, conversation_sha256:conversationDigest,
    model_requests_before_submit:0, model_requests_after_submit:1});
  const run_id = Number(GITHUB_RUN_ID), run_attempt = Number(GITHUB_RUN_ATTEMPT);
  const identity = {schema_version:1,run_id,run_attempt,target_sha:CASE_TARGET,issue:binding.issue,
    criterion:binding.criterion,contract_sha256:binding.contract_sha256,case_tree_sha:binding.case_tree_sha};
  const item = {...identity, kind:'acceptance_case_result', criterion_text:binding.criterion_text,
    case_revision:CASE_TARGET, execution_id:hash(JSON.stringify(identity)), stage:'post-merge', runtime_profile:ISSUE_SESSION_PROFILE,
    result_policy:'all-pass', result:'Pass', infrastructure_status:'ready', infrastructure_error:null,
    started_at,finished_at,duration_ms:Date.parse(finished_at)-Date.parse(started_at),
    deployment:{environment_id:deployment.environment_id,deployed_source_sha:CASE_TARGET,
      attestation_execution_id:deployment.attestation_execution_id,identity_schema:deployment.identity_schema,
      gitops_revision:deployment.gitops_revision,roles:deployment.roles,image_digests:deployment.image_digests},
    issue_session_evidence:evidence,verifiers:[{type:'protocol',entry:'assertion.json',result:'Pass',
      summary:gitOrder ? 'Git rejection, central write and peer FIFO verified' : 'Project association, terminal readback and native conversation verified',evidence:[{type:'digest',value:hash(JSON.stringify(evidence))}]}]};
  verifySessionObservation(item, entry);
  fs.writeFileSync(output, JSON.stringify(item) + '\n', {flag:'wx'});
}

main().catch(error => {console.error('Isolated Session Case failed (' + error.name + ')'); process.exitCode = 1;});
