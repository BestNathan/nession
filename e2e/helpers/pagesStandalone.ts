// Standalone built-Pages origin for browser tests. Never serves the product
// web/. Playwright exercises the actual Vite-compiled artifact from pages/dist;
// only the public data projections are replaced with deterministic fixtures.
import {createServer} from 'node:http';
import {readFile,stat} from 'node:fs/promises';
import {resolve,join,sep} from 'node:path';
const cwd=process.cwd();
const root=resolve(cwd,cwd.endsWith('/e2e')?'../pages':'pages');
const dist=resolve(process.env.PAGES_E2E_DIST||join(root,'dist'));
const MIME:Record<string,string>={
 '.html':'text/html; charset=utf-8','.js':'text/javascript; charset=utf-8',
 '.css':'text/css; charset=utf-8','.svg':'image/svg+xml','.json':'application/json',
 '.woff2':'font/woff2','.woff':'font/woff','.png':'image/png',
};
function safePath(rootDir:string,pathname:string):string|null{
 let decoded:string;
 try{decoded=decodeURIComponent(pathname);}catch{return null;}
 if(!decoded||decoded.includes('\0')||decoded.includes('\\'))return null;
 const relative=decoded.replace(/^\/+/,'');
 const absolute=resolve(rootDir,relative);
 if(absolute!==rootDir&&!absolute.startsWith(rootDir+sep))return null;
 return absolute;
}
const fixture={
 schema_version:1,generated_at:'2026-10-14T12:00:00Z',
 source:{repository:'BestNathan/nession',main_sha:'a'.repeat(40),metrics_sha:'b'.repeat(40),acceptance_results_sha:'c'.repeat(40)},
 repository:{available:true,sha:'a'.repeat(40),generated_at:'2026-10-14T12:00:00Z',freshness:{state:'stale',age_hours:10},current:{loc:250000,files:1200,tests:3000,rust_coverage:.85,web_coverage:.9,protocol_units:70,unit_pass:1},efficiency:{commits_7d:20,additions_7d:50,deletions_7d:12,merged_7d:5,open_issues:2,open_prs:1}},
 agents:{available:true,generated_at:'2026-10-14T12:00:00Z',freshness:{state:'unavailable',age_hours:null},outcomes:{
    '7d':{status:'available',unattributed:2,items:[{
      id:'dev-qwen-01',role:'developer',total:3,success:1,failure:1,
      cancelled:1,timed_out:0,unknown:0,recent:[
        {run_id:12345,attempt:2,workflow:'agent-develop',issue:2720,
          outcome:'failure',provider:'claude-code',observed_at:'2026-10-14T12:00:00Z',
          duration_ms:4200,url:'https://github.com/BestNathan/nession/actions/runs/12345'},
        {run_id:12345,attempt:1,workflow:'agent-develop',issue:2720,
          outcome:'success',provider:'claude-code',observed_at:'2026-10-14T11:00:00Z',
          duration_ms:2500,url:'https://github.com/BestNathan/nession/actions/runs/12345'},
      ],
    }]},
    '30d':{status:'available',unattributed:3,items:[{
      id:'dev-qwen-01',role:'developer',total:3,success:1,failure:1,
      cancelled:1,timed_out:0,unknown:0,recent:[
        {run_id:12345,attempt:2,workflow:'agent-develop',issue:2720,
          outcome:'failure',provider:'claude-code',observed_at:'2026-10-14T12:00:00Z',
          duration_ms:4200,url:'https://github.com/BestNathan/nession/actions/runs/12345'},
      ],
    }]},
  },distribution:{
    '7d':{providers:{available:true,items:[{name:'cursor',count:2},{name:'claude-code',count:1}]},workflows:{available:true,items:[{name:'issue-audit',count:3}]}},
    '30d':{providers:{available:true,items:[{name:'cursor',count:10},{name:'claude-code',count:4}]},workflows:{available:true,items:[{name:'issue-audit',count:14}]}}
  },roster:[{id:'dev-qwen-01',role:'developer',provider:'claude-code',observed_7d:3},{id:'review-cursor-01',role:'reviewer',provider:'cursor',observed_7d:null}],summary:{runs_7d:3,runs_30d:14,tokens_7d:45000,tokens_observed_runs:2,duration_7d:5100,duration_observed_runs:2,duration_avg_7d:2550,tools_7d:20,tools_observed_runs:3,cost_7d:null,cost_observed_runs:0}},
 work:{issues_status:'available',pulls_status:'available',agent_run_source:'available',
   agent_store_readiness:{status:'empty',sha:'d'.repeat(40),url:'https://github.com/BestNathan/nession/tree/agent-store'},
   lineage:{schema_version:1,status:'unavailable',edges:[],truncated:false},
   acceptance_e2e:{status:'available',source_sha:'c'.repeat(40),records:[
     {issue:1782,id:'pages-overview',result:'Pass',run_id:42,attempt:1,
      target_sha:'a'.repeat(40),url:'https://github.com/BestNathan/nession/actions/runs/42'},
     {issue:1782,id:'pages-evidence',result:'Fail',run_id:42,attempt:1,
      target_sha:'a'.repeat(40),url:'https://github.com/BestNathan/nession/actions/runs/42'}
   ]},issues:[{number:1782,title:'<img src=x onerror=alert(1)>',url:'https://github.com/BestNathan/nession/issues/1782',state:'open',observed_agent_runs_7d:2,updated_at:'2026-10-14T12:00:00Z',
   agent_runs:[{run_id:81,attempt:2,workflow:'requirement-acceptance',github_workflow:'Acceptance / Orchestrator',target_sha:'a'.repeat(40),
    agent_id:'review-cursor-01',role:'acceptor',provider:'cursor',tokens_total:1200,duration_ms:3400,
    observed_at:'2026-10-14T12:00:00Z',verification:'github_run_verified',pr_linkage:'unlinked',
    url:'https://github.com/BestNathan/nession/actions/runs/81'}],pr_references:{status:'available',prs:[{number:1787,url:'https://github.com/BestNathan/nession/pull/1787',relation:'github_cross_reference'}]}}],pulls:[{number:1787,title:'Pages MVP',url:'https://github.com/BestNathan/nession/pull/1787',state:'open',updated_at:'2026-10-14T12:00:00Z',workflow:{head_sha:'a'.repeat(40),ci:{run_id:42,attempt:1,status:'success',url:'https://github.com/BestNathan/nession/actions/runs/42'},e2e:null},review:{status:'available',latest:{review_id:89,commit_sha:'a'.repeat(40),state:'changes_requested',submitted_at:'2026-10-14T12:00:00Z',url:'https://github.com/BestNathan/nession/pull/1787#pullrequestreview-89'}}}]},
 evidence:{stores:[{name:'metrics',purpose:'Repository and Agent telemetry',state:'present',sha:'b'.repeat(40),url:'https://github.com/BestNathan/nession/tree/metrics',updated_at:'2026-10-14T12:00:00Z',freshness:{state:'fresh',age_hours:0},records:42,truncated:false}]}
};
// Minimal source-pinned Knowledge projection for isolated Pages browser tests.
// All URLs are public canonical GitHub links; no product Web or provider runtime.
const knowledge={
 schema_version:1,status:'available',
 source:{branch:'knowledge',sha:'c'.repeat(40),generated_at:'2026-11-03T06:00:00Z'},
 topics:['engineering','terminal'],categories:['knowledge','provenance','terminal'],
 articles:[
  {path:'topics/engineering/knowledge-provenance.md',title:'Knowledge provenance',
   description:'How project knowledge retains authoritative source links.',
   topic:'engineering',categories:['knowledge','provenance'],status:'verified',
   updated_at:'2026-11-02T12:00:00Z',
   sources:['https://github.com/BestNathan/nession/issues/2358'],
   body:'## Source-bound decisions\n\nRead the [Terminal routing](../terminal/terminal-routing.md) article.\n\n' +
     'Evidence remains traceable to GitHub sources.'},
  {path:'topics/terminal/terminal-routing.md',title:'Terminal routing',
   description:'The terminal transport and rendering responsibilities.',
   topic:'terminal',categories:['terminal'],status:'candidate',
   updated_at:'2026-11-01T12:00:00Z',
   sources:['https://github.com/BestNathan/nession/issues/2487'],
   body:'## Terminal boundaries\n\nKeep the terminal resize policy stable.'},
 ],
 changes:[
  {at:'2026-11-02T12:00:00Z',action:'update',title:'Knowledge provenance',
   path:'topics/engineering/knowledge-provenance.md',
   reason:'Clarify canonical evidence linkage.',
   source:'https://github.com/BestNathan/nession/issues/2358'},
  {at:'2026-11-01T12:00:00Z',action:'create',title:'Terminal routing',
   path:'topics/terminal/terminal-routing.md',
   reason:'Capture the transport boundary.',
   source:'https://github.com/BestNathan/nession/issues/2487'},
 ],
};

