(() => {
'use strict';
const $=id=>document.getElementById(id), product=$('product'), timeline=$('timeline');
const definitions=[['Claude','claude-refactor','claude-7f2'],['Codex','codex-tests','thread-c18'],['AGY','agy-protocol','agy-a32']];
const states=definitions.map(([provider,name,ref],i)=>({provider,name,ref,runtime:'rt-'+(i+1),transport:i===2?'managed_pty':i===0?'native_stream_json':'native_app_server',generation:1,terminalAvailable:i===2,lose:false,decisionInFlight:false,epoch:1,seq:0,seen:0,online:true,control:true,expired:false,busy:false,pending:null,older:false,receipt:0,records:[{id:'u0',kind:'user',text:'Review the conversation adapter and identify missing cases.'},{id:'a0',kind:'assistant',text:'I’ll inspect the existing contract and focus on stable message identity, partial history and recovery.'},{id:'t0',kind:'tool',title:'Read · coding-agent/model.rs',text:'MessageRecord → ordered blocks\nRead completed · 1 file',status:'Completed'},{id:'a1',kind:'assistant',text:'The read model can stay provider-independent while native runtime authority remains with '+provider+'. The next step is to test the event and permission boundaries.'}],events:[],notice:'',timer:null}));
let selected=0,view='native',app=false,follow=true,trace=[];
const state=()=>states[selected];
function record(s,id){return s.records.find(x=>x.id===id)}
function log(s,type){trace.push(s.provider+' epoch='+s.epoch+' seq='+s.seq+' '+type);$('trace').textContent=trace.slice(-35).join('\n')}
function dispatch(s,type,patch){const e={epoch:s.epoch,seq:++s.seq,type,patch};s.events.push(e);log(s,type);if(s.online){s.seen=e.seq;if(s===state())renderRecords()}}
function permitted(s){return s.online&&s.control&&s.transport!=='observation_only'}
function terminalAvailable(s){return s.provider!=='AGY'||s.transport!=='native_acp'}
function attention(s){return s.pending&&record(s,s.pending)}
function renderAttention(){
 const rows=$('attention');rows.replaceChildren();let count=0;
 states.forEach((s,i)=>{const r=attention(s);if(!r)return;count++;
  const b=document.createElement('button');b.className='attention-row';b.dataset.permissionRef=r.id;
  const h=document.createElement('strong'),d=document.createElement('span');h.textContent=s.name;d.textContent=(r.ack?'Acknowledged · ':'')+(r.unknown?'Decision unconfirmed':'Approval required')+' · '+(s.online?'Pending':'Offline');
  b.append(h,d);b.onclick=()=>{choose(i);setView('native');requestAnimationFrame(()=>{const el=[...$('records').children].find(x=>x.dataset.id===r.id);el?.scrollIntoView({block:'center'});el?.focus()})};rows.append(b)
 });$('attention-count').textContent=count;$('attention-section').hidden=!count;
}
function permission(s,id,extra={}){s.pending=id;item(s,id,{kind:'permission',text:'Run the focused conversation tests in the current workspace?',status:'Pending',resolved:false,choices:['Allow once','Deny'],ack:false,unknown:false,fallback:false,revision:1,...extra});dispatch(s,'permission.request '+id,{});if(s===state())refresh();}
function action(label,fn,disabled=false,primary=false){const b=document.createElement('button');b.textContent=label;b.disabled=disabled;if(primary)b.className='primary';b.onclick=fn;return b}
function renderTerminalPrompt(s){
 const el=$('terminal-prompt'),r=attention(s);el.replaceChildren();el.hidden=!r||!terminalAvailable(s);
 if(el.hidden)return;
 const h=document.createElement('strong');h.textContent=r.startup?'Trust this workspace?':'AGY · Approval required';el.append(h);
 const d=document.createElement('div');d.textContent=r.text;el.append(d);
 if(r.unknown){el.append(document.createTextNode('Decision unconfirmed; reconcile before retry.'));return}
 const a=document.createElement('div');a.className='permission-actions';
 for(const choice of r.choices)a.append(action(choice,()=>decision(s,r.id,choice,true,r.revision),!s.online||s.decisionInFlight,choice!=='Deny'));el.append(a);
}
function item(s,id,data){let r=record(s,id);if(r)Object.assign(r,data);else s.records.push({id,...data})}
function renderRecords(clear=false){
 const s=state(), container=$('records'), oldTop=timeline.scrollTop;
 if(clear)container.replaceChildren();
 const ids=new Set(s.records.map(x=>x.id));
 for(const el of [...container.children])if(!ids.has(el.dataset.id))el.remove();
 for(const r of s.records){let el=[...container.children].find(x=>x.dataset.id===r.id);
  if(!el){el=document.createElement('div');el.dataset.id=r.id;el.className='record '+r.kind;container.append(el);
   if(r.kind==='user'){let b=document.createElement('div');b.className='bubble';el.append(b)}
   else if(r.kind==='tool'){let d=document.createElement('details'),sm=document.createElement('summary'),pre=document.createElement('pre');d.append(sm,pre);el.append(d)}
   else if(r.kind==='permission'){let h=document.createElement('strong'),p=document.createElement('div'),a=document.createElement('div');a.className='permission-actions';el.append(h,p,a)}
  }
  if(r.kind==='user')el.firstChild.textContent=r.text;
  else if(r.kind==='assistant')el.textContent=r.text;
  else if(r.kind==='tool'){el.querySelector('summary').textContent=r.title+' · '+r.status;el.querySelector('pre').textContent=r.text}
  else if(r.kind==='permission'){
   el.firstChild.textContent='Permission request · '+r.status;
   el.children[1].textContent=r.text;
   el.tabIndex=-1;el.dataset.permissionRef=r.id;const actions=el.children[2];actions.replaceChildren();
   if(!r.resolved){
    if(r.unknown){actions.append(document.createTextNode('Decision unconfirmed. Reconcile before retrying.'))}
    else if(r.fallback||s.transport==='observation_only'||r.startup){
     if(terminalAvailable(s))actions.append(action('Return to Terminal',()=>setView('terminal'),false));
     else actions.append(document.createTextNode('No interactive terminal for this runtime. Cancel turn or reconnect to recover.'));
    }else for(const choice of r.choices)actions.append(action(choice,()=>decision(s,r.id,choice,false,r.revision),!permitted(s)||s.decisionInFlight,choice!=='Deny'));
    if(!r.ack)actions.append(action('Acknowledge',()=>{r.ack=true;log(s,'attention.acknowledged (permission remains pending)');refresh()},!s.online));
   }
  }
 }
 for(let i=0;i<s.records.length;i++){const el=[...container.children].find(x=>x.dataset.id===s.records[i].id);if(container.children[i]!==el)container.insertBefore(el,container.children[i]||null)}
 $('older').hidden=s.older;
 if(follow)timeline.scrollTop=timeline.scrollHeight;else timeline.scrollTop=oldTop;
 $('jump').hidden=follow;
}
function refresh(){
 const s=state(), can=permitted(s);renderAttention();product.dataset.mode=app?'app':'web';product.dataset.view=view;
 $('workspace').hidden=view!=='native';$('terminal').hidden=view!=='terminal';
 $('app-title').textContent=view==='native'?'Conversation':s.name;
 $('conversation-title').textContent=s.provider+' · Conversation';$('identity').textContent=s.name+' / '+s.ref+' · '+s.runtime+' · '+(s.transport==='managed_pty'?'Managed Terminal':s.transport==='native_acp'?'Headless ACP':s.transport==='observation_only'?'Manual Terminal':s.provider+' native');
 $('terminal-title').textContent=s.name;$('terminal-text').textContent=terminalAvailable(s)?'Session: '+s.name+'\nRuntime: '+s.runtime+'\nConversation: '+s.ref+'\n\n$ '+s.provider.toLowerCase()+'\n'+(s.busy?'Working…':s.pending?'Waiting for permission':'Ready'):'Session shell\n\nThe AGY runtime is headless (ACP). No AGY TUI is attached. Use Conversation for structured approvals.';renderTerminalPrompt(s);
 $('terminal-sessions').hidden=!app;
 $('notice').hidden=!s.notice&&!(!can);$('notice').textContent=!s.online?'Disconnected · last known transcript. Mutations disabled.':!s.control?'Read-only · native control unavailable for this runtime.':s.notice;
 $('prompt').disabled=!can||s.busy||!!s.pending;$('send').disabled=$('prompt').disabled;$('stop').hidden=!s.busy&&!s.pending;$('stop').disabled=!can;
 $('composer-info').textContent=!can?'Native input unavailable':s.pending?'Waiting for your decision':s.busy?'Working…':'Native input · '+s.provider;
 $('composer-state').textContent=!s.online?'Offline':!s.control?'Read-only':s.pending?'Approval required':s.busy?'Streaming':'Ready';
 $('attachment').disabled=true;
 $('fixture-control').textContent=s.control?'Revoke native control':'Restore native control';$('fixture-network').textContent=s.online?'Disconnect':'Reconnect';$('fixture-gap').disabled=s.online;$('fixture-state').textContent=s.provider+' · epoch '+s.epoch+' · cursor '+s.seen;
 $('cap-label').textContent=s.provider+' conversation';$('cap-menu').innerHTML='';
 for(const [k,v] of [['History','Available'],['Submit / cancel',can?'Available':!s.online?'Offline':'Read-only'],['Permission response',can?'When requested':'Blocked'],['Runtime',s.transport],['Attachments','Unsupported'],['Binding','Verified · '+s.ref]]){const row=document.createElement('div');row.className='availability';const a=document.createElement('span'),b=document.createElement('strong');a.textContent=k;b.textContent=v;row.append(a,b);$('cap-menu').append(row)}
 if(s.provider==='AGY'&&s.transport!=='observation_only')$('cap-menu').append(action('Change runtime…',()=>{$('cap-menu').hidden=true;$('mode-panel').hidden=false;$('runtime-mode').value=s.transport;$('mode-error').textContent='';$('mode-confirm').disabled=!permitted(s)&&s.transport!=='observation_only'||!s.online||s.busy||!!s.pending;if($('mode-confirm').disabled)$('mode-error').textContent='Resolve or cancel the current turn before changing runtime.'}));
 for(let i=0;i<states.length;i++)$('sessions').children[i].setAttribute('aria-current',String(i===selected));
 if(s.online)renderRecords();
}
function choose(i){$('mode-panel').hidden=true;selected=i;view='terminal';if(!app)view='native';follow=true;$('prompt').value='';$('cap-menu').hidden=true;$('capabilities').setAttribute('aria-expanded','false');renderRecords(true);refresh()}
for(let i=0;i<states.length;i++){let s=states[i],b=document.createElement('button');b.className='session';b.innerHTML='<strong>'+s.name+'</strong><span class="metadata">'+s.provider+' · HS Mac</span>';b.onclick=()=>choose(i);$('sessions').append(b)}
function setView(v){$('mode-panel').hidden=true;view=v;$('cap-menu').hidden=true;$('capabilities').setAttribute('aria-expanded','false');refresh()}
$('terminal-open').onclick=()=>setView('terminal');$('native-open').onclick=()=>setView('native');$('terminal-sessions').onclick=()=>setView('sessions');$('back').onclick=()=>setView(view==='native'?'terminal':'sessions');
$('capabilities').onclick=()=>{const m=$('cap-menu');m.hidden=!m.hidden;$('capabilities').setAttribute('aria-expanded',String(!m.hidden))};
document.addEventListener('keydown',e=>{if(e.key==='Escape'){$('cap-menu').hidden=true;$('capabilities').setAttribute('aria-expanded','false')}});
document.querySelector('[data-np-root]').addEventListener('np:resize',e=>{app=e.detail.width<600;if(!app&&view==='sessions')view='terminal';refresh()});
timeline.addEventListener('scroll',()=>{follow=timeline.scrollHeight-timeline.clientHeight-timeline.scrollTop<25;$('jump').hidden=follow});
$('jump').onclick=()=>{follow=true;timeline.scrollTop=timeline.scrollHeight;$('jump').hidden=true};
$('older').onclick=()=>{let s=state();if(s.older)return;let oldH=timeline.scrollHeight,top=timeline.scrollTop;follow=false;s.older=true;s.records.unshift({id:'old0',kind:'assistant',text:'Earlier context: existing provider history remains the source of truth.'});renderRecords();timeline.scrollTop=top+timeline.scrollHeight-oldH;refresh()};
$('composer').onsubmit=e=>{e.preventDefault();const s=state(),text=$('prompt').value.trim();if(!text||!permitted(s)||s.busy||s.pending)return;
 const n=++s.receipt,id='r'+n; s.busy=true;s.notice='';$('prompt').value='';follow=true;
 item(s,id+'u',{kind:'user',text});item(s,id+'a',{kind:'assistant',text:''});dispatch(s,'submit.accepted '+id,{});refresh();
 const chunks=['I’ll review the change. ','The canonical records preserve native references, ','and the event cursor protects against replay duplicates. ','I need permission to run the focused verification.'];let pos=0;
 s.timer=setInterval(()=>{if(!s.busy){clearInterval(s.timer);return}let r=record(s,id+'a');r.text+=chunks[pos++];dispatch(s,'content.delta '+id,{});
 if(pos===chunks.length){clearInterval(s.timer);s.busy=false;item(s,id+'t',{kind:'tool',title:'Run · cargo test --lib conversation',text:'Scope: isolated fixture\nAwaiting permission; no execution yet.',status:'Waiting'});permission(s,id+'p');}
 },400);
};
function decision(s,id,choice,terminal=false,revision){if(s!==state()||!s.online||(!terminal&&!permitted(s))||s.pending!==id||s.decisionInFlight)return;const r=record(s,id);if(!r||r.resolved||r.unknown||r.revision!==revision||!r.choices.includes(choice)||(!terminal&&(r.fallback||r.startup)))return;
 s.decisionInFlight=true;r.status='Decision submitted';r.chosen=choice;log(s,'permission.respond '+id+' '+choice);refresh();
 if(s.lose){s.lose=false;r.unknown=true;r.status='Decision unconfirmed';s.decisionInFlight=false;refresh();return}
 setTimeout(()=>resolve(s,r,choice),220);
}
function resolve(s,r,choice){
 if(s.pending!==r.id||r.resolved)return;s.decisionInFlight=false;r.resolved=true;r.unknown=false;r.status=choice==='Deny'||choice==='Exit'?'Denied':'Allowed once';s.pending=null;
 const tool=record(s,r.id.slice(0,-1)+'t');if(tool){tool.status=choice==='Deny'?'Denied':'Completed';tool.text=choice==='Deny'?'No execution: denied by user.':'Mock result: 4 focused checks passed.'}
 item(s,r.id+'answer',{kind:'assistant',text:choice==='Deny'||choice==='Exit'?'No action executed.':'The permission was resolved in the current runtime.'});dispatch(s,'permission.resolved '+choice,{});if(s===state())refresh();else renderAttention();
}
$('stop').onclick=()=>{let s=state();if(!permitted(s)||(!s.busy&&!s.pending))return;s.busy=false;clearInterval(s.timer);if(s.pending){let r=record(s,s.pending);r.resolved=true;r.status='Expired · turn cancelled';s.pending=null;s.decisionInFlight=false}item(s,'stop'+s.receipt,{kind:'assistant',text:'Turn cancelled.'});dispatch(s,'turn.cancelled',{});refresh()};
$('mode-cancel').onclick=()=>{$('mode-panel').hidden=true};
$('mode-confirm').onclick=()=>{const s=state(),mode=$('runtime-mode').value;if(s.provider!=='AGY'||!s.online||s.busy||s.pending||!s.control||s.transport==='observation_only')return;if(mode===s.transport){$('mode-panel').hidden=true;return}log(s,'runtime.exit confirmed; Session preserved');s.transport=mode;s.runtime='rt-3-g'+(++s.generation);log(s,'runtime.resume exact '+s.ref+' '+mode);$('mode-panel').hidden=true;refresh()};
$('fixture-incident').onclick=()=>{choose(2);setView('native');let s=state();if(s.pending)return;s.busy=false;let id='incident'+(++s.receipt);permission(s,id+'p',{text:'File: workspace/crates/nession-protocol/src/contracts/skills/mod.rs',choices:['Allow once','Deny']});log(s,'provider attention + waiting marker correlated to '+s.pending);refresh()};
$('fixture-startup').onclick=()=>{choose(2);setView('native');let s=state();if(s.pending||s.busy||s.transport==='native_acp')return;permission(s,'trust'+(++s.receipt)+'p',{text:'Trust the current workspace directory?',choices:['Trust folder','Exit'],startup:true,fallback:true})};
$('fixture-manual').onclick=()=>{choose(2);setView('native');let s=state();if(s.pending||s.busy)return;s.transport='observation_only';s.runtime='manual-observed';log(s,'manual runtime discovered; observation only');refresh()};
$('fixture-unknown').onclick=()=>{let s=state();if(s.pending){let r=attention(s);r.fallback=true;r.revision++;refresh()}else {let id='fallback'+(++s.receipt);permission(s,id+'p',{text:'Native prompt requires operator attention.',fallback:true})}};
$('fixture-lost').onclick=()=>{state().lose=true;log(state(),'next receipt will be lost');};
$('fixture-refresh').onclick=()=>{let s=state(),r=attention(s);if(r?.unknown&&s.online){log(s,'receipt.reconciled; no second decision');resolve(s,r,r.chosen)}};
$('fixture-stale').onclick=()=>{let s=state(),r=attention(s);if(r){r.resolved=true;r.status='Expired · stale request';s.pending=null;s.decisionInFlight=false;dispatch(s,'permission.expired',{});refresh()}};
$('fixture-control').onclick=()=>{let s=state();s.control=!s.control;dispatch(s,'capability.changed',{});refresh();if(!s.online)for(const b of $('records').querySelectorAll('.permission-actions button'))b.disabled=true};
$('fixture-network').onclick=()=>{let s=state();if(s.online){s.online=false;s.notice='';log(s,'transport.disconnected');for(const b of $('records').querySelectorAll('.permission-actions button'))b.disabled=true;refresh()}else{s.online=true;if(s.expired){s.epoch++;s.seq=0;s.seen=0;s.events=[];s.expired=false;s.notice='Reconnected · fresh snapshot after cursor expiry';log(s,'stream.reset')}else{s.seen=s.seq;s.notice='Reconnected · replay applied without duplicate records';log(s,'stream.replayed')}refresh()}};
$('fixture-gap').onclick=()=>{let s=state();if(!s.online){s.expired=true;log(s,'cursor expired');$('fixture-state').textContent=s.provider+' · replay cursor expired'}};
refresh();
})();
