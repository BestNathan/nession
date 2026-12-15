// Strictly allowlisted, read-only public projection. No raw Agent events or private IDs.
import {projectLineage,validateLineageProjection} from './lineage.mjs';
import {validateAgentResultObservations} from './agent-result-observations.mjs';
import {validateAgentStoreReadiness} from './agent-store-readiness.mjs';
import {validatePublicE2E} from './acceptance-e2e.mjs';
const REPO = 'BestNathan/nession';
const GH = 'https://github.com/' + REPO;
const stores = [
  ['metrics', 'Repository and Agent telemetry'],
  ['acceptance-results', 'E2E and Acceptance evidence'],
  ['task-results', 'Verified Task execution records'],
  ['agent-store', 'Durable Agent checkpoints (only when provisioned)'],
];
const roles = new Set(['developer', 'reviewer', 'acceptor', 'auditor']);
function number(value) { return typeof value === 'number' && Number.isFinite(value) && value >= 0 ? value : null; }
// Exclude private network addressing and machine-local paths from text fields.
const PRIVATE_TEXT = /(?:\b(?:10|127)\.(?:\d{1,3}\.){2}\d{1,3}\b|\b192\.168\.(?:\d{1,3}\.)\d{1,3}\b|\b172\.(?:1[6-9]|2\d|3[01])\.(?:\d{1,3}\.)\d{1,3}\b|\b(?:localhost|[a-z0-9.-]+\.internal)\b|\/(?:Users|home|etc|root)\/|[a-z]:\\\\(?:Users|Windows)\\\\|file:\/\/|\b(?:authorization|credential|private.key)\s*[:=])/i;
// Recognize credential-shaped strings by syntax only; no credential values or
// raw Agent inputs are ever needed for the public build.
const SENSITIVE_MARKER = new RegExp('(?:\\bgh[pousr]_|\\bgithub_pat_|\\b(?:sk|rk)-)[A-Za-z0-9_-]{16,}|\\b(?:api[_-]?key|access[_-]?token|password)\\s*[=:]\\s*[^\\s]+','i');
function safeText(value, max = 120) {
  if (typeof value!=='string')return '';
  const clean=value.replace(/<[^>]*>/g, ' ').replace(/[<>\u0000-\u001f\u007f]/g, ' ').replace(/\s+/g, ' ').trim();
  return PRIVATE_TEXT.test(clean)||SENSITIVE_MARKER.test(clean)?'[redacted public text]':clean.slice(0,max);
}
// A build timestamp never turns an old source measurement into a fresh one.
function sourceFreshness(sourceTime, builtAt, hours=8) {
  const source=safeDate(sourceTime), built=safeDate(builtAt);
  if (!source||!built)return {state:'unavailable',age_hours:null};
  const hoursOld=(Date.parse(built)-Date.parse(source))/3600000;
  if (hoursOld < -1/6)return {state:'unavailable',age_hours:null};
  return {state:hoursOld>hours?'stale':'fresh',age_hours:Math.round(Math.max(hoursOld,0)*10)/10};
}
function safeSha(value) { return typeof value === 'string' && /^[a-f0-9]{40}$/.test(value) ? value : null; }
function safeDate(value) { return typeof value === 'string' && !Number.isNaN(Date.parse(value)) ? new Date(value).toISOString() : null; }
const healthKeys=['rust-test-unit','rust-test-integration','rust-coverage','web-test-unit','web-test-integration','web-coverage','e2e-playwright'];
const AVAILABILITY_REASONS=new Set(['verified_sample','no_sample','rejected_or_incomplete_report','discovery_incomplete','not_applicable']);
const APPLICABILITY_STATES=new Set(['current','unchanged','changed','unknown','unavailable']);
const APPLICABILITY_REASONS=new Set(['exact_sha','inputs_unchanged','inputs_changed','contract_changed','loose_or_always_uncertain','unknown_dependency_closure','missing_tree','diff_budget_exceeded','no_sample']);
const OBSERVED_GROUP_KEYS=['unit','integration','e2e','all'];
function publicHealth(snapshot,mainSha) {
  const health={};
  for (const key of healthKeys) {
    const slot=snapshot?.[key],sample=slot?.sample;
    const sha=safeSha(sample?.source_sha),measured_at=safeDate(sample?.measured_at);
    const run_id=Number.isSafeInteger(sample?.run_id)&&sample.run_id>0?sample.run_id:null;
    const verified=sha&&measured_at&&run_id&&sample?.completeness==='complete'&&['success','failure'].includes(sample?.outcome);
    const value=verified?(key.endsWith('coverage')?number(sample?.value?.lines?.rate):number(sample?.value?.total)):null;
    const pass_rate=verified&&!key.endsWith('coverage')?number(sample?.value?.pass_rate):null;
    const skipped=verified&&!key.endsWith('coverage')&&Number.isSafeInteger(sample?.value?.skipped)&&sample.value.skipped>=0?sample.value.skipped:null;
    const valid=verified&&value!==null&&(!key.endsWith('coverage')||value<=1);
    const latest=slot?.latest_attempt;
    const exactMatch=valid&&sha===safeSha(mainSha);
    const rawApp=slot?.applicability?.state;
    const applicability=valid
      ? (exactMatch ? 'current' : (APPLICABILITY_STATES.has(rawApp)&&rawApp!=='current'&&rawApp!=='unavailable' ? rawApp : 'unknown'))
      : 'unavailable';
    const rawAppReason=slot?.applicability?.reason;
    const applicability_reason=valid
      ? (exactMatch ? 'exact_sha' : (APPLICABILITY_REASONS.has(rawAppReason)&&rawAppReason!=='exact_sha'&&rawAppReason!=='no_sample' ? rawAppReason : 'unknown_dependency_closure'))
      : 'no_sample';
    const rawAvailReason=slot?.availability?.reason;
    const availability_reason=valid
      ? 'verified_sample'
      : (AVAILABILITY_REASONS.has(rawAvailReason)&&rawAvailReason!=='verified_sample' ? rawAvailReason : (latest ? 'rejected_or_incomplete_report' : 'no_sample'));
    const age_hours=valid&&number(slot?.age?.hours)!==null?slot.age.hours:null;
    const overdue=valid&&typeof slot?.age?.overdue==='boolean'?slot.age.overdue:null;
    health[key]={
      status:valid?(exactMatch?'fresh':'stale'):'unavailable',
      sha:valid?sha:null,measured_at:valid?measured_at:null,run_id:valid?run_id:null,
      outcome:valid?sample.outcome:null,value:valid?value:null,
      pass_rate:valid&&pass_rate!==null&&pass_rate<=1?pass_rate:null,
      skipped,
      availability_reason,
      applicability,
      applicability_reason,
      age_hours,
      overdue,
      latest_outcome:['success','failure','cancelled','timed_out','neutral','action_required','startup_failure'].includes(latest?.outcome)?latest.outcome:null,
      latest_run_id:Number.isSafeInteger(latest?.run_id)&&latest.run_id>0?latest.run_id:null,
    };
  }
  return health;
}
function publicObservedGroup(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
  if (!['complete','partial','unavailable'].includes(raw.status)) return null;
  const measured=observedCount(raw.measured_domains), expected=observedCount(raw.expected_domains);
  if (measured===null || expected===null || expected<1 || measured>expected) return null;
  const complete=raw.status==='complete'&&measured===expected;
  const partial=raw.status==='partial'&&measured>0&&measured<expected;
  const pass_rate=complete&&raw.pass_rate!==null?number(raw.pass_rate):null;
  if (pass_rate!==null&&pass_rate>1) return null;
  return {
    status:raw.status,
    measured_domains:measured,
    expected_domains:expected,
    mixed_revision:raw.mixed_revision===true,
    total:complete?observedCount(raw.total):null,
    known_subtotal:(complete||partial)?observedCount(raw.known_subtotal):null,
    passed:complete?observedCount(raw.passed):null,
    failed:complete?observedCount(raw.failed):null,
    skipped:complete?observedCount(raw.skipped):null,
    pass_rate,
    oldest_measured_at:safeDate(raw.oldest_measured_at),
    newest_measured_at:safeDate(raw.newest_measured_at),
  };
}
function publicObserved(raw) {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return undefined;
  const out={};
  for (const key of OBSERVED_GROUP_KEYS) {
    const group=publicObservedGroup(raw[key]);
    if (!group) return undefined;
    out[key]=group;
  }
  return out;
}
function canonIssue(entry, type) {
  if (!entry || !Number.isSafeInteger(entry.number) || entry.number <= 0) return null;
  const link = GH + '/' + (type === 'issue' ? 'issues/' : 'pull/') + entry.number;
  // Independent canonical URL, never publish arbitrary API-controlled links.
  return {
    number: entry.number, title: safeText(entry.title) || 'Untitled',
    url: link, state: entry.state === 'open' ? 'open' : 'unknown',
    updated_at: safeDate(entry.updated_at),
  };
}
function list(input, type) {
  if (!Array.isArray(input)) return [];
  return input.filter(x=>type !== 'issue' || !x.pull_request)
    .map(x=>canonIssue(x,type)).filter(Boolean)
    .sort((a,b)=>String(b.updated_at||'').localeCompare(String(a.updated_at||''))||a.number-b.number)
    .slice(0,12);
}
function countIn(obj,key) { return number(obj && obj[key]); }
function timelineReferences(issueId,source){
  const status=source?.status;
  if(!['available','truncated'].includes(status)||!Array.isArray(source?.events))
    return {status:'unavailable',prs:[]};
  const candidates=source.events.slice(0,100);
  const links=new Set();
  for(const e of candidates){
    if(e?.event!=='cross-referenced'||e?.source?.type!=='issue')continue;
    const item=e.source.issue,id=item?.number;
    if(!Number.isSafeInteger(id)||id<=0||item?.repository?.full_name!==REPO||
       !item.pull_request||item.url!== 'https://api.github.com/repos/'+REPO+'/issues/'+id||
       item.html_url!==GH+'/pull/'+id||
       item.pull_request.url!=='https://api.github.com/repos/'+REPO+'/pulls/'+id||
       item.pull_request.html_url!==GH+'/pull/'+id)continue;
    links.add(id);
  }
  const prs=[...links].sort((a,b)=>a-b).slice(0,6).map(number=>({
    number,url:GH+'/pull/'+number,relation:'github_cross_reference',
  }));
  return {status:status==='truncated'||source.events.length>=100?'truncated':'available',prs};
}
// A HEAD-bound review is an observed event, not an overall PR approval verdict.
// Historical APPROVED reviews on older commits must not be shown as current.
function reviewProof(raw, headSha, prNumber) {
  const id=raw?.id;
  if (!Number.isSafeInteger(id) || id<=0 ||
      raw.commit_id!==headSha ||
      raw.pull_request_url!=='https://api.github.com/repos/'+REPO+'/pulls/'+prNumber ||
      raw.html_url!==GH+'/pull/'+prNumber+'#pullrequestreview-'+id ||
      !['APPROVED','CHANGES_REQUESTED','COMMENTED','DISMISSED'].includes(raw.state) ||
      !safeDate(raw.submitted_at))return null;
  return {review_id:id,commit_sha:headSha,state:raw.state.toLowerCase(),
    submitted_at:safeDate(raw.submitted_at),url:GH+'/pull/'+prNumber+'#pullrequestreview-'+id};
}
function prReviewEvidence(pr, source) {
  const sha=safeSha(pr?.head?.sha);
  if(!sha||pr?.head?.repo?.full_name!==REPO||
     !Number.isSafeInteger(pr?.number)||pr.number<=0 ||
     !['available','truncated'].includes(source?.status) ||
     !Array.isArray(source?.items))return {status:'unavailable',latest:null};
  const items=source.items.slice(0,100);
  const latest=items.map(x=>reviewProof(x,sha,pr.number)).filter(Boolean)
    .sort((a,b)=>b.submitted_at.localeCompare(a.submitted_at)||b.review_id-a.review_id)[0]||null;
  return {status:source.status==='truncated'||source.items.length>=100?'truncated':'available',latest};
}