// Browser fixtures show one source-backed release introduction per field.
// Contract v1/v2 remains a separate typed protocol selector.
const request={alias:'StatusRequest',shape:{type:'object',properties:{
  session:{type:'string'}}},fields:[{path:'session',variant:'',type:'string',required:true,
    description:'Session identity',since:null,since_status:'unknown'}]};
const response={alias:'StatusResponse',shape:{type:'object',properties:{
  status:{type:'string'},snapshot:{type:'string'}}},fields:[
   {path:'status',variant:'state=ok',type:'string',required:true,
     description:'Repository status',since:'0.36.0',since_status:'verified'},
   {path:'snapshot',variant:'state=ok',type:'string',required:true,
     description:'Snapshot token',since:null,since_status:'unreleased'}
  ]};
const documents={
 schema_version:4,status:'available',generated_at:'2026-11-10T10:00:00Z',
 source:{repository:'BestNathan/nession',branch:'main',sha:'a'.repeat(40),
   source_version:'0.35.0'},
 definitions:{},
 releases:[{version:'0.35.0',tag:'v0.35.0',sha:null,status:'unavailable'},
  {version:'0.36.0',tag:'v0.36.0',sha:'b'.repeat(40),status:'available'}],
 protocols:[
  {id:'git.status',owner:'git',wires:['git.status'],
    versions:[{version:1,request,response},{version:2,request,response}]},
  {id:'server.session.create',owner:'core',wires:['server.session.create'],
    versions:[{version:1,request:{...request,alias:'SessionCreateRequest'},response:null}]}
 ]
};

