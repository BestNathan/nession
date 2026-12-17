#!/usr/bin/env node
// Canonical, main-owned Run Store governance inventory. Only the read-only live
// probe claims GitHub protection state; source analysis is never enforcement.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import {execFileSync} from 'node:child_process';
import {fileURLToPath} from 'node:url';
import {RUN_STORE_REFS,runStorePathPolicy} from './run-store-integrity.mjs';
import {verifyRepositoryMetricsTrustedSource} from './lib/metrics-repository-contract.mjs';

const REPO='BestNathan/nession',HEX40=/^[0-9a-f]{40}$/;
const ROOT=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
const manifestPath=path.join(ROOT,'scripts/run-store-inventory.json');
const fail=m=>{throw Error('run-store-inventory: '+m)};
const read=p=>fs.readFileSync(p,'utf8');
const data=()=>JSON.parse(read(manifestPath));
const refPattern=/(?:refs\/heads\/)?(acceptance-results|task-results|agent-store|metrics)(?:\b|$)/g;

export function findStorePushes(workflow){
  const entries=[];
  for(const [i,line] of workflow.split(/\r?\n/).entries()){
    const direct=/^\s*(?:-\s*run:\s*)?git(?:\s+-C\s+[^\s]+)?\s+push\b/.test(line);
    const cas=/^\s*node\s+\S*run-store-cas-push\.mjs["']?\s+(acceptance-results|task-results|metrics|agent-store)\s/.exec(line);
    if(!direct&&!cas)continue;
    const refs=cas?[cas[1]]:[...line.matchAll(refPattern)].map(x=>x[1]);
    for(const ref of new Set(refs))
      entries.push({ref,line:i+1,command:line.trim(),kind:cas?'cas':'direct'});
  }
  return entries;
}
// Treat every direct Git push in a privileged writer as a security-relevant
// escape hatch, even when the target ref is a variable or the command has no
// literal Store name. Only the separately SHA-leased Task cleanup may bypass
// the shared Run Store CAS publisher. This is a source Gate, not a substitute
// for server-side ref authorization (#1690 SC-02/03).
export function findDirectGitPushes(workflow){
  const pushes=[];
  for(const [index,line] of workflow.split(/\r?\n/).entries()){
    const command=line.trim().replace(/^-\s*run:\s*/,'');
    if(!command||command.startsWith('#'))continue;
    if(/(?:^|[\s;&|])git(?:\s+-(?:C|c)\s+\S+)*\s+push\b/.test(command))
      pushes.push({line:index+1,command});
  }
  return pushes;
}

function verifyAnalyticsWorkflow(body,quality) {
  const trigger=body.split(/^permissions:\s*$/m)[0];
  // Scheduled reconciliation plus the unprivileged owner replay request are
  // the only admitted wakes. The request run is authenticated below through
  // GitHub REST; it never supplies refs, commands or artifacts.
  if(!/^on:\s*\n  schedule:\s*\n    - cron: '31 \*\/4 \* \* \*'\s*\n  repository_dispatch:\s*\n    types: \[nession-scheduled-metrics-repository-analytics\]\s*\n  workflow_run:\s*\n    workflows: \["Metrics \/ Replay Request"\]\s*\n    types: \[completed\]\s*$/m.test(trigger) ||
     [...trigger.matchAll(/^  ([a-z_]+):/gm)].map(x=>x[1]).join(',')!=='schedule,repository_dispatch,workflow_run')
    fail('analytics writer must be schedule-or-attested-request only');
  if(!/^permissions:\s*\n  contents: read\s*\n\njobs:/m.test(body)||/^concurrency:/m.test(body))
    fail('analytics writer must be read-only by default and job-scoped');
  const jobs=body.split(/^jobs:\s*$/m)[1]??'';
  if([...jobs.matchAll(/^  ([a-z-]+):\s*$/gm)].map(x=>x[1]).join(',')!=='collect,publish')
    fail('analytics writer job inventory drift');
  const collect=jobs.split(/^  publish:\s*$/m)[0],publish=jobs.split(/^  publish:\s*$/m)[1]??'';
  const guard="github.repository == 'BestNathan/nession' && github.ref == 'refs/heads/main' && (github.event_name == 'schedule' || github.event_name == 'workflow_run' || (github.event_name == 'repository_dispatch' && github.event.action == 'nession-scheduled-metrics-repository-analytics'))";
  if(!collect.includes('    if: '+guard+'\n')||
     !publish.includes('    if: '+guard+" && needs.collect.result == 'success' && needs.collect.outputs.prepared == 'true'\n")||
     !publish.includes('    needs: collect\n'))
    fail('analytics writer source or dependency guard drift');
  if(!/^    permissions:\s*\n      contents: read\s*\n      actions: read\s*$/m.test(collect)||
     !/^    permissions:\s*\n      contents: write\s*$/m.test(publish)||
     [collect,publish].some(job=>(job.match(/^    permissions:/gm)||[]).length!==1)||
     (collect.match(/secrets\./g)||[]).length!==1||
     !collect.includes('          GH_TOKEN: ${{ secrets.GITHUB_TOKEN }}\n')||
     /contents:\s*write|create-github-app-token|run-store-cas-push|RUN_STORE_WRITER/.test(collect))
    fail('analytics collector must not hold writer credentials');
  // The replay authorizer must re-read GitHub's own Run/Attempt identity on
  // trusted main before any Git review, parsing or candidate preparation.
  const authorize=collect.indexOf('node scripts/metrics-replay-source.mjs authorize'),
    install=collect.indexOf('npm ci --ignore-scripts --prefix scripts/repository-analytics/parser-deps'),
    reconcile=collect.indexOf('node scripts/repository-analytics/reconcile.mjs');
  if(!(authorize>=0&&authorize<install&&install<reconcile))
    fail('analytics collector must attest the replay source before collection');
  if(!/^    concurrency:\s*\n      group: metrics-writer\s*\n      cancel-in-progress: false\s*$/m.test(publish)||
     !collect.includes('npm ci --ignore-scripts --prefix scripts/repository-analytics/parser-deps')||
     !collect.includes('node scripts/repository-analytics/reconcile.mjs')||
     /native-parser-check\.mjs|repository-analytics\/benchmark\.mjs|cargo (?:test|build|llvm-cov)|vitest run|playwright test|\.\/gates\/run/.test(body)||
     !publish.includes('node scripts/repository-analytics/stage.mjs')||
     !publish.includes('run-store-integrity.mjs" staged metrics')||
     !publish.includes('run-store-receipt-verify.mjs')||
     /npm (?:ci|install)|node .*native-parser-check/.test(publish))
    fail('analytics publication validation, benchmark or isolation contract drift');
  // Expensive validation has one owner: impacted Quality on trusted main.
  // The scheduled projection cannot run these checks or lose their evidence.
  const qualityJob=String(quality??'').split(/^  tooling-check:\s*$/m)[1]?.split(/^  [a-z-]+:\s*$/m)[0]??'';
  const benchmark=qualityJob.split('      - name: Isolated performance and determinism benchmark\n')[1]?.split(/^      - /m)[0]??'';
  const preserve=qualityJob.split('      - name: Preserve benchmark evidence\n')[1]?.split(/^      - /m)[0]??'';
  const benchmarkGuard="needs.scope.outputs.analytics == 'true' && github.event_name == 'push' && github.ref == 'refs/heads/main'";
  if(!qualityJob.includes('node --test scripts/repository-analytics/native-parser-check.mjs')||
     !benchmark.includes('        if: '+benchmarkGuard+'\n')||
     !benchmark.includes('node scripts/repository-analytics/benchmark.mjs')||
     !benchmark.includes('--runs 3')||
     !benchmark.includes('--scenarios cold-full-stock,warm-full-stock,cold-day,warm-day,cold-7day')||
     !benchmark.includes('--out "$RUNNER_TEMP/repository-analytics-benchmark.json"')||
     !preserve.includes('!cancelled() && '+benchmarkGuard)||
     !preserve.includes('uses: actions/upload-artifact@v4')||
     !preserve.includes('repository-analytics-benchmark.json'))
    fail('analytics benchmark must remain in impacted trusted-main Quality with evidence');
  const stage=publish.indexOf('node scripts/repository-analytics/stage.mjs'),audit=publish.indexOf('run-store-integrity.mjs" staged metrics'),token=publish.indexOf('actions/create-github-app-token@'),cas=publish.indexOf('run-store-cas-push.mjs'),receipt=publish.indexOf('run-store-receipt-verify.mjs');
  if(!(stage<audit&&audit<token&&token<cas&&cas<receipt))fail('analytics publisher must validate before credentials and verify after CAS');
  for(const job of [collect,publish]){
    if((job.match(/ref: \$\{\{ github.sha }}/g)||[]).length!==1||
       (job.match(/ref: metrics/g)||[]).length!==1||
       (job.match(/actions\/checkout@v4/g)||[]).length!==2)
      fail('analytics writer checkout identity drift');
  }
}

export function checkInventory(manifest,workflows){
  if(manifest?.schema_version!==1||manifest.kind!=='run_store_writer_inventory'||
     manifest.repository!==REPO||!Array.isArray(manifest.stores))
    fail('invalid inventory schema or repository');
  const refs=manifest.stores.map(x=>x.ref);
  if(new Set(refs).size!==refs.length||
     JSON.stringify([...refs].sort())!==JSON.stringify([...RUN_STORE_REFS].sort()))
    fail('inventory stores diverge from canonical run-store-integrity refs');
  const seen=new Map();
  for(const store of manifest.stores){
    // The manifest's patterns are a checked projection, not a second
    // authority. Any drift from executable canonical classifying regexes
    // fails the existing blocking inventory Gate.
    const pathPolicy=store.path_policy;
    if(pathPolicy?.owner!=='scripts/run-store-integrity.mjs:runStorePathPolicy'||
       !Array.isArray(pathPolicy.classes)||
       JSON.stringify(pathPolicy.classes)!==JSON.stringify(runStorePathPolicy(store.ref)))
      fail('run store path-policy inventory drift: '+store.ref);
    if(!['active','planned'].includes(store.lifecycle)||
       !Array.isArray(store.writers)||store.writers.length>20)
      fail('invalid Store state or writer inventory: '+store.ref);
    if(store.lifecycle==='active'&&!store.writers.length)
      fail('active orphan Store is missing writer inventory: '+store.ref);
    if(store.lifecycle==='planned'&&store.writers.length)
      fail('planned Store must not claim an active writer: '+store.ref);
    if(store.ref==='agent-store'&&
       (store.lifecycle!=='active'||
        !String(store.rollout_blocker??'').includes('UNPROVEN')||
        !String(store.rollout_blocker??'').includes('Ruleset')))
      fail('real Agent Store and deferred admin proof must be classified honestly');
    // Even a disposable App smoke has the repository-scoped writer key.
    // Branch-selectable manual code could ignore its main-only job guard.
    if(store.ref==='agent-store'){
      const smoke=workflows.get('.github/workflows/store-app-writer-smoke.yml');
      const header=typeof smoke==='string'
        ?smoke.split(/^permissions:\s*$/m)[0]:null;
      const events=typeof header==='string'
        ?[...header.matchAll(/^  ([a-z_]+):/gm)].map(x=>x[1]):[];
      if(typeof smoke!=='string'||
         !/^name: Store \/ App Writer Smoke$/m.test(smoke)||
         JSON.stringify(events)!==JSON.stringify(['push'])||
         !/^on:\s*\n  push:\s*\n    branches: \[main\]/m.test(header)||
         !smoke.includes("github.ref == 'refs/heads/main'")||
         !/^  contents: read$/m.test(smoke)||
         !smoke.includes('actions/create-github-app-token@fee1f7d63c2ff003460e3d139729b119787bc349')||
         !smoke.includes('vars.RUN_STORE_WRITER_APP_ID')||
         !smoke.includes('secrets.RUN_STORE_WRITER_APP_PRIVATE_KEY')||
         !smoke.includes('permission-contents: write')||
         !smoke.includes('run-store-smoke/${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}'))
        fail('App Writer Smoke must use trusted main push only; no ref-selected privileged dispatch');
    }
    // The real agent-store bootstrap has a scoped App private key. Unlike
    // workflow_run/issue_comment it must NOT permit arbitrary-ref manual
    // dispatch: the caller can select changed workflow YAML and bypass a
    // job-level main guard before token minting.
    if(store.ref==='agent-store'){
      const source=workflows.get('.github/workflows/store-agent-bootstrap.yml');
      const triggers=typeof source==='string'
        ?source.split(/^permissions:\s*$/m)[0]:null;
      const events=typeof triggers==='string'
        ?[...triggers.matchAll(/^  ([a-z_]+):/gm)].map(x=>x[1]):[];
      if(typeof source!=='string'||
         !/^name: Store \/ Agent Bootstrap$/m.test(source)||
         !/^on:\s*\n  push:\s*\n    branches: \[main\]/m.test(triggers)||
         JSON.stringify(events)!==JSON.stringify(['push'])||
         !/^[ \t]+paths:\s*$/m.test(triggers)||
         !/^  contents: read$/m.test(source)||
         !source.includes("github.ref == 'refs/heads/main'")||
         !source.includes('ref: ${{ github.sha }}')||
         !source.includes('persist-credentials: false')||
         !source.includes('node scripts/lib/agent/store/bootstrap.mjs self-test')||
         !source.includes('node scripts/lib/agent/store/bootstrap.mjs --apply')||
         !source.includes('actions/create-github-app-token@fee1f7d63c2ff003460e3d139729b119787bc349')||
         !source.includes('vars.RUN_STORE_WRITER_APP_ID')||
         !source.includes('secrets.RUN_STORE_WRITER_APP_PRIVATE_KEY')||
         !source.includes('permission-contents: write'))
        fail('Agent Store bootstrap must use authenticated main push only; no ref-selected privileged dispatch');
    }
    // A deployable, but not yet live-proven, candidate Store writer MUST be
    // inventoried separately from active writers; a raw manual dispatch must
    // never be granted App credentials regardless of its main-only job guard.
    if(store.ref==='agent-store'&&store.controller_rollout){
      const rollout=store.controller_rollout;
      const requestPath='.github/workflows/acceptance-agent-controller.yml';
      const writerPath='.github/workflows/store-agent-controller-ingest.yml';
      if(store.lifecycle!=='active'||store.writers.length!==7||
          rollout.phase!=='live-verified-limited-trust'||
          rollout.request_workflow!==requestPath||
          rollout.trusted_writer_workflow!==writerPath)
        fail('unreviewed Controller Store rollout status');
      const request=workflows.get(requestPath),writer=workflows.get(writerPath);
      if(typeof request!=='string'||typeof writer!=='string'||
         !/^name: Acceptance \/ Agent Controller$/m.test(request)||
         !/^  workflow_dispatch:$/m.test(request)||
         !request.includes("github.ref == 'refs/heads/main'")||
         !request.includes("github.actor == 'BestNathan'")||
         !/^  contents: read$/m.test(request)||
         !/^  issues: read$/m.test(request)||
         !request.includes('node scripts/lib/agent/orchestration/controller-request.mjs prepare')||
         /RUN_STORE_WRITER_APP_|actions\/create-github-app-token|permission-contents: write|^\s+contents: write$|^\s+issues: write$/m.test(request))
        fail('Controller manual request must be unprivileged owner/main-only');
      if(!/^name: Store \/ Agent Controller Ingest$/m.test(writer)||
         !/^  workflow_run:$/m.test(writer)||
         /^  repository_dispatch:$/m.test(writer)||
         // #3488: the one bot-only wake is deliberately NOT an arbitrary
         // manual/privileged Store dispatch. Run/Artifact and original human
         // Comment are re-attested before the scoped App token is minted.
         (/^  workflow_dispatch:$/m.test(writer) &&
           (!writer.includes('      source_run_id:')||
            !writer.includes("github.actor == 'github-actions[bot]'")||
            !writer.includes("github.ref == 'refs/heads/main'")||
            !writer.includes('bug-develop-comment.mjs verify')||
            !writer.includes('controller-request.mjs verify-source')))||
         !writer.includes('workflows: ["Acceptance / Agent Controller"]')||
         !writer.includes('    branches: [main]')||
         !writer.includes("github.event.workflow_run.actor.login == 'BestNathan'")||
         !writer.includes('ref: main')||
         !writer.includes('persist-credentials: false')||
         !writer.includes('node scripts/lib/agent/orchestration/controller-request.mjs verify-source')||
         !writer.includes('node scripts/lib/agent/orchestration/controller-request.mjs consume')||
         !writer.includes('node scripts/lib/agent/orchestration/controller-start.mjs')||
         !writer.includes('actions/create-github-app-token@fee1f7d63c2ff003460e3d139729b119787bc349')||
         !writer.includes('permission-contents: write')||
         !writer.includes('vars.RUN_STORE_WRITER_APP_ID')||
         !writer.includes('secrets.RUN_STORE_WRITER_APP_PRIVATE_KEY')||
         !writer.includes('STORE_APP_TOKEN: ${{ steps.writer.outputs.token }}'))
        fail('Controller Store ingester is not authenticated main-owned scoped App writer');
    }
    if(store.ref==='agent-store'){
      // Real scoped App Writers are not the six legacy CAS Workflow wrappers:
      // they invoke the shared CAS publisher via trusted Controller modules.
      // Maintain an explicit, exhaustive limited-trust writer roster, including
      // bootstrap and reconciliation. It MUST NOT be mislabeled server-enforced.
      const approved=new Map([
        ['.github/workflows/store-agent-bootstrap.yml',['bootstrap','main_push_only']],
        ['.github/workflows/store-agent-controller-ingest.yml',['controller_initialization','main_workflow_run_or_authenticated_bot_dispatch']],
        ['.github/workflows/agent-controller-dispatch.yml',['controller_dispatch','owner_main_dispatch_or_issue_comment']],
        ['.github/workflows/store-agent-development-ingest.yml',['encrypted_checkpoint_ingest','main_workflow_run_or_owner_comment_or_authenticated_bot_dispatch']],
        ['.github/workflows/store-agent-dispatch-reconcile.yml',['failed_dispatch_and_quality_reconcile','main_workflow_run_or_scheduled_owner_quality_reconcile']],
        ['.github/workflows/e2e-full-failure-ingest.yml',['e2e_failure_admission','main_workflow_run']],
        ['.github/workflows/acceptance-e2e-failure-bug.yml',['e2e_failure_bug_publish','main_workflow_run_or_owner_incident_dispatch']],
      ]);
      if(store.writers.length!==approved.size)fail('incomplete live agent-store writer roster');
      for(const writer of store.writers){
        const expected=approved.get(writer.workflow);
        if(!expected||writer.mode!==expected[0]||writer.event!==expected[1]||
           writer.source!=='scoped GitHub App installation token'||
           writer.credential_boundary!=='main-owned privileged job; no model-provided writer token'||
           writer.app_id_variable!=='RUN_STORE_WRITER_APP_ID'||
           writer.app_private_key_secret!=='RUN_STORE_WRITER_APP_PRIVATE_KEY'||
           writer.app_scope!=='nession: contents write')
          fail('unclassified active agent-store writer or credential boundary');
        const body=workflows.get(writer.workflow);
        if(typeof body!=='string'||
           !body.includes('actions/create-github-app-token@fee1f7d63c2ff003460e3d139729b119787bc349')||
           !body.includes('vars.RUN_STORE_WRITER_APP_ID')||
           !body.includes('secrets.RUN_STORE_WRITER_APP_PRIVATE_KEY')||
           !body.includes('permission-contents: write')||
           !body.includes('repositories: nession')||
           !body.includes('persist-credentials: false')||
           !body.includes("github.repository == 'BestNathan/nession'"))
          fail('real agent-store Writer lacks trusted main/App path');
        const triggers=body.split(/^permissions:\s*$/m)[0];
        const needs=writer.event;
        // #4445: two distinct jobs in the existing Store reconciler. A
        // manual/scheduled Quality readback must not enter Worker recovery.
        const qualityReconcileProfile=()=>{
          const jobs=body.split(/^jobs:\s*$/m)[1]??'';
          const parts=jobs.split(/^  quality-reconcile:\s*$/m);
          if(parts.length!==2)return false;
          const worker=parts[0],quality=parts[1];
          const guard=quality.split(/^    permissions:\s*$/m)[0];
          return /^  workflow_run:\s*$/m.test(triggers)&&
            /^  schedule:\s*\n    - cron: '17,47 \* \* \* \*'\s*$/m.test(triggers)&&
            /^  workflow_dispatch:\s*$/m.test(triggers)&&
            !/^  (push|pull_request|pull_request_target|issue_comment|repository_dispatch):/m.test(triggers)&&
            worker.includes("github.event_name == 'workflow_run'")&&
            worker.includes("github.event.workflow_run.actor.login == 'github-actions[bot]'")&&
            worker.includes("github.event.workflow_run.head_branch == 'main'")&&
            worker.includes('worker-reconcile.mjs reconcile')&&
            guard.includes("github.repository == 'BestNathan/nession'")&&
            guard.includes("github.ref == 'refs/heads/main'")&&
            guard.includes("(github.event_name == 'schedule' ||")&&
            guard.includes("(github.event_name == 'workflow_dispatch' && github.actor == github.repository_owner))")&&
            /^    permissions:\s*\n      contents: read\n      actions: read\n      issues: read\n      pull-requests: read\s*$/m.test(quality)&&
            quality.includes('group: store-agent-quality-reconcile')&&
            quality.includes('ref: ${{ github.sha }}')&&
            quality.includes('node scripts/lib/agent/orchestration/quality-reconcile-selftest.mjs')&&
            quality.includes('node scripts/lib/agent/orchestration/quality-reconcile.mjs reconcile')&&
            quality.includes('permission-contents: write')&&
            quality.includes('STORE_APP_TOKEN: ${{ steps.writer.outputs.token }}')&&
            !quality.includes('worker-reconcile.mjs reconcile');
        };
        // #4995: narrowly authorize the owner-reviewed Incident decision path.
        const incidentProfile=()=>{
          const guard=body.split(/^  publish:\s*$/m)[1]?.split(/^    runs-on:/m)[0]??'';
          return /^  workflow_run:\s*\n    workflows: \["Agent \/ E2E Failure Analysis"\]\s*\n    types: \[completed\]/m.test(triggers)&&
            /^  workflow_dispatch:\s*\n    inputs:\s*\n      incident_decision:/m.test(triggers)&&
            /^  schedule:\s*\n    - cron: '13,43 \* \* \* \*'/m.test(triggers)&&
            /^  repository_dispatch:\s*\n    types: \[nession-scheduled-e2e-failure-bug\]/m.test(triggers)&&
            /^  push:\s*\n    branches: \[main\]/m.test(triggers)&&
            !/^  (pull_request|pull_request_target|issue_comment):/m.test(triggers)&&
            guard.includes("github.repository == 'BestNathan/nession'")&&
            guard.includes("(github.event_name != 'workflow_dispatch' || (github.actor == github.repository_owner && github.ref == 'refs/heads/main'))")&&
            guard.includes("(github.event_name != 'repository_dispatch' || (github.event.action == 'nession-scheduled-e2e-failure-bug' && github.actor == github.repository_owner && github.ref == 'refs/heads/main'))")&&
            guard.includes("github.event.workflow_run.head_branch == 'main'")&&
            guard.includes("github.event.workflow_run.repository.full_name == github.repository")&&
            body.includes('ref: main')&&
            body.includes('group: acceptance-e2e-failure-bug')&&
            body.includes('INCIDENT_DECISION:')&&
            body.includes('printf \'%s\' "$INCIDENT_DECISION" > "$RUNNER_TEMP/incident-decision.json"')&&
            body.includes('node scripts/e2e-failure-incident.mjs apply "$store" "$RUNNER_TEMP/incident-decision.json"')&&
            body.includes('persist_store "e2e: apply explicit owner-reviewed Incident decision $GITHUB_RUN_ID/$GITHUB_RUN_ATTEMPT"')&&
            body.includes('node scripts/run-store-cas-push.mjs agent-store "$store"');
        };
        if((needs==='main_push_only'&&
              (!/^  push:\s*$/m.test(triggers)||/^  workflow_dispatch:\s*$/m.test(triggers)))||
           (needs==='main_workflow_run'&&
              (!/^  workflow_run:\s*$/m.test(triggers)||/^  workflow_dispatch:\s*$/m.test(triggers)))||
           (needs==='main_workflow_run_or_owner_incident_dispatch'&&!incidentProfile())||
           (needs==='main_workflow_run_or_scheduled_owner_quality_reconcile'&&!qualityReconcileProfile())||
           (needs==='main_workflow_run_or_authenticated_bot_dispatch'&&
              (!/^  workflow_run:\s*$/m.test(triggers)||
               !/^  workflow_dispatch:\s*$/m.test(triggers)||
               !body.includes('      source_run_id:')||
               !body.includes("github.actor == 'github-actions[bot]'")||
               !body.includes("github.ref == 'refs/heads/main'")||
               !body.includes('controller-request.mjs verify-source')||
               !body.includes('bug-develop-comment.mjs verify')))||
           (needs==='owner_main_dispatch_or_issue_comment'&&
              (!/^  issue_comment:\s*$/m.test(triggers)||!/^  workflow_dispatch:\s*$/m.test(triggers)))||
           (needs==='main_workflow_run_or_owner_comment_or_authenticated_bot_dispatch'&&
              (!/^  workflow_run:\s*$/m.test(triggers)||
               !/^  issue_comment:\s*$/m.test(triggers)||
               !/^  workflow_dispatch:\s*$/m.test(triggers)||
               !body.includes('      source_run_id:')||
               !body.includes("github.actor == 'github-actions[bot]'")||
               !body.includes("github.ref == 'refs/heads/main'")||
               !body.includes("github.run_attempt == 1")||
               !body.includes('node scripts/lib/agent/orchestration/development-ingest.mjs source')||
               !body.includes('node scripts/lib/agent/orchestration/development-ingest.mjs ingest')||
               !body.includes('development-ingest-selftest.mjs')||
               !body.includes('jq -e --argjson id "$SOURCE_RUN_ID"')||
               !body.includes('actions/runs/$SOURCE_RUN_ID/artifacts?per_page=100'))))
          fail('active agent-store Writer trigger deviates from declared limited-trust profile');
        // A known App writer is not exempt from the bounded CAS publisher.
        if(findStorePushes(body).some(push=>
          push.ref==='agent-store'&&push.kind==='direct'))
          fail('active agent-store writer bypasses bounded CAS with direct Git push');
        // Check every privileged checkout. One persist-credentials:false
        // elsewhere must not mask a second token-bearing checkout.
        const checkouts=body.split(/^      - /m)
          .filter(step=>/^\s*(?:name:[^\n]*\n\s*)?uses: actions\/checkout@v4\b/m.test(step));
        if(checkouts.length===0||checkouts.some(step=>
          !/^\s*persist-credentials:\s*false\s*$/m.test(step)))
          fail('active agent-store writer checkout persists credentials');
        if(seen.has(writer.workflow+'|agent-store'))fail('duplicate active agent-store Writer');
        seen.set(writer.workflow+'|agent-store',writer);
        approved.delete(writer.workflow);
      }
      if(approved.size!==0)fail('missing active agent-store privileged Writer');
      // #1664 owns native Session crypto/CAS; #1690's independent anchors and
      // server-side ordinary-fast-forward denial remain Pending. Do not claim
      // they are verified merely because these trusted-main Workflow forms exist.
      continue;
    }
    for(const writer of store.writers){
      if(!/^\.github\/workflows\/[a-z0-9-]+\.yml$/.test(writer.workflow)||
         writer.source!=='github-actions GITHUB_TOKEN (legacy) or scoped GitHub App installation token (app rollout)'||
         !String(writer.execution).includes('main-owned')||
         !Array.isArray(writer.depends_on)||
         !Array.isArray(writer.permissions)||
         !writer.permissions.includes('contents: write'))
        fail('unclassified writer identity/authority/dependency: '+store.ref);
      const body=workflows.get(writer.workflow);
      if(typeof body!=='string')fail('writer workflow missing: '+writer.workflow);
      const app=writer.app_token;
      if(app?.when!=='RUN_STORE_WRITER_MODE unset or app; legacy explicitly rolls back'||
         app.app_id_variable!=='RUN_STORE_WRITER_APP_ID'||
         app.private_key_secret!=='RUN_STORE_WRITER_APP_PRIVATE_KEY'||
         app.scope!=='nession: contents write'||app.trusted_job_only!==true)
        fail('unclassified App writer identity or token scope: '+writer.workflow);
      // Every checkout step is a distinct credential boundary. A single
      // harmless checkout with persist-credentials:false elsewhere in the YAML
      // must NOT mask a credential-bearing checkout in a contents:write job.
      const steps=body.split(/^      - /m);
      const checkouts=steps.filter(step=>/^\s*(?:name:[^\n]*\n\s*)?uses: actions\/checkout@v4\b/m.test(step));
      if(checkouts.length===0||
         checkouts.some(step=>!/^\s*persist-credentials:\s*false\s*$/m.test(step)))
        fail('privileged Store writer checkout persists credentials: '+writer.workflow);
      // #1690 SC-09: a privileged writer must not accept arbitrary ref-
      // selected workflow_dispatch or attacker-selected repository_dispatch.
      // Such events can run branch-selected workflow code with contents:write,
      // irrespective of whether its default-branch YAML has a guarded job.
      const triggers=body.split(/^permissions:\s*$/m)[0];
      // Trusted, default-branch-only repository_dispatch exceptions have
      // different source-proof owners: Metrics re-attests completed Reviewer
      // evidence; Acceptance re-attests completed comment Case Run/Attempt,
      // original pre-checkout human authority, and canonical Case tree.
      // An arbitrary event or ref-selected manual dispatch remains denied.
      const metricsTrustedReviewerGuard=[
        "(github.event_name == 'repository_dispatch' &&",
        "          github.ref == 'refs/heads/main' &&",
        "          github.event.action == 'nession-agent-review-completed' &&",
        "          github.actor == 'github-actions[bot]' &&",
        "          github.event.sender.login == 'github-actions[bot]')",
      ].join('\n');
      const metricsTrustedHistoryGuard=[
        "(github.event_name == 'repository_dispatch' &&",
        "          github.ref == 'refs/heads/main' &&",
        "          github.event.action == 'nession-agent-metrics-history-recover' &&",
        "          github.actor == 'github-actions[bot]' &&",
        "          github.event.sender.login == 'github-actions[bot]')",
      ].join('\n');
      // These are the ONLY two privileged bot-only dispatch types permitted
      // by the Store inventory. History must be post-CAS, non-recursive and
      // independently authenticate the real writer Run/Attempt/Store steps.
      // Only the ingest job owns Metrics writes; a separate observer's
      // trusted checkout cannot establish the privileged writer's source.
      const metricsWriterJob=(body.split(/^  ingest:\s*$/m)[1]??'').split(/^  [a-z][a-z0-9_-]*:\s*$/m)[0];
      const reviewerWake=writer.workflow==='.github/workflows/metrics-agent-telemetry.yml'&&
        /^  repository_dispatch:\s*\n    types: \[nession-agent-review-completed, nession-agent-metrics-history-recover, nession-scheduled-metrics-agent-recovery, nession-scheduled-metrics-agent-hourly\]\s*$/m.test(triggers)&&
        body.includes(metricsTrustedReviewerGuard)&&
        body.includes(metricsTrustedHistoryGuard)&&
        body.includes("if: github.event_name == 'workflow_run' || (github.event_name == 'repository_dispatch' && github.event.action == 'nession-agent-review-completed')")&&
        body.includes("github.event_name == 'workflow_run' &&\n          steps.persist.outputs.changed != ''")&&
        body.includes('-f event_type=nession-agent-metrics-history-recover')&&
        body.includes('client_payload[writer_run_id]=${GITHUB_RUN_ID}')&&
        body.includes('node scripts/agent-telemetry-reconcile.mjs select')&&
        body.includes("github.repository == 'BestNathan/nession'")&&
        body.includes("github.ref == 'refs/heads/main'")&&
        body.includes("github.event.action == 'nession-agent-review-completed'")&&
        body.includes("github.actor == 'github-actions[bot]'")&&
        body.includes("github.event.sender.login == 'github-actions[bot]'")&&
        body.includes("github.event_name == 'repository_dispatch'")&&
        body.includes('EVENT_SOURCE_SHA: ${{ github.event.client_payload.source_sha }}')&&
        body.includes('.head_sha == $sha')&&
        body.includes('.run_attempt == $attempt')&&
        body.includes('.path == ".github/workflows/agent-review.yml"')&&
        metricsWriterJob.includes('ref: main')&&
        metricsWriterJob.includes('node scripts/agent-telemetry-ingest.mjs stage')&&
        metricsWriterJob.includes('run-store-cas-push.mjs');
      // Exception for the default-branch-only Case repository_dispatch.
      // This is an untrusted source Run locator until Main independently
      // verifies original GitHub Run/Attempt, pre-checkout human source, and Case tree.
      const caseIngestGuard=(body.split(/^  ingest:\s*$/m)[1]??'')
        .split(/^    runs-on:/m)[0].replace(/\s+/g,' ');
      const stagingCaseGuard=[
        "github.ref == 'refs/heads/main'",
        "github.event.workflow_run.path == '.github/workflows/deploy-identity.yml'",
        "github.event.workflow_run.head_branch == 'main'",
        'github.event.workflow_run.repository.full_name == github.repository',
        'github.event.workflow_run.head_repository.full_name == github.repository',
        "github.event.workflow_run.display_title == 'Deploy / Identity (staging)'",
        "github.event.workflow_run.event == 'workflow_dispatch'",
        'github.event.workflow_run.actor.id == 26139217',
        "github.event.workflow_run.conclusion == 'success'",
      ].join(' && ');
      const commentCaseGuard=[
        "github.event_name == 'repository_dispatch'",
        "github.event.action == 'nession-comment-case-ingest'",
        "github.ref == 'refs/heads/main'",
        "github.actor == 'github-actions[bot]'",
        "github.event.sender.login == 'github-actions[bot]'",
        'github.run_attempt == 1',
        "github.event.client_payload.source_run_id != ''",
      ].join(' && ');
      const caseIngestWake=writer.workflow==='.github/workflows/acceptance-case-ingest.yml'&&
        writer.depends_on?.includes('.github/workflows/deploy-identity.yml')&&
        caseIngestGuard.includes('('+commentCaseGuard+')')&&
        caseIngestGuard.includes('('+stagingCaseGuard+')')&&
        caseIngestGuard.includes("github.event.workflow_run.path != '.github/workflows/deploy-identity.yml'")&&
        body.includes('node trusted/scripts/acceptance-case-ingest.mjs prepare-deployed')&&
        body.indexOf('node trusted/scripts/acceptance-case-ingest.mjs prepare-deployed')<
          body.indexOf('actions/create-github-app-token@')&&
        (triggers.match(/^  repository_dispatch:\s*$/gm)||[]).length===1&&
        (triggers.match(/^  workflow_run:\s*$/gm)||[]).length===1&&
        /^  repository_dispatch:\s*\n    types: \[nession-comment-case-ingest\]\s*$/m.test(triggers)&&
        /^  workflow_run:\s*\n(?:    [^\n]*\n)*?    workflows: \["Acceptance \/ Cases", "Acceptance \/ Case Smoke", "Deploy \/ Identity"\]/m.test(triggers)&&
        !/^  workflow_dispatch:\s*$/m.test(triggers)&&
        caseIngestGuard.includes("github.repository == 'BestNathan/nession'")&&
        body.includes('node trusted/scripts/acceptance-case-ingest.mjs prepare-event')&&
        body.includes('run-id: ${{ steps.source.outputs.run_id }}')&&
        body.includes('case-source-event.json')&&
        body.includes('group: acceptance-results-ingest-${{ github.event.workflow_run.id || github.event.client_payload.source_run_id || github.run_id }}-${{ github.event.workflow_run.run_attempt || github.run_attempt }}')&&
        body.includes('  cancel-in-progress: false')&&
        body.includes('run-store-cas-push.mjs acceptance-results')&&
        typeof workflows.get('.github/workflows/acceptance-cases.yml')==='string'&&
        workflows.get('.github/workflows/acceptance-cases.yml').includes('  wake-comment-ingest:')&&
        workflows.get('.github/workflows/acceptance-cases.yml').includes('needs: [execute, execute-macos, execute-macos-self-hosted]')&&
        /^    permissions:\s*\n      contents: write\s*$/m.test(
          workflows.get('.github/workflows/acceptance-cases.yml').split(
            /^  wake-comment-ingest:\s*$/m)[1]??'')&&
        !/actions\/checkout@|RUN_STORE_WRITER|github\.event\.client_payload|\$\{\{\s*secrets\./.test(
          workflows.get('.github/workflows/acceptance-cases.yml').split(
            /^  wake-comment-ingest:\s*$/m)[1]??'')&&
        workflows.get('.github/workflows/acceptance-cases.yml').includes('-f event_type=nession-comment-case-ingest')&&
        workflows.get('.github/workflows/acceptance-cases.yml').includes('-f "client_payload[source_run_id]=$GITHUB_RUN_ID"');

      // The same default-branch wake model is used for an Issue deploy.
      // Its GitHub-owned source run and Issue receipt are checked before
      // minting the existing Store token. No ref-selectable writer input.
      const identityJob=(body.split(/^  ingest:\s*$/m)[1]??'');
      const identityGuard=identityJob.split(/^    runs-on:/m)[0];
      const identityWake=writer.workflow==='.github/workflows/deploy-identity-ingest.yml'&&
        writer.depends_on?.includes('.github/workflows/deploy-identity.yml')&&
        writer.depends_on?.includes('.github/workflows/deploy-issue-environment.yml')&&
        (triggers.match(/^  repository_dispatch:\s*$/gm)||[]).length===1&&
        /^  repository_dispatch:\s*\n    types: \[nession-issue-deployment-ingest, nession-scheduled-deploy-identity-ingest\]\s*$/m.test(triggers)&&
        /^  workflow_run:\s*\n    workflows: \["Deploy \/ Identity"\]\s*$/m.test(triggers)&&
        !/^  (pull_request|pull_request_target|issue_comment|workflow_dispatch):/m.test(triggers)&&
        identityGuard.includes("github.repository == 'BestNathan/nession'")&&
        identityGuard.includes("github.ref == 'refs/heads/main'")&&
        identityGuard.includes("github.event_name == 'repository_dispatch'")&&
        identityGuard.includes("github.event.action == 'nession-issue-deployment-ingest'")&&
        identityGuard.includes("github.actor == 'github-actions[bot]' && github.event.sender.id == 41898282")&&
        identityGuard.includes("github.event.sender.login == 'github-actions[bot]' && vars.NESSION_ISSUE_ENVIRONMENT_POOL == 'enabled'")&&
        identityJob.includes('ISSUE_SOURCE_RUN_ID: ${{ github.event.client_payload.source_run_id }}')&&
        identityJob.includes('node trusted/scripts/issue-environment-command.mjs read-identity "$ISSUE_SOURCE_RUN_ID"')&&
        identityJob.includes('node trusted/scripts/deployment-attestation-ingest.mjs attest')&&
        identityJob.includes('jq -e \'.issue_deployment.kind == "nession_issue_deployment_evidence"\'')&&
        identityJob.indexOf('node trusted/scripts/issue-environment-command.mjs read-identity')<
          identityJob.indexOf('actions/create-github-app-token@')&&
        identityJob.indexOf('jq -e \'.issue_deployment.kind')<identityJob.indexOf('actions/create-github-app-token@')&&
        identityJob.includes('run-store-cas-push.mjs acceptance-results')&&
        workflows.get('.github/workflows/deploy-issue-environment.yml')?.includes('node scripts/issue-environment-observe.mjs');

      const scheduledMetricsWake=
        (writer.workflow==='.github/workflows/metrics-repository.yml'&&
          /^  repository_dispatch:\s*\n    types: \[nession-scheduled-metrics-repository\]\s*$/m.test(triggers))||
        (writer.workflow==='.github/workflows/metrics-repository-analytics.yml'&&
          /^  repository_dispatch:\s*\n    types: \[nession-scheduled-metrics-repository-analytics\]\s*$/m.test(triggers));
      if(!/^on:\s*$/m.test(triggers)||
         !/^  (workflow_run|schedule):\s*$/m.test(triggers)||
         /^  workflow_dispatch:\s*$/m.test(triggers)||
         (/^  repository_dispatch:\s*$/m.test(triggers)&&!reviewerWake&&!caseIngestWake&&!identityWake&&!scheduledMetricsWake))
        fail('untrusted manual dispatch/trigger on privileged Store writer: '+writer.workflow);
      const trustedSource=(writer.workflow==='.github/workflows/metrics-repository.yml'||writer.workflow==='.github/workflows/metrics-repository-analytics.yml')
        ? body.includes('ref: ${{ github.sha }}')&&
          body.includes("github.ref == 'refs/heads/main'")
        : writer.workflow==='.github/workflows/metrics-agent-telemetry.yml'
          ? metricsWriterJob.includes('ref: main') : body.includes('ref: main');
      if(!trustedSource)
        fail('privileged Store writer must checkout trusted main without persisted credentials: '+writer.workflow);
      if(writer.workflow==='.github/workflows/metrics-repository-analytics.yml')verifyAnalyticsWorkflow(body,workflows.get('.github/workflows/ci-quality.yml'));
      if(writer.workflow==='.github/workflows/metrics-repository.yml'){
        const request=workflows.get('.github/workflows/metrics-replay-request.yml');
        // The manual workflow can execute at an attacker-selected ref, so it
        // must NEVER possess Store credentials. Only its authenticated REST
        // run identity wakes this separate, trusted-main privileged workflow.
        if(typeof request!=='string'||
           !/^name: Metrics \/ Replay Request\s*$/m.test(request)||
           !/^  workflow_dispatch:\s*$/m.test(request)||
           !/^permissions:\s*\n  contents: read\s*$/m.test(request)||
           !request.includes("github.ref == 'refs/heads/main'")||
           !request.includes("github.actor == 'BestNathan'")||
           /contents: write|actions: write|repository_dispatch:|RUN_STORE_WRITER_APP_PRIVATE_KEY|actions\/checkout@|actions\/create-github-app-token/.test(request))
          fail('untrusted or privilege-bearing Metrics Replay request workflow');
        try { verifyRepositoryMetricsTrustedSource(body); }
        catch(error) { fail('Metrics publisher must remain schedule-or-attested-request only, with all jobs gated: '+error.message); }
      }
      // Source check does not prove runtime token possession or GitHub Ruleset
      // enforcement. It fails closed if a writer loses the controlled App path.
      if(!body.includes('actions/create-github-app-token@fee1f7d63c2ff003460e3d139729b119787bc349')||
         !body.includes('vars.RUN_STORE_WRITER_MODE')||
         !body.includes("if: (vars.RUN_STORE_WRITER_MODE == '' || vars.RUN_STORE_WRITER_MODE == 'app')")||
         !body.includes("vars.RUN_STORE_WRITER_MODE == 'legacy' && secrets.GITHUB_TOKEN || steps.store_app.outputs.token")||
         !/^(?:\s+)legacy\) ;;\s*$/m.test(body)||
         !body.includes("''|app) [[ -n \"$APP_TOKEN\" ]]")||
         !body.includes('vars.RUN_STORE_WRITER_APP_ID')||
         !body.includes('secrets.RUN_STORE_WRITER_APP_PRIVATE_KEY')||
         !/repositories:\s*nession\s*$/m.test(body)||
         !/permission-contents:\s*write\s*$/m.test(body)||
         !body.includes('refuse legacy fallback')||
         !body.includes('steps.store_app.outputs.token'))
        fail('missing pinned and scoped App migration path: '+writer.workflow);
      if(writer.workflow.endsWith('/e2e-test-ingest.yml')) {
        if((body.match(/id: store_app/g)||[]).length!==2)
          fail('both E2E Test/PR writers require independent scoped App tokens');
        const requestPath='.github/workflows/e2e-test-replay-request.yml';
        const request=workflows.get(requestPath);
        const ingestPr=body.split(/^  ingest-pr:\s*$/m)[1]??'';
        if(!writer.depends_on?.includes(requestPath)||typeof request!=='string'||
           !/^name: E2E \/ Test Replay Request\s*$/m.test(request)||
           !/^  workflow_dispatch:\s*$/m.test(request)||
           !/^permissions:\s*\n  contents: read\s*$/m.test(request)||
           !request.includes("github.ref == 'refs/heads/main' && github.ref_protected")||
           !request.includes('github.actor == github.repository_owner')||
           !request.includes("github.triggering_actor == github.repository_owner && github.run_attempt == '1'")||
           /(?:contents|issues|actions): write|secrets\.|actions\/checkout@|create-github-app-token@/.test(request)||
           !/^  workflow_run:\s*\n    workflows: \["E2E \/ Tests", "E2E \/ Test Replay Request"\]\s*\n    types: \[completed\]/m.test(triggers)||
           !ingestPr.includes("github.event.workflow_run.path == '.github/workflows/e2e-test-replay-request.yml'")||
           !ingestPr.includes('node trusted/scripts/issue-e2e-source-attestation.mjs resolve')||
           !ingestPr.includes('scratch/metadata/source-event.json scratch/metadata/run.json')||
           !(ingestPr.indexOf('node trusted/scripts/issue-e2e-source-attestation.mjs resolve')<ingestPr.indexOf('id: store_app')))
          fail('E2E Store replay request must be read-only and independently authenticated before privileged ingestion');
      }
      if(!/^\s+contents:\s*write\s*$/m.test(body)||
         !/secrets\.GITHUB_TOKEN/.test(body))
        fail('writer lacks declared contents:write/token source: '+writer.workflow);
      for(const perm of writer.permissions){
        if(!/^(?:contents|issues|pull-requests|actions): (?:read|write)$/.test(perm))
          fail('unknown writer permission');
        if(!new RegExp('^\\s+'+perm.replace(': ',':\\s*')+'\\s*$','m').test(body))
          fail('declared writer permissions differ: '+writer.workflow);
      }
      for(const dep of writer.depends_on){
        if(!/^\.github\/workflows\/[a-z0-9-]+\.yml$/.test(dep)||
           !workflows.has(dep))
          fail('unclassified upstream dependency: '+dep);
      }
      const actual=findStorePushes(body);
      if(!actual.some(p=>p.ref===store.ref&&p.kind==='cas'))
        fail('writer is not using the bounded CAS Store publisher: '+writer.workflow+' '+store.ref);
      if(actual.some(p=>p.ref===store.ref&&p.kind==='direct'))
        fail('unwrapped Git Store push bypasses CAS: '+writer.workflow+' '+store.ref);
      const key=writer.workflow+'|'+store.ref;
      if(seen.has(key))fail('duplicate Store writer declaration: '+key);
      seen.set(key,writer);
    }
  }
  // Unknown target refs (including HEAD:${ref}, a bare push, or a
  // shell-composed refspec) must not bypass Store governance just because
  // they omit literal orphan branch names. The Task cleanup is a bounded,
  // independently SHA-leased deletion of its own ephemeral task/* ref.
  const privilegedWriters=new Set(manifest.stores.flatMap(store=>
    store.writers.map(writer=>writer.workflow)));
  const taskCleanup='git -C task-store push --force-with-lease="${ref}:${sha}" origin ":${ref}"';
  for(const [workflow,body] of workflows){
    const directPushes=findDirectGitPushes(body);
    if(privilegedWriters.has(workflow)){
      for(const push of directPushes){
        if(workflow==='.github/workflows/task-result-ingest.yml'&&
           push.command===taskCleanup)continue;
        fail('direct git push in privileged Store writer not covered by CAS: '+
          workflow+':'+push.line);
      }
    }else if(directPushes.length&&
      (/^\s*contents:\s*write\s*$/m.test(body)||
       body.includes('RUN_STORE_WRITER_APP_PRIVATE_KEY')||
       body.includes('permission-contents: write'))){
      // The disposable App connectivity smoke writes only a fresh probe ref,
      // created from this run identity. Do not allow another push target, or
      // a second assignment that might change the variable after validation.
      const smoke='.github/workflows/store-app-writer-smoke.yml';
      const smokePush='git -C "$root" push origin "HEAD:${probe}"';
      const probe='probe="refs/heads/run-store-smoke/${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}"';
      const validSmoke=workflow===smoke&&
        body.split(/\r?\n/).filter(x=>/^\s*probe=/.test(x)).length===1&&
        body.includes(probe)&&
        directPushes.length===3&&
        directPushes.every(x=>x.command===smokePush);
      if(!validSmoke)
        fail('unclassified direct Git push in privileged Workflow: '+
          workflow+':'+directPushes[0].line);
    }
    for(const push of findStorePushes(body)){
      if(!seen.has(workflow+'|'+push.ref))
        fail('unknown privileged Store push '+workflow+':'+push.line+' -> '+push.ref);
    }
  }
  if(!manifest.governance||
     manifest.governance.writer_rollout!=='app-by-default after verified main smoke; explicit legacy rollback; no Ruleset before production App ingestion checks'||
     manifest.governance.ruleset_enforcement!=='unknown_until_live_probe'||
     manifest.governance.branch_protection!=='unknown_until_live_probe'||
     manifest.governance.independent_anchor!=='pending_offline_admin_control')
    fail('static inventory must not assert live protection or independent anchoring');
  return {schema_version:1,stores:refs.length,writers:seen.size,
    workflows_checked:workflows.size,
    status:'source-inventory-proven; remote Rulesets require authenticated live probe'};
}
function workflows(root=ROOT){
  const dir=path.join(root,'.github/workflows');
  return new Map(fs.readdirSync(dir).filter(x=>x.endsWith('.yml'))
    .map(x=>['.github/workflows/'+x,read(path.join(dir,x))]));
}
function selfTest(){
  const manifest=data(),sources=workflows(),success=checkInventory(manifest,sources);
  const trusted={GITHUB_REPOSITORY:REPO,GITHUB_REF:'refs/heads/main',
    GITHUB_SHA:'a'.repeat(40)};
  for(const event of ['push','schedule','workflow_dispatch'])
    assert.equal(assertTrustedLiveContext({...trusted,GITHUB_EVENT_NAME:event}),true);
  for(const invalid of [
    {...trusted,GITHUB_EVENT_NAME:'pull_request_target'},
    {...trusted,GITHUB_EVENT_NAME:'push',GITHUB_REF:'refs/heads/feature'},
    {...trusted,GITHUB_EVENT_NAME:'push',GITHUB_REPOSITORY:'attacker/fork'},
    {...trusted,GITHUB_EVENT_NAME:'push',GITHUB_SHA:'main'},
  ]) assert.throws(()=>assertTrustedLiveContext(invalid),/trusted main/);
  assert.equal(success.writers,16);
  const missingPathPolicy=JSON.parse(JSON.stringify(manifest));
  delete missingPathPolicy.stores[0].path_policy;
  assert.throws(()=>checkInventory(missingPathPolicy,sources),/path-policy inventory drift/);
  const forgedPathPolicy=JSON.parse(JSON.stringify(manifest));
  forgedPathPolicy.stores.find(x=>x.ref==='metrics').path_policy.classes[0].kind='projection';
  assert.throws(()=>checkInventory(forgedPathPolicy,sources),/path-policy inventory drift/);
  const extraAllowlist=JSON.parse(JSON.stringify(manifest));
  extraAllowlist.stores.find(x=>x.ref==='agent-store').path_policy.classes.push({
    pattern:'^unauthorized-path',kind:'immutable'});
  assert.throws(()=>checkInventory(extraAllowlist,sources),/path-policy inventory drift/);
  const agentStore=manifest.stores.find(x=>x.ref==='agent-store');
  assert.equal(agentStore.lifecycle,'active');
  const unknownAgentWriter=JSON.parse(JSON.stringify(manifest));
  unknownAgentWriter.stores.find(x=>x.ref==='agent-store').writers[0].workflow=
    '.github/workflows/untrusted-agent-writer.yml';
  assert.throws(()=>checkInventory(unknownAgentWriter,sources),/unclassified active agent-store writer/);
  const missingAgentWriter=JSON.parse(JSON.stringify(manifest));
  missingAgentWriter.stores.find(x=>x.ref==='agent-store').writers.pop();
  assert.throws(()=>checkInventory(missingAgentWriter,sources),/incomplete live agent-store writer roster|unreviewed Controller Store rollout status/);
  const falselyProtectedAgent=JSON.parse(JSON.stringify(manifest));
  falselyProtectedAgent.stores.find(x=>x.ref==='agent-store').rollout_blocker=
    'all requirements passed';
  assert.throws(()=>checkInventory(falselyProtectedAgent,sources),
    /deferred admin proof must be classified honestly/);
  const qualityWriter='.github/workflows/store-agent-dispatch-reconcile.yml';
  for(const [from,to] of [
    ["github.actor == github.repository_owner","true"],
    ["github.ref == 'refs/heads/main'","true"],
    ["github.event_name == 'workflow_run'","true"],
    ["      actions: read","      actions: write"],
    ["node scripts/lib/agent/orchestration/quality-reconcile-selftest.mjs","echo skipped"],
    ["ref: ${{ github.sha }}","ref: ${{ github.event.pull_request.head.sha }}"],
  ]){
    const changed=new Map(sources);
    changed.set(qualityWriter,changed.get(qualityWriter).replace(from,to));
    assert.notEqual(changed.get(qualityWriter),sources.get(qualityWriter));
    assert.throws(()=>checkInventory(manifest,changed),/active agent-store Writer trigger/);
  }
  const incidentWriter='.github/workflows/acceptance-e2e-failure-bug.yml';
  for(const [from,to] of [
    ["github.actor == github.repository_owner","true"],
    ["github.ref == 'refs/heads/main'","true"],
    ["node scripts/e2e-failure-incident.mjs apply","echo skipped"],
    ["branches: [main]","branches: ['*']"],
    ["ref: main","ref: untrusted"],
  ]){
    const changed=new Map(sources);
    changed.set(incidentWriter,changed.get(incidentWriter).replace(from,to));
    assert.notEqual(changed.get(incidentWriter),sources.get(incidentWriter));
    assert.throws(()=>checkInventory(manifest,changed),/active agent-store Writer trigger/);
  }
  const directAgentPush=new Map(sources);
  const agentIngest='.github/workflows/store-agent-development-ingest.yml';
  directAgentPush.set(agentIngest,directAgentPush.get(agentIngest).replace(
    '          node scripts/lib/agent/orchestration/development-ingest.mjs ingest',
    '          git push origin HEAD:agent-store\n          node scripts/lib/agent/orchestration/development-ingest.mjs ingest'));
  assert.notEqual(directAgentPush.get(agentIngest),sources.get(agentIngest));
  assert.throws(()=>checkInventory(manifest,directAgentPush),
    /agent-store writer bypasses bounded CAS/);
  const directAgentPushWithGitC=new Map(sources);
  directAgentPushWithGitC.set(agentIngest,directAgentPushWithGitC.get(agentIngest).replace(
    '          node scripts/lib/agent/orchestration/development-ingest.mjs ingest',
    '          git -C agent-store push origin HEAD:agent-store\n          node scripts/lib/agent/orchestration/development-ingest.mjs ingest'));
  assert.notEqual(directAgentPushWithGitC.get(agentIngest),sources.get(agentIngest));
  assert.throws(()=>checkInventory(manifest,directAgentPushWithGitC),
    /agent-store writer bypasses bounded CAS/);
  // Literal ref detection alone misses direct pushes with runtime-selected
  // refspecs. Preserve the existing Task SHA-leased cleanup exception while
  // rejecting additions that could write ANY ref using an App writer token.
  assert.deepEqual(findDirectGitPushes(
    'git push origin HEAD:${ref}\n'+
    'git -C worktree push origin\n'+
    'if git push origin HEAD:agent-store; then :; fi'
  ).map(x=>x.line),[1,2,3]);
  // A harmless-looking command prefix must not hide a second shell command.
  assert.equal(findDirectGitPushes('echo preparing; git push origin HEAD:${ref}').length,1);
  const variablePush=new Map(sources);
  variablePush.set(agentIngest,variablePush.get(agentIngest).replace(
    '          node scripts/lib/agent/orchestration/development-ingest.mjs ingest',
    '          git push origin "HEAD:${target_ref}"\n          node scripts/lib/agent/orchestration/development-ingest.mjs ingest'));
  assert.notEqual(variablePush.get(agentIngest),sources.get(agentIngest));
  assert.throws(()=>checkInventory(manifest,variablePush),
    /direct git push in privileged Store writer not covered by CAS/);
  const compoundPush=new Map(sources);
  compoundPush.set(agentIngest,compoundPush.get(agentIngest).replace(
    '          node scripts/lib/agent/orchestration/development-ingest.mjs ingest',
    '          echo preparing; git push origin "HEAD:${target_ref}"\n          node scripts/lib/agent/orchestration/development-ingest.mjs ingest'));
  assert.notEqual(compoundPush.get(agentIngest),sources.get(agentIngest));
  assert.throws(()=>checkInventory(manifest,compoundPush),
    /direct git push in privileged Store writer not covered by CAS/);
  // The Case Store exception is confined to one source-verified webhook.
  const caseWakeWriter='.github/workflows/acceptance-case-ingest.yml';
  const caseWakeSource=sources.get(caseWakeWriter);
  assert.match(caseWakeSource,/repository_dispatch:/);
  for(const changed of [
    text=>text.replace('nession-comment-case-ingest','arbitrary-case-wake'),
    text=>text.replace('"Acceptance / Case Smoke"','"Untrusted / arbitrary"'),
    text=>text.replace('"Deploy / Identity"','"Untrusted / arbitrary"'),
    text=>text.replace('github.event.workflow_run.actor.id == 26139217','github.event.workflow_run.actor.id != 0'),
    text=>text.replace("github.event.workflow_run.head_branch == 'main'","github.event.workflow_run.head_branch != ''"),
    text=>text.replace("github.event.workflow_run.path != '.github/workflows/deploy-identity.yml'","github.event.workflow_run.path != ''"),
    text=>text.replace('node trusted/scripts/acceptance-case-ingest.mjs prepare-deployed',
      'node trusted/scripts/acceptance-case-ingest.mjs validate'),
    text=>text.replace('group: acceptance-results-ingest-${{ github.event.workflow_run.id || github.event.client_payload.source_run_id || github.run_id }}-${{ github.event.workflow_run.run_attempt || github.run_attempt }}', 'group: acceptance-results-ingest'),
    text=>text.replace('  cancel-in-progress: false', '  cancel-in-progress: true'),
    text=>text.replace("github.actor == 'github-actions[bot]'","github.actor != ''"),
    text=>text.replace("github.ref == 'refs/heads/main'","github.ref != ''"),
    text=>text.replace('node trusted/scripts/acceptance-case-ingest.mjs prepare-event',
      'node trusted/scripts/acceptance-case-ingest.mjs validate'),
    text=>text.replace('  repository_dispatch:','  workflow_dispatch:'),
  ]) {
    const invalid=new Map(sources);
    invalid.set(caseWakeWriter,changed(caseWakeSource));
    assert.notEqual(invalid.get(caseWakeWriter),caseWakeSource);
    assert.throws(()=>checkInventory(manifest,invalid),/untrusted manual dispatch\/trigger/);
  }
  const identityWakeWriter='.github/workflows/deploy-identity-ingest.yml';
  const identityWakeSource=sources.get(identityWakeWriter);
  for(const changed of [
    text=>text.replace('nession-issue-deployment-ingest','arbitrary-deploy-wake'),
    text=>text.replace('read-identity "$ISSUE_SOURCE_RUN_ID"','trust-run "$ISSUE_SOURCE_RUN_ID"'),
    text=>text.replace('github.event.sender.id == 41898282','github.event.sender.id > 0'),
    text=>text.replace('nession_issue_deployment_evidence','arbitrary-evidence'),
    text=>text.replace('  repository_dispatch:','  workflow_dispatch:'),
  ]) {
    const invalid=new Map(sources);
    invalid.set(identityWakeWriter,changed(identityWakeSource));
    assert.notEqual(invalid.get(identityWakeWriter),identityWakeSource);
    assert.throws(()=>checkInventory(manifest,invalid),/untrusted manual dispatch\/trigger/);
  }
  const unprivilegedWake=new Map(sources);
  unprivilegedWake.set('.github/workflows/acceptance-cases.yml',
    unprivilegedWake.get('.github/workflows/acceptance-cases.yml')
      .replace('    permissions:\n      contents: write\n    steps:\n      - name: Explicitly wake',
        '    permissions:\n      contents: read\n    steps:\n      - name: Explicitly wake'));
  assert.throws(()=>checkInventory(manifest,unprivilegedWake),/untrusted manual dispatch\/trigger/);
  const spoofProducer=new Map(sources);
  spoofProducer.set('.github/workflows/acceptance-cases.yml',
    spoofProducer.get('.github/workflows/acceptance-cases.yml')
      .replace('needs: [execute, execute-macos, execute-macos-self-hosted]', 'needs: []'));
  assert.throws(()=>checkInventory(manifest,spoofProducer),/untrusted manual dispatch\/trigger/);
  const e2eReplayRequest='.github/workflows/e2e-test-replay-request.yml';
  const e2eIngest='.github/workflows/e2e-test-ingest.yml';
  for(const [file,before,after] of [
    [e2eReplayRequest,'contents: read','contents: write'],
    [e2eReplayRequest,'github.actor == github.repository_owner','github.actor != github.repository_owner'],
    [e2eReplayRequest,'github.ref_protected','true'],
    [e2eIngest,'issue-e2e-source-attestation.mjs resolve','issue-e2e-source-attestation.mjs self-test'],
  ]) {
    const invalid=new Map(sources);
    invalid.set(file,invalid.get(file).replace(before,after));
    assert.notEqual(invalid.get(file),sources.get(file));
    assert.throws(()=>checkInventory(manifest,invalid),/E2E Store replay request must be read-only/);
  }
  const directE2EReplay=new Map(sources);
  directE2EReplay.set(e2eIngest,directE2EReplay.get(e2eIngest).replace('  workflow_run:',
    '  workflow_dispatch:\n  workflow_run:'));
  assert.throws(()=>checkInventory(manifest,directE2EReplay),/untrusted manual dispatch\/trigger/);
  const unclassifiedLegacyPush=new Map(sources);
  const caseIngest='.github/workflows/acceptance-case-ingest.yml';
  unclassifiedLegacyPush.set(caseIngest,unclassifiedLegacyPush.get(caseIngest).replace(
    '      - uses: actions/setup-node@v4',
    '      - run: git push origin HEAD:${target_ref}\n      - uses: actions/setup-node@v4'));
  assert.notEqual(unclassifiedLegacyPush.get(caseIngest),sources.get(caseIngest));
  assert.throws(()=>checkInventory(manifest,unclassifiedLegacyPush),
    /direct git push in privileged Store writer not covered by CAS/);
  const taskCleanupPlusPush=new Map(sources);
  const taskIngest='.github/workflows/task-result-ingest.yml';
  taskCleanupPlusPush.set(taskIngest,taskCleanupPlusPush.get(taskIngest).replace(
    '          git -C task-store push --force-with-lease="${ref}:${sha}" origin ":${ref}"',
    '          git -C task-store push --force-with-lease="${ref}:${sha}" origin ":${ref}"\n          git push origin'));
  assert.notEqual(taskCleanupPlusPush.get(taskIngest),sources.get(taskIngest));
  assert.throws(()=>checkInventory(manifest,taskCleanupPlusPush),
    /direct git push in privileged Store writer not covered by CAS/);
  const untrustedExtraCheckout=new Map(sources);
  untrustedExtraCheckout.set(agentIngest,untrustedExtraCheckout.get(agentIngest).replace(
    '      - uses: actions/setup-node@v4',
    '      - uses: actions/checkout@v4\n        with:\n          ref: ${{ github.event.workflow_run.head_sha }}\n      - uses: actions/setup-node@v4'));
  assert.notEqual(untrustedExtraCheckout.get(agentIngest),sources.get(agentIngest));
  assert.throws(()=>checkInventory(manifest,untrustedExtraCheckout),
    /agent-store writer checkout persists credentials/);
  const leakingAgentWriter=new Map(sources);
  const agentWriter='.github/workflows/agent-controller-dispatch.yml';
  leakingAgentWriter.set(agentWriter,leakingAgentWriter.get(agentWriter)
    .replace('persist-credentials: false','persist-credentials: true'));
  assert.throws(()=>checkInventory(manifest,leakingAgentWriter),
    /real agent-store Writer lacks trusted main\/App path/);
  const bootstrapPath='.github/workflows/store-agent-bootstrap.yml';
  const bootstrapSource=sources.get(bootstrapPath);
  for(const [label,mutate] of [
    ['arbitrary-ref manual workflow',s=>s.replace(/^  push:/m,'  workflow_dispatch:\n  push:')],
    ['untrusted branch selection',s=>s.replace('    branches: [main]','    branches: [main, feature]')],
    ['missing trusted checkout',s=>s.replace('ref: ${{ github.sha }}','ref: ${{ github.head_ref }}')],
    ['unscoped writer token',s=>s.replace('permission-contents: write','permission-contents: read')],
    ['inherited checkout credential',s=>s.replace('persist-credentials: false','persist-credentials: true')],
  ]){
    const changed=mutate(bootstrapSource);
    assert.notEqual(changed,bootstrapSource,'fixture must change '+label);
    const candidate=new Map(sources);candidate.set(bootstrapPath,changed);
    assert.throws(()=>checkInventory(manifest,candidate),
      /Agent Store bootstrap must use authenticated main push only/,label);
  }
  const smokePath='.github/workflows/store-app-writer-smoke.yml';
  const smokeSource=sources.get(smokePath);
  for(const [label,mutate] of [
    ['arbitrary-ref App smoke',s=>s.replace(/^  push:/m,'  workflow_dispatch:\n  push:')],
    ['untrusted App smoke branch',s=>s.replace('    branches: [main]','    branches: [main, feature]')],
    ['missing App smoke main guard',s=>s.replace("github.ref == 'refs/heads/main'","github.ref == 'refs/heads/feature'")],
    ['weakened App smoke token',s=>s.replace('permission-contents: write','permission-contents: read')],
  ]){
    const changed=mutate(smokeSource);
    assert.notEqual(changed,smokeSource,'fixture must change '+label);
    const candidate=new Map(sources);candidate.set(smokePath,changed);
    assert.throws(()=>checkInventory(manifest,candidate),
      /App Writer Smoke must use trusted main push only/,label);
  }
  const controllerRequest='.github/workflows/acceptance-agent-controller.yml';
  const controllerWriter='.github/workflows/store-agent-controller-ingest.yml';
  const unsafeControllerRequest=new Map(sources);
  unsafeControllerRequest.set(controllerRequest,unsafeControllerRequest.get(controllerRequest)
    .replace('  contents: read','  contents: write'));
  assert.throws(()=>checkInventory(manifest,unsafeControllerRequest),
    /Controller manual request must be unprivileged/);
  const unsafeControllerActor=new Map(sources);
  unsafeControllerActor.set(controllerRequest,unsafeControllerActor.get(controllerRequest)
    .replaceAll("github.actor == 'BestNathan'","github.actor == 'anyone'"));
  assert.throws(()=>checkInventory(manifest,unsafeControllerActor),
    /Controller manual request must be unprivileged/);
  const unsafeControllerWriter=new Map(sources);
  unsafeControllerWriter.set(controllerWriter,unsafeControllerWriter.get(controllerWriter)
    .replace(/^  workflow_run:$/m,'  workflow_dispatch:'));
  assert.throws(()=>checkInventory(manifest,unsafeControllerWriter),
    /Controller Store ingester is not authenticated/);
  const unsafeBotWake=new Map(sources);
  unsafeBotWake.set(controllerWriter,unsafeBotWake.get(controllerWriter)
    .replace("github.actor == 'github-actions[bot]'","github.actor == 'anyone'"));
  assert.throws(()=>checkInventory(manifest,unsafeBotWake),
    /Controller Store ingester is not authenticated/);
    const unsafeControllerCheckout=new Map(sources);
  unsafeControllerCheckout.set(controllerWriter,unsafeControllerCheckout.get(controllerWriter)
    .replace('          ref: main','          ref: ${{ github.event.workflow_run.head_sha }}'));
  assert.throws(()=>checkInventory(manifest,unsafeControllerCheckout),
    /Controller Store ingester is not authenticated/);

  const bypass=new Map(sources);
  const scenario='.github/workflows/e2e-scenario-ingest.yml';
  bypass.set(scenario,bypass.get(scenario).replace(
    'node trusted/scripts/run-store-cas-push.mjs acceptance-results "${GITHUB_WORKSPACE}/results-repo"',
    'git -C results-repo push origin acceptance-results'));
  assert.throws(()=>checkInventory(manifest,bypass),/bounded CAS Store publisher/);
  const clone=x=>JSON.parse(JSON.stringify(x));
  const unmatched=clone(manifest);
  unmatched.stores.find(x=>x.ref==='metrics').writers.pop();
  assert.throws(()=>checkInventory(unmatched,sources),/unknown privileged Store push/);
  const foreign=clone(manifest);
  foreign.stores.find(x=>x.ref==='task-results').writers[0].source='attacker';
  assert.throws(()=>checkInventory(foreign,sources),/unclassified writer/);
  const metricsWake='.github/workflows/metrics-agent-telemetry.yml';
  const metricsOriginal=sources.get(metricsWake);
  for(const [name,modify] of [
    ['arbitrary repository_dispatch type',x=>x.replace(
      'types: [nession-agent-review-completed, nession-agent-metrics-history-recover, nession-scheduled-metrics-agent-recovery, nession-scheduled-metrics-agent-hourly]','types: [any-event]')],
    ['foreign sender',x=>x.replace(
      "github.event.sender.login == 'github-actions[bot]'",
      "github.event.sender.login == 'attacker'")],
    ['history forged sender',x=>x.replace(
      "          github.event.action == 'nession-agent-metrics-history-recover' &&\n          github.actor == 'github-actions[bot]' &&\n          github.event.sender.login == 'github-actions[bot]')",
      "          github.event.action == 'nession-agent-metrics-history-recover' &&\n          github.actor == 'github-actions[bot]' &&\n          github.event.sender.login == 'attacker')")],
    ['history changed wake action',x=>x.replace(
      "-f event_type=nession-agent-metrics-history-recover",
      "-f event_type=arbitrary-history-wake")],
    ['history forged writer ID',x=>x.replace(
      'client_payload[writer_run_id]=${GITHUB_RUN_ID}',
      'client_payload[writer_run_id]=attacker')],
    ['history recursive sender',x=>x.replace(
      "github.event_name == 'workflow_run' &&\n          steps.persist.outputs.changed != ''",
      "github.event_name == 'repository_dispatch' &&\n          steps.persist.outputs.changed != ''")],
    ['unbound source SHA',x=>x.replace('.head_sha == $sha',
      '.head_sha != $sha')],
    ['untrusted source head',x=>x.replace('ref: main',
      'ref: ${{ github.event.client_payload.ref }}')],
    ['manual branch-selectable trigger',x=>x.replace(
      '  repository_dispatch:', '  workflow_dispatch:\n  repository_dispatch:')],
  ]){
    const mutated=modify(metricsOriginal);
    assert.notEqual(mutated,metricsOriginal,name+' fixture must modify workflow');
    const sourcesCopy=new Map(sources);
    sourcesCopy.set(metricsWake,mutated);
    assert.throws(()=>checkInventory(manifest,sourcesCopy),
      /untrusted manual dispatch\/trigger on privileged Store writer/,name);
  }
  const analyticsPath='.github/workflows/metrics-repository-analytics.yml';
  const analyticsSource=sources.get(analyticsPath);
  for(const [name,modify] of [
    ['branch-selectable analytics dispatch',x=>x.replace(
      '  workflow_run:', '  workflow_dispatch:\n  workflow_run:')],
    ['arbitrary analytics replay source',x=>x.replace(
      'workflows: ["Metrics / Replay Request"]',
      'workflows: ["Untrusted / Job"]')],
    ['missing analytics replay attestation',x=>x.replace(
      '        run: node scripts/metrics-replay-source.mjs authorize',
      '        run: echo skipped')],
    ['unattested analytics wake guard',x=>x.replace(
      "(github.event_name == 'schedule' || github.event_name == 'workflow_run' || (github.event_name == 'repository_dispatch' && github.event.action == 'nession-scheduled-metrics-repository-analytics'))",
      "(github.event_name == 'schedule' || true)")],
    ['unapproved analytics repository_dispatch type',x=>x.replace(
      'types: [nession-scheduled-metrics-repository-analytics]',
      'types: [nession-evil-dispatch]')],
    ['writer permission in analytics collector',x=>x.replace(
      '    permissions:\n      contents: read\n      actions: read\n    outputs:',
      '    permissions:\n      contents: write\n      actions: read\n    outputs:')],
    ['duplicate analytics benchmark',x=>x.replace(
      '      - name: Prepare missing closed days from pinned Git objects',
      '      - run: node scripts/repository-analytics/benchmark.mjs\n      - name: Prepare missing closed days from pinned Git objects')],
    ['duplicate analytics grammar validation',x=>x.replace(
      '      - name: Prepare missing closed days from pinned Git objects',
      '      - run: node --test scripts/repository-analytics/native-parser-check.mjs\n      - name: Prepare missing closed days from pinned Git objects')],
  ]){
    const mutated=modify(analyticsSource);
    assert.notEqual(mutated,analyticsSource,name+' fixture must modify workflow');
    const sourcesCopy=new Map(sources);
    sourcesCopy.set(analyticsPath,mutated);
    assert.throws(()=>checkInventory(manifest,sourcesCopy),/analytics/,name);
  }
  const qualityPath='.github/workflows/ci-quality.yml';
  const qualitySource=sources.get(qualityPath);
  for(const [name,modify] of [
    ['unguarded benchmark',x=>x.replace("if: needs.scope.outputs.analytics == 'true' && github.event_name == 'push' && github.ref == 'refs/heads/main'\n", "if: true\n")],
    ['missing benchmark evidence',x=>x.replace('      - name: Preserve benchmark evidence','      - name: Removed benchmark evidence')],
    ['missing benchmark budget',x=>x.replace('--runs 3','--runs 1')],
  ]){
    const mutated=modify(qualitySource);
    assert.notEqual(mutated,qualitySource,name+' fixture must modify workflow');
    const copy=new Map(sources);copy.set(qualityPath,mutated);
    assert.throws(()=>checkInventory(manifest,copy),/analytics benchmark/,name);
  }
  const downgraded=clone(manifest);
  downgraded.stores.find(x=>x.ref==='metrics').writers[0].app_token.scope='all repositories';
  assert.throws(()=>checkInventory(downgraded,sources),/unclassified App writer/);
  const fallback=new Map(sources);
  const caseWriter='.github/workflows/acceptance-case-ingest.yml';
  fallback.set(caseWriter,fallback.get(caseWriter).replace("legacy) ;;","''|legacy) ;;"));
  assert.throws(()=>checkInventory(manifest,fallback),/missing pinned and scoped App/);
  const appFallback=new Map(sources);
  appFallback.set(caseWriter,appFallback.get(caseWriter)
    .replace("vars.RUN_STORE_WRITER_MODE == 'legacy' && secrets.GITHUB_TOKEN || steps.store_app.outputs.token",
      "vars.RUN_STORE_WRITER_MODE == 'app' && steps.store_app.outputs.token || secrets.GITHUB_TOKEN"));
  assert.throws(()=>checkInventory(manifest,appFallback),/missing pinned and scoped App/);
  const unscoped=new Map(sources);
  const testWriter='.github/workflows/e2e-scenario-ingest.yml';
  unscoped.set(testWriter,unscoped.get(testWriter).replace('permission-contents: write','permission-contents: read'));
  assert.throws(()=>checkInventory(manifest,unscoped),/missing pinned and scoped App/);
  const undeclared=clone(manifest);
  undeclared.stores.push({ref:'private-secrets',lifecycle:'active',writers:[]});
  assert.throws(()=>checkInventory(undeclared,sources),/canonical/);
  const forged=clone(manifest);
  forged.governance.ruleset_enforcement='enforced';
  assert.throws(()=>checkInventory(forged,sources),/must not assert/);
  const replaySource='.github/workflows/metrics-replay-request.yml';
  const replayWriter='.github/workflows/metrics-repository.yml';
  const requestWithWriterToken=new Map(sources);
  requestWithWriterToken.set(replaySource,
    requestWithWriterToken.get(replaySource).replace('contents: read','contents: write'));
  assert.throws(()=>checkInventory(manifest,requestWithWriterToken),
    /privilege-bearing Metrics Replay request/);
  const requestWithWrongActor=new Map(sources);
  requestWithWrongActor.set(replaySource,
    requestWithWrongActor.get(replaySource).replace("github.actor == 'BestNathan'","github.actor == 'anyone'"));
  assert.throws(()=>checkInventory(manifest,requestWithWrongActor),
    /privilege-bearing Metrics Replay request/);
  const requestFromWrongWorkflow=new Map(sources);
  requestFromWrongWorkflow.set(replayWriter,
    requestFromWrongWorkflow.get(replayWriter)
      .replace('workflows: ["Metrics / Replay Request"]','workflows: ["Untrusted / Job"]'));
  assert.throws(()=>checkInventory(manifest,requestFromWrongWorkflow),
    /schedule-or-attested-request/);
  const noAuthorization=new Map(sources);
  noAuthorization.set(replayWriter,
    noAuthorization.get(replayWriter).replace(
      'needs: [authorize-replay, collect]',
      'needs: [collect]'));
  assert.throws(()=>checkInventory(manifest,noAuthorization),
    /schedule-or-attested-request/);
  const bypassAuthorizer=new Map(sources);
  bypassAuthorizer.set(replayWriter,
    bypassAuthorizer.get(replayWriter).replace(
      "needs.authorize-replay.result == 'success'",
      "needs.authorize-replay.result != 'cancelled'"));
  assert.throws(()=>checkInventory(manifest,bypassAuthorizer),
    /schedule-or-attested-request/);
  const ownerAuthRemoved=new Map(sources);
  ownerAuthRemoved.set(replayWriter,
    ownerAuthRemoved.get(replayWriter).replace(
      'node scripts/metrics-replay-source.mjs authorize','echo skipping provenance'));
  assert.throws(()=>checkInventory(manifest,ownerAuthRemoved),
    /schedule-or-attested-request/);
  const manuallyDispatched=new Map(sources);
  const privilegedMetrics='.github/workflows/metrics-repository.yml';
  manuallyDispatched.set(privilegedMetrics,
    manuallyDispatched.get(privilegedMetrics).replace(
      /^  schedule:/m,'  workflow_dispatch:\n  schedule:'));
  assert.throws(()=>checkInventory(manifest,manuallyDispatched),/untrusted manual dispatch\/trigger/);
  const repoDispatched=new Map(sources);
  repoDispatched.set(caseWriter,repoDispatched.get(caseWriter).replace(
    /^  workflow_run:/m,'  repository_dispatch:\n  workflow_run:'));
  assert.throws(()=>checkInventory(manifest,repoDispatched),/untrusted manual dispatch\/trigger/);
  const noTrustedCheckout=new Map(sources);
  noTrustedCheckout.set(caseWriter,noTrustedCheckout.get(caseWriter)
    .replace('          ref: main','          ref: ${{ github.event.workflow_run.head_sha }}'));
  assert.throws(()=>checkInventory(manifest,noTrustedCheckout),/checkout trusted main/);
  const metricsCheckoutLeak=new Map(sources);
  const health='.github/workflows/metrics-repository.yml';
  metricsCheckoutLeak.set(health,metricsCheckoutLeak.get(health)
    .replace('ref: ${{ github.sha }}\n          persist-credentials: false',
      'ref: ${{ github.sha }}\n          persist-credentials: true'));
  assert.throws(()=>checkInventory(manifest,metricsCheckoutLeak),
    /checkout persists credentials/);
  const extraUntrustedCheckout=new Map(sources);
  extraUntrustedCheckout.set(caseWriter,extraUntrustedCheckout.get(caseWriter)
    .replace('      - uses: actions/setup-node@v4',
      '      - uses: actions/checkout@v4\n        with:\n          ref: ${{ github.event.workflow_run.head_sha }}\n      - uses: actions/setup-node@v4'));
  assert.throws(()=>checkInventory(manifest,extraUntrustedCheckout),
    /checkout persists credentials/);
  const noPersistDisabled=new Map(sources);
  noPersistDisabled.set(caseWriter,noPersistDisabled.get(caseWriter)
    .replace('persist-credentials: false','persist-credentials: true'));
  assert.throws(()=>checkInventory(manifest,noPersistDisabled),/checkout persists credentials/);
  const triggerStripped=new Map(sources);
  triggerStripped.set(privilegedMetrics,triggerStripped.get(privilegedMetrics)
    .replace(/^  schedule:/m,'  workflow_dispatch:'));
  assert.throws(()=>checkInventory(manifest,triggerStripped),/untrusted manual dispatch\/trigger/);
  // Unknown privileged workflows are not allowed to quietly gain a
  // dynamic-ref Git Store writer identity outside the canonical inventory.
  const unclassifiedWriter=new Map(sources);
  unclassifiedWriter.set('.github/workflows/unclassified-writer.yml',[
    'name: Unclassified Writer',
    'on:',
    '  push:',
    'permissions:',
    '  contents: write',
    'jobs:',
    '  write:',
    '    steps:',
    '      - run: git push origin "HEAD:${target_ref}"',
    '',
  ].join('\n'));
  assert.throws(()=>checkInventory(manifest,unclassifiedWriter),
    /unclassified direct Git push in privileged Workflow/);
  // #4032: GHCR GitOps deploy, not copy-only ACR, owns the GitOps write token.
  // Inject a rogue push into the actual privileged deployment workflow.
  const unclassifiedDeploy=new Map(sources);
  const deploy='.github/workflows/deploy-staging-ghcr.yml';
  unclassifiedDeploy.set(deploy,unclassifiedDeploy.get(deploy)+
    '\n      - run: git push origin "HEAD:${ref}"\n');
  assert.throws(()=>checkInventory(manifest,unclassifiedDeploy),
    /unclassified direct Git push in privileged Workflow/);
  const appSmokeBypass=new Map(sources);
  const smokeWorkflow='.github/workflows/store-app-writer-smoke.yml';
  appSmokeBypass.set(smokeWorkflow,appSmokeBypass.get(smokeWorkflow).replace(
    '          git -C "$root" push origin "HEAD:${probe}"',
    '          git push origin "HEAD:${target_ref}"'));
  assert.throws(()=>checkInventory(manifest,appSmokeBypass),
    /unclassified direct Git push in privileged Workflow/);
  const appSmokeReassignment=new Map(sources);
  appSmokeReassignment.set(smokeWorkflow,appSmokeReassignment.get(smokeWorkflow).replace(
    '          root="${RUNNER_TEMP}/run-store-smoke"',
    '          probe="refs/heads/acceptance-results"\n          root="${RUNNER_TEMP}/run-store-smoke"'));
  assert.throws(()=>checkInventory(manifest,appSmokeReassignment),
    /unclassified direct Git push in privileged Workflow/);
  const unknownWorkflow=new Map(sources);
  unknownWorkflow.set('.github/workflows/unreviewed.yml',
    'on: push\npermissions:\n  contents: write\njobs:\n  writer:\n    steps:\n      - run: git push origin HEAD:metrics\n');
  assert.throws(()=>checkInventory(manifest,unknownWorkflow),
    /unclassified direct Git push in privileged Workflow/);
  const unsupported=new Map(sources);
  unsupported.delete('.github/workflows/e2e-tests.yml');
  assert.throws(()=>checkInventory(manifest,unsupported),/upstream dependency/);
  assert.deepEqual(findStorePushes('git -C result push origin acceptance-results\n'+
    'git push origin HEAD:metrics').map(x=>x.ref),['acceptance-results','metrics']);
  console.log('Run Store inventory: 4 active refs, 6 legacy plus 6 live agent-store scoped App writers, explicit deferred server authorization, no silent App fallback, negative fixtures passed');
}
function gh(endpoint){
  try{
    return JSON.parse(execFileSync('gh',['api','repos/'+REPO+'/'+endpoint],{
      encoding:'utf8',timeout:30000,maxBuffer:2*1024*1024,
      stdio:['ignore','pipe','pipe'],
    }));
  }catch(e){return {unavailable:true,error_class:'permission-or-api-error',
    status:e.status??null};}
}
export function assertTrustedLiveContext(env){
  if(env.GITHUB_REPOSITORY!==REPO||
     env.GITHUB_REF!=='refs/heads/main'||
     !['push','schedule','workflow_dispatch'].includes(env.GITHUB_EVENT_NAME)||
     !HEX40.test(env.GITHUB_SHA??''))
    fail('live protection audit must run on trusted main source SHA');
  return true;
}
function live(out){
  assertTrustedLiveContext(process.env);
  const inventory=data();
  checkInventory(inventory,workflows());
  const rulesets=gh('rulesets?per_page=100');
  const rows=[];
  for(const store of inventory.stores){
    const branch=gh('branches/'+store.ref);
    const protection=gh('branches/'+store.ref+'/protection');
    rows.push({ref:store.ref,lifecycle:store.lifecycle,
      branch_exists:!branch.unavailable,
      branch_protected:branch.unavailable?null:branch.protected===true,
      protection_endpoint_available:!protection.unavailable,
      protection_error:protection.unavailable?protection.error_class:null,
      // A non-admin caller cannot prove configured permissions by querying
      // only a summary; this is explicitly NOT an enforcement attestation.
      authorization_verified:false});
  }
  const output={schema_version:1,kind:'run_store_governance_observation',
    repo:REPO,source_sha:process.env.GITHUB_SHA,
    action_run_id:process.env.GITHUB_RUN_ID??null,
    observed_at:new Date().toISOString(),
    rulesets_readable:!rulesets.unavailable,
    rulesets:rulesets.unavailable?[]:
      (Array.isArray(rulesets)?rulesets:[]).map(r=>({id:r.id,
        name:r.name,enforcement:r.enforcement,target:r.target})),
    stores:rows,
    verdict:'not-enforced-until-independent-admin-and-authorization-proof'};
  fs.writeFileSync(out,JSON.stringify(output,null,2)+'\n',{flag:'wx'});
  console.log('Run Store governance live snapshot written; no server-side enforcement claimed');
}
const [command,file]=process.argv.slice(2);
if(command==='self-test')selfTest();
else if(command==='check')console.log(JSON.stringify(checkInventory(data(),workflows())));
else if(command==='live'&&file&&path.isAbsolute(file))live(file);
else fail('usage: self-test | check | live ABS_OUTPUT_JSON');