const WORKFLOWS = Object.freeze({
  ci:{name:'CI / Quality Gate',path:'.github/workflows/ci-quality.yml'},
  e2e:{name:'E2E / Tests',path:'.github/workflows/e2e-tests.yml'},
});
function runProof(raw,headSha,key){
  const canonical=WORKFLOWS[key];
  if(!raw||raw.name!==canonical.name||
     raw.path?.replace(/@refs\/heads\/[^\s]+$/,'')!==canonical.path||
     raw.event!=='pull_request'||raw.head_sha!==headSha||
     raw.repository?.full_name!==REPO||raw.head_repository?.full_name!==REPO||
     !Number.isSafeInteger(raw.id)||raw.id<=0||
     !Number.isSafeInteger(raw.run_attempt)||raw.run_attempt<=0||
     !['completed','queued','in_progress'].includes(raw.status))return null;
  const status=raw.status==='completed'&&
    ['success','failure','cancelled','timed_out'].includes(raw.conclusion)
      ? raw.conclusion : raw.status==='completed'?'unavailable':raw.status;
  return {run_id:raw.id,attempt:raw.run_attempt,head_sha:headSha,
    status,updated_at:safeDate(raw.updated_at),
    url:GH+'/actions/runs/'+raw.id};
}
function prWorkflowEvidence(raw,allRuns){
  const head=raw?.head;
  if(!head||head.repo?.full_name!==REPO||!safeSha(head.sha))return {head_sha:null,ci:null,e2e:null};
  const rows=Array.isArray(allRuns)?allRuns.slice(0,100):[];
  const pick=key=>rows.map(r=>runProof(r,head.sha,key)).filter(Boolean)
     .sort((a,b)=>b.run_id-a.run_id||b.attempt-a.attempt)[0]||null;
  return {head_sha:head.sha,ci:pick('ci'),e2e:pick('e2e')};
}