// Browser fixture for the independent, source-only workflow definitions UI.
const topology={
 schema_version:1,
 source:{repository:'BestNathan/nession',main_sha:'a'.repeat(40),generated_at:'2026-10-20T12:00:00Z'},
 groups:[
  {id:'intake',label:'01 / Intake',detail:'Issue auditing'},
  {id:'agent',label:'02 / Agent execution',detail:'Trusted reconciliation'},
  {id:'quality',label:'03 / Quality & E2E',detail:'Independent tests'},
  {id:'acceptance',label:'04 / Acceptance',detail:'Source verification'},
  {id:'evidence',label:'05 / Stores & metrics',detail:'Custody and telemetry'},
  {id:'delivery',label:'06 / Delivery',detail:'Publication'},
 ],
 nodes:[
  {id:'ci-quality',name:'CI / Quality Gate',group:'quality',description:'Revision gates',
   triggers:['pull_request','push'],
   url:'https://github.com/BestNathan/nession/blob/'+'a'.repeat(40)+'/.github/workflows/ci-quality.yml'},
  {id:'acceptance-orchestrator',name:'Acceptance / Orchestrator',group:'acceptance',
   description:'Evidence-backed acceptance',triggers:['pull_request_target','workflow_run'],
   url:'https://github.com/BestNathan/nession/blob/'+'a'.repeat(40)+'/.github/workflows/acceptance-orchestrator.yml'},
  {id:'agent-issue-audit',name:'Agent / Issue Audit',group:'intake',
   description:'Issue audit only, not direct Developer dispatch',triggers:['issues','workflow_dispatch'],
   url:'https://github.com/BestNathan/nession/blob/'+'a'.repeat(40)+'/.github/workflows/agent-issue-audit.yml'},
 ],
 edges:[{from:'ci-quality',to:'acceptance-orchestrator',kind:'workflow_run'}],
};
export function pagesFixtureData(options:{historicalLineage?:boolean;repositoryAnalytics?:boolean}={}):Record<string,unknown>{
 // Closed historical Issue/PR are NOT in the active OPEN lists; only
 // independently source-attested public lineage edges may make them reachable.
 const base=options.historicalLineage?{...fixture,work:{...fixture.work,
   agent_store_readiness:{status:'present_unverified',sha:'d'.repeat(40),
     url:'https://github.com/BestNathan/nession/tree/agent-store'},
   lineage:{schema_version:1,status:'verified',source_ref_sha:'d'.repeat(40),
     truncated:false,edges:[{issue:3001,pr_number:3017,pr_head_sha:'e'.repeat(40),
       role:'developer',agent_id:'dev-qwen-01',run_id:42488022265,attempt:1,
       action_id:'f'.repeat(64),slice_id:null,
       verification:'authenticated_at_attestation',
       source_ref_sha:'d'.repeat(40),
       source_url:'https://github.com/BestNathan/nession/actions/runs/42488022265'}]}}
 }:fixture;
 const selected=options.repositoryAnalytics?{...base,repository:{...base.repository,analytics:{schema_version:1,status:'partial',metrics_sha:'b'.repeat(40),series:'semantic-history-preview-v1',days:[
  {date:'2026-10-12',status:'partial',commit:'a'.repeat(40),physical:6,files:1,blank:1,additions:6,deletions:0,churn:6,semantic:{total:{physical:6,code:3,comment_only:1,blank:1,unknown:1,inline_comment:0},language:[{name:'Rust',physical:6,code:3,comment_only:1,blank:1,unknown:1,inline_comment:0}],purpose:[{name:'test',physical:6,code:3,comment_only:1,blank:1,unknown:1,inline_comment:0}],module:[{name:'crates/nession-agent',physical:6,code:3,comment_only:1,blank:1,unknown:1,inline_comment:0}]}},
  {date:'2026-10-14',status:'partial',commit:'c'.repeat(40),physical:8,files:2,blank:1,additions:3,deletions:1,churn:4,semantic:{total:{physical:8,code:4,comment_only:1,blank:1,unknown:2,inline_comment:0},language:[{name:'TypeScript',physical:8,code:4,comment_only:1,blank:1,unknown:2,inline_comment:0}],purpose:[{name:'gate',physical:8,code:4,comment_only:1,blank:1,unknown:2,inline_comment:0}],module:[{name:'scripts',physical:8,code:4,comment_only:1,blank:1,unknown:2,inline_comment:0}]}}
 ]}}}:base;
 const mcp={schema_version:2,status:'available',semantic_sha256:'f'.repeat(64),protocol_versions:['2025-03-26','2026-07-28'],source:{repository:'BestNathan/nession',branch:'main',sha:'a'.repeat(40)},upstream:{stable:{version:'2026-07-28',sha:'c'.repeat(40),changelog_blob_sha:'d'.repeat(40),changelog_sha256:'e'.repeat(64),
    release_url:'https://github.com/modelcontextprotocol/modelcontextprotocol/releases/tag/2026-07-28',
    source_url:'https://github.com/modelcontextprotocol/modelcontextprotocol/blob/'+'c'.repeat(40)+'/docs/specification/2026-07-28/changelog.mdx',
    previous_version:'2025-11-25',highlights:['Stateless core']}},tools:[{name:'nession_server_list_agents',description:'List agents',inputSchema:{type:'object',properties:{}},outputSchema:{type:'object',required:['agents'],properties:{agents:{type:'array',description:'Registered Agents',items:{type:'object',properties:{agent_id:{type:'string',description:'Canonical Agent ID'}}}}}}}]};
 return {
  '/data/site.json':selected,'/data/workflows.json':topology,
  '/data/knowledge.json':knowledge,'/data/mcp.json':mcp,
  '/data/documents.json':documents,
  // The compiled UI always probes the pinned prototype catalog. An empty
  // valid public manifest keeps this route independent and observable.
  '/prototypes/manifest.json':{schema_version:1,
    source:{branch:'prototype',sha:'b'.repeat(40)},entries:[]},
 };
}
// Serve either the compiled Pages artifact or an immutable baseline source
// tree with the exact same deterministic public data projections.
export async function startPagesServer({filesRoot,data}:{filesRoot:string;data:Record<string,unknown>}){
 const server=createServer(async(req,res)=>{
  const raw=(req.url||'/').split('?')[0];
  if(!raw.startsWith('/')){res.writeHead(400);res.end();return;}
  // Serve both the publication root and the documented /nession/ subpath.
  const path=raw.startsWith('/nession/')?raw.slice('/nession'.length):raw==='/nession'?'/':raw;
  if(Object.hasOwn(data,path)){
   res.writeHead(200,{'content-type':'application/json','cache-control':'no-cache'});
   res.end(JSON.stringify(data[path]));return;
  }
  const file=path==='/'||path===''?'index.html':path.replace(/^\/+/,'');
  const absolute=safePath(filesRoot,file);
  if(!absolute){res.writeHead(400);res.end();return;}
  try{
   const info=await stat(absolute);
   if(!info.isFile()){res.writeHead(404);res.end();return;}
   const content=await readFile(absolute);
   const extension=absolute.slice(absolute.lastIndexOf('.'));
   res.writeHead(200,{'content-type':MIME[extension]||'application/octet-stream'});
   res.end(content);
  }catch{res.writeHead(404);res.end();}
 });
 await new Promise<void>((done,fail)=>{server.once('error',fail);server.listen(0,'127.0.0.1',done);});
 const port=server.address();if(!port||typeof port==='string')throw new Error('missing fixture port');
 return {origin:'http://127.0.0.1:'+port.port,close:()=>new Promise<void>((done,fail)=>{
  // A browser may leave an HTTP request or keep-alive connection active.
  // server.close() alone waits indefinitely for active connections and can
  // turn an already-passing Pages assertion into a 30s flaky test timeout.
  // This server belongs exclusively to this test fixture: after ceasing to
  // accept new requests, terminate its remaining HTTP connections.
  server.close(e=>e?fail(e):done());
  server.closeAllConnections();
 })};
}
export async function startPagesFixture(options:{historicalLineage?:boolean;repositoryAnalytics?:boolean}={}){
 return startPagesServer({filesRoot:dist,data:pagesFixtureData(options)});
}
