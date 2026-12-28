"use strict";
(() => {
const $=id=>document.getElementById(id), p=$("product"), modal=$("modal"), form=$("operation");
const esc=v=>String(v??"").replace(/[&<>"']/g,c=>({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c]));
const adapters=["Global","Claude","Codex","AGY"];
const sessions={fix:["devbox","Fix reconnect","devbox-01"],shell:["devbox","zsh","devbox-01"],review:["mac","Review API","macbook"],offline:["offline","Disconnected session","offline-node"],empty:["empty","Empty session","empty-node"]};
const S={kind:"skills",session:"fix",selected:null,depth:false,surface:"workspace",partial:false,op:null,seq:20,search:{skills:"",mcp:""},filter:{skills:"all",mcp:"all"}};
const loc=(kind,a,n)=>kind==="skills"?(a==="Global"||a==="Codex"?"~/.agents/skills/":a==="Claude"?"~/.claude/skills/":"AGY user skills / ")+n+"/":({Global:"Nession MCP definitions",Claude:"~/.claude.json",Codex:"~/.codex/config.toml",AGY:"AGY user MCP configuration"}[a]);
const inst=(id,a,n,kind,mode="Original",from=null,revision=1)=>({id,a,mode,from,path:loc(kind,a,n),revision,managed:mode!=="Original"});
const skill=(id,agent,name,description,a)=>({id,agent,name,description,kind:"skills",instances:[inst(id+"-1",a,name,"skills")],body:"# "+name+"\n\n"+description});
const mcp=(id,agent,name,a,transport,endpoint)=>({id,agent,name,description:transport+" · "+endpoint,kind:"mcp",instances:[inst(id+"-1",a,name,"mcp")],transport,endpoint,args:"",secret:true});
let records=[skill("coding","devbox","coding-standards","Shared engineering conventions","Global"),skill("review","devbox","review-go","Go code review checklist","Claude"),skill("conflict1","devbox","code-review","Claude review rules","Claude"),skill("conflict2","devbox","code-review","Independent global review rules","Global"),skill("browser","devbox","browser-use","Browser automation guide","AGY"),mcp("docs","devbox","docs","Claude","HTTP","https://docs.example.invalid/mcp"),mcp("files","devbox","local-files","Codex","stdio","example-files"),mcp("otherdocs","devbox","docs","AGY","HTTP","https://other.example.invalid/mcp"),skill("swift","mac","swift-review","Swift review conventions","Global"),mcp("remote","mac","remote-docs","Claude","HTTP","https://docs.example.invalid/mcp")];
records[0].instances.push(inst("coding-native","Codex","coding-standards","skills","Native","coding-1"));
const agent=()=>sessions[S.session]?.[0], available=()=>agent()&&agent()!=="offline";
const current=()=>records.find(r=>r.id===S.selected&&r.agent===agent()&&r.kind===S.kind);
const inventory=()=>records.filter(r=>r.agent===agent()&&r.kind===S.kind);
const supported=a=>!(S.partial&&a==="AGY")&&!(agent()==="mac"&&a==="AGY");
const list=()=>inventory().filter(r=>r.instances.some(i=>supported(i.a))&&(S.filter[S.kind]==="all"||r.instances.some(i=>i.a===S.filter[S.kind]&&supported(i.a)))&&[r.name,r.description,...r.instances.map(i=>i.a)].join(" ").toLowerCase().includes(S.search[S.kind].toLowerCase()));
const conflict=r=>inventory().some(x=>x.id!==r.id&&x.name===r.name);
const notify=t=>{$("feedback").textContent=t;$("feedback").hidden=false;$("inspector").textContent=JSON.stringify({event:t,session:S.session,agent:agent(),kind:S.kind,selected:S.selected},null,2)};
const btn=(label,act,id,cls="")=>'<button type="button" class="button '+cls+'" data-action="'+act+'" data-instance="'+esc(id)+'">'+label+'</button>';
function render(){
 const session=sessions[S.session];p.dataset.detail=S.depth?"open":"closed";p.dataset.surface=S.surface;p.dataset.agent=agent()||"none";
 $("session-context").textContent=session?session[1]+" · "+session[2]:"No current Session";
 $("terminal-context").textContent=session?"~/workspace $ · "+session[1]:"No current Session";
 document.querySelectorAll(".session-entry").forEach(b=>{b.classList.toggle("current",b.dataset.session===S.session);b.setAttribute("aria-current",String(b.dataset.session===S.session))});
 $("tab-skills").setAttribute("aria-selected",String(S.kind==="skills"));$("tab-mcp").setAttribute("aria-selected",String(S.kind==="mcp"));
 $("search").placeholder=S.kind==="skills"?"Search skills":"Search MCP servers";$("search").value=S.search[S.kind];$("source").value=S.filter[S.kind];
 $("add").textContent=S.kind==="skills"?"+ Install Skill":"+ Add MCP";$("add").disabled=!available();
 $("ai-area").hidden=S.surface!=="workspace";$("other-surface").hidden=S.surface==="workspace";
 const found=list(), r=current();
 $("app-title").textContent=S.depth&&r?r.name:"AI Resources";
 $("list-count").textContent=!available()?"Unavailable":found.length+" "+(S.kind==="skills"?"Skills":"MCP servers");
 let notice=S.partial?'<div class="notice">AGY adapter unavailable · Other sources are shown.</div>':agent()==="mac"?'<div class="notice">AGY is unsupported on this Agent.</div>':"";
 $("items").innerHTML=!agent()?'<div class="blank">No current Session. Open a Session first.</div>':!available()?'<div class="blank">Session Agent is offline. Inventory unavailable.</div>':notice+(found.length?found.map(x=>'<button class="item" data-item="'+x.id+'" aria-current="'+(x.id===S.selected)+'"><span class="glyph">'+(S.kind==="skills"?"◇":"⟡")+'</span><span class="item-main"><span class="item-name">'+esc(x.name)+'</span><span class="item-meta">'+esc(x.description)+'</span><span class="sources">'+x.instances.filter(i=>supported(i.a)).map(i=>'<span class="tag">'+esc(i.a)+(i.mode==="Original"?" · source":" · "+i.mode)+'</span>').join("")+'</span>'+(conflict(x)?'<span class="item-meta warning">Same name · different resource</span>':'')+'</span></button>').join(""):'<div class="blank">'+(inventory().length?"No matching resources":"No resources in this user scope")+'</div>');
 if(!r||!available()||!found.some(x=>x.id===r.id)){S.depth=false;p.dataset.detail="closed";$("detail").innerHTML='<div class="blank">Select a resource to view locations and actions.</div>';return}
 const root=r.instances.find(i=>i.mode==="Original")||r.instances[0];
 $("detail").innerHTML='<h3>'+esc(r.name)+'</h3><p>'+esc(r.description)+'</p><div class="actions">'+btn("Share","share",root.id,"primary")+'</div>'+(conflict(r)?'<div class="notice warning">Same name, different content. Independent resources are not merged.</div>':'')+'<h4>Sources and locations</h4>'+r.instances.map(i=>'<div class="location"><div class="location-head"><strong>'+esc(i.a)+'</strong><span class="tag">'+esc(i.mode)+'</span></div><p class="mono">'+esc(i.path)+'</p><p>'+ (i.managed?"Nession-managed":"External / discovered")+' · revision '+i.revision+'</p>'+(r.kind==='mcp'?'<p class="mono">'+esc((i.transport??r.transport)+' · '+(i.endpoint??r.endpoint))+'</p>':'')+'<div class="actions">'+(!supported(i.a)?'<span class="warning">Adapter unavailable</span>':i.mode==="Native"?'<span class="muted small">Discovered via Global · no separate file</span>':btn("Edit","edit",i.id)+btn("Share","share",i.id)+btn("Remove","remove",i.id,"danger")+(i.mode==="Copy"?btn("Resync","sync",i.id):""))+'</div></div>').join("")+'<h4>'+(S.kind==="skills"?"SKILL.md / files":"MCP configuration")+'</h4><div class="code-surface mono">'+esc(S.kind==="skills"?r.body+"\n\nFiles: SKILL.md · scripts/ · references/":"transport: "+r.transport+"\nendpoint: "+r.endpoint+"\nargs: "+r.args+"\ncredentials: [masked]\nConfiguration only")+'</div>';
}
function close(){modal.hidden=true;S.op=null;const back=document.querySelector('[data-item="'+S.selected+'"]');(back||$("add")).focus()}
function choose(id){S.selected=id;S.depth=true;$("feedback").hidden=true;render()}
function tab(k){close();S.kind=k;S.selected=null;S.depth=false;render()}
function switchSession(id){close();S.session=id;S.partial=false;S.selected=null;S.depth=false;S.search={skills:"",mcp:""};S.filter={skills:"all",mcp:"all"};render();notify("Session changed")}
function field(label,name,value="",type="text"){return '<label class="field">'+label+'<input name="'+name+'" type="'+type+'" value="'+esc(value)+'" autocomplete="off" required></label>'}
function select(label,name,opts,val){return '<label class="field">'+label+'<select name="'+name+'">'+opts.map(v=>'<option'+(v===val?' selected':'')+'>'+esc(v)+'</option>').join("")+'</select></label>'}
function error(t){$("form-error").textContent=t;$("form-error").hidden=false}
function open(action,id){
 const r=current(), i=r?.instances.find(x=>x.id===id);S.op={action,id,resource:r?.id,agent:agent(),session:S.session,kind:S.kind,phase:"input"}; $("form-error").hidden=true;
 const skill=S.kind==="skills";$("modal-title").textContent=({add:skill?"Install Skill":"Add MCP",edit:skill?"Edit Skill":"Edit MCP",share:"Share "+(skill?"Skill":"MCP"),remove:"Remove location",sync:"Resync copy"})[action];$("modal-subtitle").textContent="Current Session Agent · "+(sessions[S.session]?.[2]||"");$("confirm").textContent=action==="share"?"Preview":action==="remove"?"Confirm removal":"Save";
 let html="";
 if(action==="share"){html='<p>Source: '+esc(i.a)+' · '+esc(r.name)+'</p>'+select("Target","target",adapters.filter(a=>a!==i.a&&supported(a)))+(skill?select("Method","mode",["Auto","Symlink","Copy","Native"]):'<div class="notice">Convert configuration into target native format. Credentials are excluded.</div>');}
 else if(action==="remove"){html='<div class="notice">Remove '+esc(i.a)+' location of '+esc(r.name)+'? '+(i.mode==="Symlink"?"Only the link is removed.":i.mode==="Original"?"Known dependent links or copies block removal.":"Only this instance is removed.")+'</div>';}
 else if(action==="sync"){html='<div class="notice">Copy the latest source into '+esc(i.a)+'. Independent changes will block replacement.</div>';}
 else {html=(action==="add"?select("Source","adapter",adapters.filter(supported)):'<p>Location: '+esc(i.a)+' · '+esc(i.path)+'</p>')+field("Name","name",r&&action==="edit"?r.name:"")+(skill?(action==="add"?field("Git repository","git")+field("Full commit SHA","sha"):'<label class="field">SKILL.md<textarea name="body" required>'+esc(i.body??r.body)+'</textarea></label><div class="notice">'+(i.mode==="Symlink"?"Editing changes the shared original.":i.mode==="Copy"?"Editing changes only this copy.":"Changes affect any native/link references.")+'</div>'):select("Transport","transport",["HTTP","stdio","SSE"],(i?.transport??r?.transport))+field("URL / executable","endpoint",action==="edit"?(i.endpoint??r.endpoint):"")+'<label class="field">Arguments<input name="args" value="'+esc(i?.args??r?.args??"")+'"></label><p>Credentials: masked; existing values are preserved on edit.</p>');}
 $("form-fields").innerHTML=html;modal.hidden=false;$("form-fields").querySelector("input,select,textarea")?.focus();if(!$("form-fields").querySelector("input,select,textarea"))$("cancel").focus();
}
function sharePlan(r,i,target,mode){
 if(!supported(target))return {error:"Target adapter unavailable."};
 const seen=r.instances.find(x=>x.a===target);
 if(seen)return {error:"Already available at target. No duplicate created."};
 if(inventory().some(x=>x.id!==r.id&&x.name===r.name&&x.instances.some(y=>y.a===target)))return {error:"Conflict: target has an independent same-name resource. Cancel or choose another target; no overwrite."};
 if(S.kind==="mcp")return {mode:"Copy",note:"Convert to "+target+" native configuration; credentials excluded."};
 let actual=mode==="Auto"?(target==="Codex"&&i.a==="Global"?"Native":"Symlink"):mode;
 if(actual==="Native"&&!(target==="Codex"&&i.a==="Global"))return {error:"Native discovery is not supported for this source/target fixture. Choose Symlink or Copy."};
 if(target==="Codex"&&i.a!=="Global")return {error:"Share to Global first; this Codex fixture reads .agents/skills."};
 return {mode:actual,note:actual==="Native"?"No file write: Codex discovers the Global directory.":actual==="Symlink"?"Create a link pointing to the original; preserve the source.":"Copy the directory; future sync is explicit."};
}
form.addEventListener("submit",e=>{
 e.preventDefault();let o=S.op;if(!o||o.session!==S.session||o.agent!==agent()||o.kind!==S.kind||!available()){close();return}
 const r=records.find(x=>x.id===o.resource),i=r?.instances.find(x=>x.id===o.id), f=new FormData(form),get=n=>String(f.get(n)??"").trim();
 if(o.action==="share"){
 if(o.phase==="input"){let target=get("target"),plan=sharePlan(r,i,target,get("mode"));if(plan.error)return error(plan.error);o.target=target;o.mode=plan.mode;o.phase="preview";$("form-fields").innerHTML='<div class="notice"><strong>'+esc(i.a)+' → '+esc(target)+'</strong><p>'+esc(plan.mode)+' · '+esc(plan.note)+'</p></div>';$("confirm").textContent="Confirm share";$("form-error").hidden=true;$("confirm").focus();return}
 let plan=sharePlan(r,i,o.target,o.mode);if(plan.error)return error(plan.error);
 let x=inst("i"+(++S.seq),o.target,r.name,r.kind,o.mode,i.id,i.revision);if(o.mode==="Copy"){x.base=i.revision;x.body=i.body??r.body;x.endpoint=i.endpoint??r.endpoint;x.transport=i.transport??r.transport;x.args=i.args??r.args;x.secret=false}r.instances.push(x);
 if(r.kind==="skills"&&o.target==="Global"&&!r.instances.some(k=>k.a==="Codex"))r.instances.push(inst("i"+(++S.seq),"Codex",r.name,r.kind,"Native",x.id,x.revision));
 }else if(o.action==="remove"){if(r.instances.some(k=>k.from===i.id))return error("Cannot remove: shared locations depend on this instance.");r.instances=r.instances.filter(k=>k.id!==i.id);if(!r.instances.length){records=records.filter(x=>x.id!==r.id);S.selected=null;S.depth=false}}
 else if(o.action==="sync"){let src=r.instances.find(k=>k.id===i.from);if(!src)return error("Source unavailable.");if(i.revision!==i.base)return error("Conflict: copy independently modified. No overwrite.");i.revision=src.revision;i.base=src.revision;i.body=src.body??r.body;i.endpoint=src.endpoint??r.endpoint;i.transport=src.transport??r.transport;i.args=src.args??r.args}
 else {
 let name=get("name"),a=o.action==="add"?get("adapter"):i.a;if(!/^[a-zA-Z0-9][\w.-]{0,79}$/.test(name))return error("Invalid name.");
 if(o.action==="edit"&&name!==r.name)return error("Renaming shared identities is not supported in this preview.");
 if(inventory().some(x=>x.id!==r?.id&&x.name===name&&x.instances.some(k=>k.a===a))||o.action==="add"&&inventory().some(x=>x.name===name&&x.instances.some(k=>k.a===a)))return error("Conflict: target already exists.");
 if(S.kind==="skills"&&o.action==="add"&&(!/^https:\/\//.test(get("git"))||!/^[0-9a-f]{40}$/i.test(get("sha"))))return error("Use HTTPS Git source and full 40-character SHA.");
 if(S.kind==="mcp"&&get("transport")!=="stdio"&&!/^https?:\/\//.test(get("endpoint")))return error("Enter an HTTP(S) URL.");
 if(o.action==="add"){let id="new"+(++S.seq),x=S.kind==="skills"?skill(id,agent(),name,"Pinned Git skill",a):mcp(id,agent(),name,a,get("transport"),get("endpoint"));x.instances[0].managed=true;if(S.kind==="skills"&&a==="Global")x.instances.push(inst(id+"-native","Codex",name,"skills","Native",x.instances[0].id));records.push(x);S.selected=id;S.depth=true}
 else {let owner=i;while(owner.mode==="Symlink"&&owner.from){owner=r.instances.find(k=>k.id===owner.from)||owner;if(owner===i)break}owner.revision++;if(S.kind==="skills"){owner.body=get("body");if(owner.mode==="Original")r.body=owner.body;for(const dest of r.instances.filter(k=>k.from===owner.id&&k.mode!=="Copy"))dest.revision=owner.revision}else{owner.endpoint=get("endpoint");owner.args=get("args");owner.transport=get("transport");if(owner.mode==="Original"){r.endpoint=owner.endpoint;r.args=owner.args;r.transport=owner.transport;r.description=r.transport+" · "+r.endpoint}}}
 }
 close();render();notify(o.action==="share"?"Shared to "+o.target:o.action==="remove"?"Location removed":"Changes saved");
});
$("items").onclick=e=>{let el=e.target.closest("[data-item]");if(el)choose(el.dataset.item)};
$("detail").onclick=e=>{let el=e.target.closest("[data-action]");if(el)open(el.dataset.action,el.dataset.instance)};
$("tab-skills").onclick=()=>tab("skills");$("tab-mcp").onclick=()=>tab("mcp");
$("search").oninput=e=>{S.search[S.kind]=e.target.value;S.depth=false;render()};$("source").onchange=e=>{S.filter[S.kind]=e.target.value;S.depth=false;render()};
$("add").onclick=()=>open("add");$("cancel").onclick=close;modal.onclick=e=>{if(e.target===modal)close()};
document.querySelectorAll(".session-entry").forEach(b=>b.onclick=()=>switchSession(b.dataset.session));
$("scenario").onchange=e=>{switchSession(({normal:"fix",review:"review",unmanaged:"fix",partial:"fix"})[e.target.value]||e.target.value);S.partial=e.target.value==="partial";if(e.target.value==="unmanaged")choose("review");render()};
$("app-back").onclick=()=>{if(!modal.hidden)close();else if(S.depth){S.depth=false;render()}else{S.surface="terminal";render()}};
$("terminal").onclick=()=>{S.surface=S.surface==="terminal"?"workspace":"terminal";render()};
$("return-ai").onclick=$("dock-ai").onclick=()=>{S.surface="workspace";render()};
["dock-files","dock-git"].forEach(id=>$(id).onclick=()=>notify("This capability is outside the AI resource preview."));
document.addEventListener("keydown",e=>{if(e.key==="Escape"){if(!modal.hidden)close();else if(S.depth&&p.dataset.experience==="app"){S.depth=false;render()}}if(e.key==="Tab"&&!modal.hidden){let nodes=[...modal.querySelectorAll("button,input,select,textarea")].filter(x=>!x.disabled);if(e.shiftKey&&document.activeElement===nodes[0]){e.preventDefault();nodes.at(-1).focus()}else if(!e.shiftKey&&document.activeElement===nodes.at(-1)){e.preventDefault();nodes[0].focus()}}});
$("review").addEventListener("np:resize",e=>{p.dataset.experience=e.detail.width<600?"app":"web";S.depth=false;close();render()});
render();
})();