// Per-Issue source-bound Agent run observation; never an implementing-PR join.
// Only an independent exact GitHub Workflow Run match certifies Run identity.
const AGENT_RUN_WORKFLOWS=Object.freeze({
  'issue-audit':{'Agent / Issue Audit':'.github/workflows/issue-audit.yml'},
  'requirement-acceptance':{
    'Acceptance / Orchestrator':'.github/workflows/acceptance-orchestrator.yml',
    'Agent / SC Acceptance':'.github/workflows/agent-sc-acceptance.yml',
  },
  'agent-provider-smoke':{'Agent / Provider Smoke':'.github/workflows/agent-provider-smoke.yml'},
});
function issueAgentObservations(number, source, allRuns) {
  if(!['available','truncated'].includes(source?.status)||!Array.isArray(source?.records))
    return [];
  const actions=Array.isArray(allRuns)?allRuns.slice(0,100):[];
  return source.records.filter(r=>r.issue===number).slice(0,3).map(r=>{
    const workflowPath=AGENT_RUN_WORKFLOWS[r.workflow]?.[r.github_workflow];
    const run=actions.find(x=>x.id===r.run_id);
    const verified=!!(workflowPath && run &&
      run.id===r.run_id && run.run_attempt===r.attempt &&
      run.name===r.github_workflow &&
      run.path?.replace(/@refs\/heads\/[^\s]+$/,'')===workflowPath &&
      run.repository?.full_name===REPO && run.head_repository?.full_name===REPO &&
      run.event===r.event && (!r.target_sha||run.head_sha===r.target_sha));
    return {
      run_id:r.run_id,attempt:r.attempt,workflow:r.workflow,github_workflow:r.github_workflow,
      target_sha:r.target_sha,agent_id:r.agent_id,role:r.role,provider:r.provider,
      tokens_total:r.tokens_total,duration_ms:r.duration_ms,
      observed_at:r.observed_at,verification:verified?'github_run_verified':'not_independently_verified',
      pr_linkage:'unlinked',url:GH+'/actions/runs/'+r.run_id,
    };
  });
}

// Canonical aggregate metrics are not exact-SHA Issue/PR/Agent-Run proofs.
// Strictly allowlist public category names and bounded integer counts.
function observedCount(value) {
  return Number.isSafeInteger(value) && value >= 0 ? value : null;
}
function observedSegments(window, key) {
  const raw = window?.runs?.[key];
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {available:false, items:[]};
  return {
    available:true,
    items:Object.entries(raw)
      .filter(([name,value]) => /^[a-z][a-z0-9_-]{0,47}$/.test(name) && observedCount(value) !== null)
      .map(([name,count]) => ({name,count}))
      .sort((a,b) => b.count-a.count || a.name.localeCompare(b.name))
      .slice(0,12),
  };
}
function observedIssueCount(window, issueNumber) {
  const counts = window?.runs?.by_issue;
  if (!counts || typeof counts !== 'object' || Array.isArray(counts)) return null;
  const key=String(issueNumber);
  return Object.hasOwn(counts,key) ? observedCount(counts[key]) : null;
}
// Public per-Agent totals and Run details are a strictly bounded allowlist from
// canonical agent-metrics.json, not raw telemetry and not a live workflow API.
const PUBLIC_AGENT_ID = /^[a-z][a-z0-9-]{0,62}$/;
const PUBLIC_ROLE = /^(developer|reviewer|acceptor|auditor)$/;
const PUBLIC_TOKEN = /^[a-z0-9][a-z0-9._-]{0,63}$/;
const validCount = v => Number.isSafeInteger(v) && v >= 0;
const validRun = v => Number.isSafeInteger(v) && v > 0;
function agentOutcomeWindow(window) {
  const raw = window?.per_agent;
  const unavailable = {status:'unavailable',unattributed:null,items:[]};
  if(raw?.schema_version!==1 || raw.coverage!=='observed' ||
    !Array.isArray(raw.items)||raw.items.length>24 ||
    !validCount(raw.unattributed)||typeof raw.truncated!=='boolean')return unavailable;
  const seen=new Set();
  const items=[];
  for(const group of raw.items) {
    if(!PUBLIC_AGENT_ID.test(group?.id)||!PUBLIC_ROLE.test(group?.role)||
      !['total','success','failure','cancelled','timed_out','unknown'].every(k=>validCount(group[k]))||
      group.total!==group.success+group.failure+group.cancelled+group.timed_out+group.unknown||
      !Array.isArray(group.recent)||group.recent.length>8)return unavailable;
    const key=group.role+':'+group.id;
    if(seen.has(key))return unavailable;
    seen.add(key);
    const runs=[];
    for(const r of group.recent) {
      if(!validRun(r?.run_id)||!validRun(r.attempt) ||
        !PUBLIC_TOKEN.test(r.workflow) ||
        !['success','failure','cancelled','timed_out','unknown'].includes(r.outcome) ||
        (r.issue!==null&&!validRun(r.issue))||
        !PUBLIC_TOKEN.test(r.provider)||
        !safeDate(r.observed_at)||
        (r.duration_ms!==null&&!validCount(r.duration_ms)))return unavailable;
      runs.push({
        run_id:r.run_id,attempt:r.attempt,workflow:r.workflow,
        issue:r.issue,outcome:r.outcome,provider:r.provider,
        observed_at:safeDate(r.observed_at),duration_ms:r.duration_ms,
        url:GH+'/actions/runs/'+r.run_id,
      });
    }
    items.push({
      id:group.id,role:group.role,
      total:group.total,success:group.success,failure:group.failure,
      cancelled:group.cancelled,timed_out:group.timed_out,unknown:group.unknown,
      recent:runs,
    });
  }
  return {status:raw.truncated?'truncated':'available',
    unattributed:raw.unattributed,items};
}
function rosterFrom(registry, agentWindow) {
  const known = registry && typeof registry.instances === 'object' && registry.instances || {};
  const usage = agentWindow?.runs?.by_agent_id || {};
  return Object.entries(known).filter(([id,item])=>
    /^[a-z0-9][a-z0-9-]{0,62}$/.test(id) &&
    item && roles.has(item.role)
  ).slice(0,40).map(([id,item])=>({
    id, role:item.role, provider:safeText(item.provider,32)||'unavailable',
    // The summary only observes IDs with records. No record is not an observed zero.
    observed_7d: Object.hasOwn(usage,id) ? number(usage[id]) : null,
  })).sort((a,b)=>a.role.localeCompare(b.role)||a.id.localeCompare(b.id));
}
// Keep the public activity lists OPEN-only while making a small, independently
// attested historical source discoverable after its implementing PR merges.
// Only the separate original Worker/Publisher/Writer verifier may supply these
// historical records; mutable Store/GitHub titles are never a trusted join.
export function lineageLookupScope(issues,pulls,attested){
 const activeIssues=list(issues,'issue').map(x=>x.number);
 const activePulls=list(pulls,'pr').map(x=>({number:x.number,
   head_sha:pulls.find(p=>p.number===x.number)?.head?.sha}));
 const historical=['verified','truncated'].includes(attested?.status)&&
   Array.isArray(attested?.records)?attested.records:[];
 if(historical.length>4)return null;
 const historicalIssues=new Set(),historicalPrs=new Map();
 for(const row of historical){
   if(!Number.isSafeInteger(row?.issue)||row.issue<1||
      !Number.isSafeInteger(row?.pr_number)||row.pr_number<1||
      !safeSha(row.pr_head_sha))return null;
   const prior=historicalPrs.get(row.pr_number);
   if(prior&&prior!==row.pr_head_sha)return null; // ambiguous PR HEAD
   historicalIssues.add(row.issue);historicalPrs.set(row.pr_number,row.pr_head_sha);
 }
 const issueNumbers=[...historicalIssues,...activeIssues.filter(n=>!historicalIssues.has(n))]
   .slice(0,12);
 const historicalPulls=[...historicalPrs].map(([number,head_sha])=>({number,head_sha}));
 return {issueNumbers,pulls:[...historicalPulls,
   ...activePulls.filter(x=>!historicalPrs.has(x.number))].slice(0,12)};
}
export function makeProjection({ repository, repositoryAnalytics, repositoryAnalyticsIndex, agent, registry, issues, pulls, workflowRuns, issueTimelines, prReviews, issueRunSource, acceptanceE2E, agentStoreSource, lineageEvidence, agentResultObservations, refs={}, storeMeta={}, meta={} }) {
  const r = [2,3,4].includes(repository?.schema_version) ? repository : null;
  const a = agent?.schema_version === 1 && agent?.kind === 'agent_metrics_aggregate' ? agent : null;
  const current = r?.repository || {}, efficiency = r?.efficiency || {};
  const aw = a?.windows?.['7d'] || {};
  const aw30 = a?.windows?.['30d'] || {};
  const tok = aw?.tokens?.total || {}, tool=aw?.tools||{}, cost=aw?.cost_usd?.charged || {},
    duration=aw?.duration_ms||{};
  const lineageScope=lineageLookupScope(issues,pulls,lineageEvidence);
  const record = (name,purpose)=>{
    const v=refs[name], m=storeMeta[name]||{};
    return {
      name, purpose,
      state: v?.state === 'present' && safeSha(v.sha) ? 'present' : v?.state === 'missing' ? 'missing' : 'unavailable',
      sha: safeSha(v?.sha),
      url:GH+'/tree/'+name,
      // Safe bounded facts from a read-only public ref. A missing measurement
      // stays null; a truncated tree is never presented as a complete count.
      updated_at: safeDate(m.updated_at),
      freshness: sourceFreshness(m.updated_at, meta.generated_at),
      records: number(m.records),
      truncated: m.truncated === true,
    };
  };
  return {
    schema_version:1,
    generated_at: safeDate(meta.generated_at) || new Date(0).toISOString(),
    source: {
      repository:REPO,
      main_sha:safeSha(meta.main_sha),
      metrics_sha:safeSha(meta.metrics_sha),
      acceptance_results_sha:safeSha(meta.acceptance_results_sha),
      issues_status:Array.isArray(issues)?'available':'unavailable',
      pulls_status:Array.isArray(pulls)?'available':'unavailable',
      workflow_runs_status:Array.isArray(workflowRuns)?'available':'unavailable',
    },
    repository: {
      ...(repositoryAnalytics === undefined ? {} : {analytics:repositoryAnalytics}),
      ...(repositoryAnalyticsIndex === undefined ? {} : {analytics_index:repositoryAnalyticsIndex}),
      available:!!r,
      ...([3,4].includes(r?.schema_version)?{health:publicHealth(r.health,meta.main_sha)}:{}),
      ...(r?.schema_version===4&&publicObserved(current.tests?.observed)?{observed:publicObserved(current.tests.observed)}:{}),
      sha:safeSha(r?.commit_sha),
      generated_at:safeDate(r?.generated_at),
      freshness:sourceFreshness(r?.generated_at,meta.generated_at),
      current: {
        loc:countIn(current.source,'loc'),
        files:countIn(current.source,'files'),
        tests:countIn(current.tests,'total'),
        rust_coverage:number(current.coverage?.rust?.lines?.rate),
        web_coverage:number(current.coverage?.web?.lines?.rate),
        protocol_units:countIn(current.protocols?.units,'total'),
        unit_pass:number(current.execution?.unit?.pass_rate),
      },
      efficiency: {
        commits_7d:countIn(efficiency.commits,'last_7d'),
        additions_7d:countIn(efficiency.source_churn,'additions'),
        deletions_7d:countIn(efficiency.source_churn,'deletions'),
        merged_7d:countIn(efficiency.pull_requests,'merged_7d'),
        open_issues:countIn(efficiency.issues,'open'),
        open_prs:countIn(efficiency.pull_requests,'open')
      },
    },
    agents: {
      available:!!a,
      generated_at:safeDate(a?.generated_at),
      freshness:sourceFreshness(a?.generated_at,meta.generated_at),
      roster:rosterFrom(registry,aw),
      outcomes: { '7d':agentOutcomeWindow(aw), '30d':agentOutcomeWindow(aw30) },
      distribution: {
        '7d': {providers:observedSegments(aw,'by_provider'), workflows:observedSegments(aw,'by_workflow')},
        '30d': {providers:observedSegments(aw30,'by_provider'), workflows:observedSegments(aw30,'by_workflow')},
      },
      summary: {
        runs_7d:countIn(aw.runs,'total'),
        runs_30d:countIn(aw30.runs,'total'),
        tokens_7d:number(tok.total),
        tokens_observed_runs:number(tok.observed_runs),
        duration_7d:number(duration.total),
        duration_observed_runs:number(duration.observed_runs),
        duration_avg_7d:number(duration.avg),
        tools_7d:number(tool.total),
        tools_observed_runs:number(tool.observed_runs),
        cost_7d:cost.observed_runs > 0 ? number(cost.total) : null,
        cost_observed_runs:number(cost.observed_runs),
      },
    },
    work: {
      issues_status:Array.isArray(issues)?'available':'unavailable',
      pulls_status:Array.isArray(pulls)?'available':'unavailable',
      workflow_runs_status:Array.isArray(workflowRuns)?'available':'unavailable',
      agent_run_source:['available','truncated'].includes(issueRunSource?.status)?issueRunSource.status:'unavailable',
      lineage:projectLineage({issueNumbers:lineageScope?.issueNumbers,
        pulls:lineageScope?.pulls,
        attested:lineageScope?lineageEvidence:null}),
      acceptance_e2e:acceptanceE2E||{status:'unavailable',source_sha:null,records:[]},
      agent_store_readiness:validateAgentStoreReadiness(agentStoreSource||
        {status:'unavailable',sha:null,url:GH+'/tree/agent-store'}),
      agent_result_observations:validateAgentResultObservations(agentResultObservations||
        {status:'unavailable',source_ref_sha:null,records:[],truncated:false}),
      issues:list(issues,'issue').map(x=>({
        ...x, observed_agent_runs_7d:observedIssueCount(aw,x.number),
        pr_references:timelineReferences(x.number,issueTimelines?.[String(x.number)]),
        agent_runs:issueAgentObservations(x.number,issueRunSource,workflowRuns),
      })),
      pulls:list(pulls,'pr').map(x=>{
        const source=Array.isArray(pulls)?pulls.find(p=>p.number===x.number):null;
        return {...x,workflow:prWorkflowEvidence(source,workflowRuns),review:prReviewEvidence(source,prReviews?.[String(x.number)])};
      }),
    },
    // Inventory only refs that actually exist; absence is not an inventory row.
    evidence:{ stores:stores.map(([name,purpose])=>record(name,purpose)).filter(x=>x.state==='present') },
  };
}
// Only exported public contract keys are permitted. This is a release gate,
// independent of the read-only producer's allowlisting.
function allowedFields(item,keys,where) {
  if (!item||typeof item!=='object'||Array.isArray(item))throw Error('invalid public '+where);
  for (const key of Object.keys(item))
    if(!keys.includes(key))throw Error('disallowed public field '+where+'.'+key);
}
function checkFreshness(item) {
  allowedFields(item,['state','age_hours'],'freshness');
  if(!['fresh','stale','unavailable'].includes(item.state)||
     (item.age_hours!==null&&(!Number.isFinite(item.age_hours)||item.age_hours<0)))
    throw Error('invalid metric freshness');
}
import {validateAnalyticsProjection} from './repository-analytics.mjs';
import {validateAnalyticsIndex} from './analytics-shards.mjs';
export function validateProjection(p) {
  if (p?.schema_version !== 1 || p?.source?.repository !== REPO || !safeDate(p.generated_at)) throw new Error('invalid public projection');
  if (!Array.isArray(p.agents?.roster) || !Array.isArray(p.evidence?.stores)) throw new Error('missing sections');
  // Schema is constructed by an allowlist. These keys would imply an accidental raw-data leak.
  allowedFields(p,['schema_version','generated_at','source','repository','agents','work','evidence'],'root');
  allowedFields(p.source,['repository','main_sha','metrics_sha','acceptance_results_sha','issues_status','pulls_status','workflow_runs_status'],'source');
  allowedFields(p.repository,['available','sha','generated_at','freshness','current','efficiency','analytics','analytics_index','health','observed'],'repository');
  allowedFields(p.agents,['available','generated_at','freshness','roster','outcomes','distribution','summary'],'agents');
  allowedFields(p.work,['issues_status','pulls_status','workflow_runs_status','agent_run_source','lineage','acceptance_e2e','agent_store_readiness','agent_result_observations','issues','pulls'],'work');
  validateLineageProjection(p.work.lineage);
  validateAgentStoreReadiness(p.work.agent_store_readiness);
  validateAgentResultObservations(p.work.agent_result_observations);
  const observed=p.work.agent_result_observations;
  if(observed.status!=='unavailable'&&
     (p.work.agent_store_readiness.status!=='present_unverified'||
      observed.source_ref_sha!==p.work.agent_store_readiness.sha||
      observed.records.some(r=>!p.work.issues.some(x=>x.number===r.issue))))
    throw Error('Agent Store observations do not match pinned source/scope');
  // Readiness of an orphan ref is never a verified causal producer.
  if(p.work.agent_store_readiness.status==='empty'&&p.work.lineage.edges.length)
    throw Error('empty Agent Store cannot provide verified lineage');
  validatePublicE2E(p.work.acceptance_e2e);
  if(p.work.acceptance_e2e.status!=='unavailable'&&
     p.work.acceptance_e2e.source_sha!==p.source.acceptance_results_sha)
    throw Error('E2E source checkout SHA mismatch');
  allowedFields(p.evidence,['stores'],'evidence');
  allowedFields(p.repository.current,['loc','files','tests','rust_coverage','web_coverage','protocol_units','unit_pass'],'repository.current');
  if(p.repository.health!==undefined){
    allowedFields(p.repository.health,healthKeys,'repository.health');
    for(const key of healthKeys){
      const x=p.repository.health[key];
      allowedFields(x,['status','sha','measured_at','run_id','outcome','value','pass_rate','skipped','availability_reason','applicability','applicability_reason','age_hours','overdue','latest_outcome','latest_run_id'],'repository.health metric');
      if(!['fresh','stale','unavailable'].includes(x.status)||
         (x.status==='unavailable'?[x.sha,x.measured_at,x.run_id,x.outcome,x.value,x.pass_rate,x.skipped,x.age_hours,x.overdue].some(v=>v!==null):
           !safeSha(x.sha)||!safeDate(x.measured_at)||!Number.isSafeInteger(x.run_id)||x.run_id<=0||
           !['success','failure'].includes(x.outcome)||number(x.value)===null||
           (key.endsWith('coverage')&&x.value>1)||
           (x.status==='fresh'&&x.sha!==p.source.main_sha))||
         (x.pass_rate!==null&&(number(x.pass_rate)===null||x.pass_rate>1))||
         (x.skipped!==null&&!validCount(x.skipped))||
         !AVAILABILITY_REASONS.has(x.availability_reason)||
         !APPLICABILITY_STATES.has(x.applicability)||
         !APPLICABILITY_REASONS.has(x.applicability_reason)||
         (x.age_hours!==null&&number(x.age_hours)===null)||
         (x.overdue!==null&&typeof x.overdue!=='boolean')||
         (x.latest_run_id!==null&&(!Number.isSafeInteger(x.latest_run_id)||x.latest_run_id<=0))||
         (x.latest_outcome!==null&&!['success','failure','cancelled','timed_out','neutral','action_required','startup_failure'].includes(x.latest_outcome)))
        throw Error('invalid public repository health metric');
    }
  }
  if(p.repository.observed!==undefined){
    allowedFields(p.repository.observed,OBSERVED_GROUP_KEYS,'repository.observed');
    for(const key of OBSERVED_GROUP_KEYS){
      const g=p.repository.observed[key];
      allowedFields(g,['status','measured_domains','expected_domains','mixed_revision','total','known_subtotal','passed','failed','skipped','pass_rate','oldest_measured_at','newest_measured_at'],'repository.observed group');
      if(!['complete','partial','unavailable'].includes(g.status)||
         !validCount(g.measured_domains)||!validCount(g.expected_domains)||g.expected_domains<1||g.measured_domains>g.expected_domains||
         typeof g.mixed_revision!=='boolean'||
         (g.status==='complete'&&(g.measured_domains!==g.expected_domains||!validCount(g.total)||!validCount(g.known_subtotal)||!validCount(g.passed)||!validCount(g.failed)||!validCount(g.skipped)))||
         (g.status==='partial'&&(g.total!==null||g.pass_rate!==null||!validCount(g.known_subtotal)))||
         (g.status==='unavailable'&&(g.total!==null||g.known_subtotal!==null||g.pass_rate!==null))||
         (g.pass_rate!==null&&(number(g.pass_rate)===null||g.pass_rate>1)))
        throw Error('invalid public repository observed aggregate');
    }
  }
  allowedFields(p.repository.efficiency,['commits_7d','additions_7d','deletions_7d','merged_7d','open_issues','open_prs'],'repository.efficiency');
  allowedFields(p.agents.summary,['runs_7d','runs_30d','tokens_7d','tokens_observed_runs','duration_7d','duration_observed_runs','duration_avg_7d','tools_7d','tools_observed_runs','cost_7d','cost_observed_runs'],'agents.summary');
  allowedFields(p.agents.distribution,['7d','30d'],'agents.distribution');
  for(const period of ['7d','30d']){
    allowedFields(p.agents.distribution[period],['providers','workflows'],'distribution');
    for(const key of ['providers','workflows']){
      const segment=p.agents.distribution[period][key];
      allowedFields(segment,['available','items'],'distribution segment');
      if(!Array.isArray(segment.items)||segment.items.length>12)throw Error('unbounded public distribution');
      segment.items.forEach(x=>allowedFields(x,['name','count'],'distribution entry'));
    }
  }
  allowedFields(p.agents.outcomes,['7d','30d'],'Agent outcome windows');
  for(const period of ['7d','30d']) {
    const window=p.agents.outcomes[period];
    allowedFields(window,['status','unattributed','items'],'Agent outcome window');
    if(!['available','truncated','unavailable'].includes(window.status) ||
       !Array.isArray(window.items)||window.items.length>24 ||
       (window.status==='unavailable' && (window.items.length||window.unattributed!==null)) ||
       (window.status!=='unavailable'&&!validCount(window.unattributed)))
      throw Error('invalid per-Agent public coverage');
    const ids=new Set();
    for(const a of window.items) {
      allowedFields(a,['id','role','total','success','failure','cancelled','timed_out','unknown','recent'],'Agent outcome');
      const key=a.role+':'+a.id;
      if(!PUBLIC_ROLE.test(a.role)||!PUBLIC_AGENT_ID.test(a.id)||ids.has(key)||
         !['total','success','failure','cancelled','timed_out','unknown'].every(k=>validCount(a[k]))||
         a.total!==a.success+a.failure+a.cancelled+a.timed_out+a.unknown ||
         !Array.isArray(a.recent)||a.recent.length>8)throw Error('invalid per-Agent counts');
      ids.add(key);
      for(const run of a.recent) {
        allowedFields(run,['run_id','attempt','workflow','issue','outcome','provider','observed_at','duration_ms','url'],'Agent Run');
        if(!validRun(run.run_id)||!validRun(run.attempt)||
           !PUBLIC_TOKEN.test(run.workflow)||!PUBLIC_TOKEN.test(run.provider)||
           !['success','failure','cancelled','timed_out','unknown'].includes(run.outcome)||
           (run.issue!==null&&!validRun(run.issue))||
           !safeDate(run.observed_at)||
           (run.duration_ms!==null&&!validCount(run.duration_ms))||
           run.url!==GH+'/actions/runs/'+run.run_id)
          throw Error('invalid public Agent Run');
      }
    }
  }
  p.agents.roster.forEach(x=>allowedFields(x,['id','role','provider','observed_7d'],'Agent roster'));
  p.evidence.stores.forEach(x=>{
    allowedFields(x,['name','purpose','state','sha','url','updated_at','freshness','records','truncated'],'store');
    checkFreshness(x.freshness);
    if(x.records!==null&&(!Number.isSafeInteger(x.records)||x.records<0))throw Error('invalid store record count');
    if(typeof x.truncated!=='boolean')throw Error('invalid store truncation flag');
    if(x.updated_at!==null&&!safeDate(x.updated_at))throw Error('invalid store update time');
  });
  if(p.repository.analytics!==undefined)validateAnalyticsProjection(p.repository.analytics,p.source.metrics_sha);
  if(p.repository.analytics_index!==undefined){
    if(p.repository.analytics!==undefined)throw Error('duplicate analytics projections');
    validateAnalyticsIndex(p.repository.analytics_index,p.source.metrics_sha);
  }
  checkFreshness(p.repository.freshness);
  checkFreshness(p.agents.freshness);
  if(!Array.isArray(p.work.issues)||p.work.issues.length>12||
     !Array.isArray(p.work.pulls)||p.work.pulls.length>12||
     p.agents.roster.length>40||p.evidence.stores.length>4)
    throw Error('unbounded public data');
  const issueFields=['number','title','url','state','updated_at','observed_agent_runs_7d','pr_references','agent_runs'];
  if(!['available','truncated','unavailable'].includes(p.work.agent_run_source))
    throw Error('invalid Issue Agent source status');
  const prFields=['number','title','url','state','updated_at','workflow','review'];
  for(const item of p.work.issues){
    allowedFields(item,issueFields,'issue');
    allowedFields(item.pr_references,['status','prs'],'issue references');
    if(!Array.isArray(item.agent_runs)||item.agent_runs.length>3)
      throw Error('unbounded public Agent runs');
    if(p.work.agent_run_source==='unavailable' && item.agent_runs.length)
      throw Error('unavailable Agent source cannot produce runs');
    for(const r of item.agent_runs){
      allowedFields(r,['run_id','attempt','workflow','github_workflow','target_sha','agent_id','role','provider','tokens_total','duration_ms','observed_at','verification','pr_linkage','url'],'Issue Agent event');
      if(!Number.isSafeInteger(r.run_id)||r.run_id<=0||!Number.isSafeInteger(r.attempt)||r.attempt<=0||
         !Object.hasOwn(AGENT_RUN_WORKFLOWS,r.workflow)||
         !Object.hasOwn(AGENT_RUN_WORKFLOWS[r.workflow],r.github_workflow)||
         (r.target_sha!==null&&!safeSha(r.target_sha))||
         (r.agent_id!==null&&!/^[a-z][a-z0-9-]{0,62}$/.test(r.agent_id))||
         (r.role!==null&&!['developer','reviewer','acceptor','auditor'].includes(r.role))||
         (r.provider!==null&&!/^[a-z][a-z0-9_-]{0,31}$/.test(r.provider))||
         !safeDate(r.observed_at)||
         !['github_run_verified','not_independently_verified'].includes(r.verification)||
         r.pr_linkage!=='unlinked'||r.url!==GH+'/actions/runs/'+r.run_id||
         [r.tokens_total,r.duration_ms].some(n=>n!==null&&(!Number.isSafeInteger(n)||n<0)))
        throw Error('invalid Issue Agent source evidence');
    }
    if(!Array.isArray(item.pr_references.prs)||item.pr_references.prs.length>6)
      throw Error('unbounded public Issue links');
  }
  for(const item of p.work.pulls)allowedFields(item,prFields,'PR');
  for(const item of p.work.issues){
    item.pr_references.prs.forEach(ref=>allowedFields(ref,['number','url','relation'],'Issue PR source'));
  }
  for(const item of p.work.pulls){
    allowedFields(item.review,['status','latest'],'PR review');
    if(!['available','truncated','unavailable'].includes(item.review.status))throw Error('invalid review source status');
    if(item.review.status==='unavailable'&&item.review.latest!==null)
      throw Error('unavailable review source cannot certify an event');
    if(item.review.latest!==null){
      const review=item.review.latest;
      allowedFields(review,['review_id','commit_sha','state','submitted_at','url'],'PR review event');
      if(!Number.isSafeInteger(review.review_id)||review.review_id<=0||
        !['approved','changes_requested','commented','dismissed'].includes(review.state)||
        !safeDate(review.submitted_at) ||
        !safeSha(review.commit_sha)||review.commit_sha!==item.workflow.head_sha||
        review.url!==GH+'/pull/'+item.number+'#pullrequestreview-'+review.review_id)
          throw Error('invalid exact-HEAD review proof');
    }
    allowedFields(item.workflow,['head_sha','ci','e2e'],'PR workflow');
    for(const key of ['ci','e2e'])if(item.workflow[key]!==null)
      allowedFields(item.workflow[key],['run_id','attempt','head_sha','status','updated_at','url'],'workflow Run');
  }
  let serializedBytes=0;
  const scan=(data,key='')=>{
    if(data===null||data===undefined)return;
    if(typeof data==='number'&&(!Number.isFinite(data)||data<0))
      throw Error('invalid public metric');
    if(typeof data==='string'){
      serializedBytes+=Buffer.byteLength(data);
      if(serializedBytes>128*1024)throw Error('public projection exceeds release limit');
      if(PRIVATE_TEXT.test(data)||SENSITIVE_MARKER.test(data))throw Error('private field value in public projection');
      if(key==='url'&&!/^https:\/\/github\.com\/BestNathan\/nession\/(?:issues\/[1-9]\d*|pull\/[1-9]\d*|actions\/runs\/[1-9]\d*|pull\/[1-9]\d*#pullrequestreview-[1-9]\d*|tree\/(?:metrics|acceptance-results|task-results|agent-store))$/.test(data))
        throw Error('untrusted public URL');
    } else if(Array.isArray(data))data.forEach(x=>scan(x,key));
    else if(typeof data==='object'){
      for(const [name,value] of Object.entries(data)){
        if(/^(?:prompt|transcript|checkpoint_bytes|tool_arguments|tool_results|auth_token|secret|private_key|env|session_id|hostname)$/i.test(name))
          throw Error('private field in projection');
        scan(value,name);
      }
    }
  };
  scan(p);
  return p;
}
