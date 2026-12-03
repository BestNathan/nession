import {useEffect,useState, type ReactElement} from 'react';
import type {AnalyticsDay, RepositoryAnalytics, RepositoryAnalyticsIndex} from '../../data/types.ts';
const fmt = (n: number | null | undefined) => typeof n === 'number' ? n.toLocaleString('en-US',{maximumFractionDigits:0}) : 'N/A';
import {loadAnalyticsMonth} from './analytics-month.ts';
import {Grid, Hint, Metric, Section} from '../../components/Primitives.tsx';

type Dimension = 'language' | 'purpose' | 'module';

function DayMetrics({day,dimension}: {day: AnalyticsDay; dimension: Dimension}): ReactElement {
  if(day.status!=='partial')return <p className="hint">No measurement for this date ({day.status}).</p>;
  const semantic=day.semantic;
  return <>
    <Hint>Reconstructed main revision: {day.commit} · UTC+8 closed day</Hint>
    <Grid cols="three">
      <Metric label="Tracked entries" value={fmt(day.files)} note="All Git tracked entries"/>
      <Metric label="Physical text lines" value={fmt(day.physical)} note="Includes documentation and configuration"/>
      <Metric label="Blank lines" value={fmt(day.blank)} note="Physical blank lines"/>
      <Metric label="Parsed source lines" value={fmt(semantic?.total.code)} note="Partial parser coverage; not total SLOC"/>
      <Metric label="Comment-only lines" value={fmt(semantic?.total.comment_only)} note="Excludes inline comments"/>
      <Metric label="Unknown lines" value={fmt(semantic?.total.unknown)} note="Never inferred as code"/>
    </Grid>
    {!semantic ? <Hint>Semantic metrics unavailable.</Hint> : <div className="panel" style={{overflowX:'auto'}}>
      <table aria-label={'Line counts by '+dimension}>
        <thead><tr><th scope="col">{dimension}</th><th scope="col">Physical</th><th scope="col">Parsed code</th><th scope="col">Comments</th><th scope="col">Blank</th><th scope="col">Unknown</th></tr></thead>
        <tbody>{semantic[dimension].map(group=><tr key={group.name}>
          <th scope="row">{group.name}</th><td>{fmt(group.physical)}</td><td>{fmt(group.code)}</td><td>{fmt(group.comment_only)}</td><td>{fmt(group.blank)}</td><td>{fmt(group.unknown)}</td>
        </tr>)}</tbody>
      </table>
    </div>}
  </>;
}


function Trend({history}: {history:{date:string;day:AnalyticsDay|undefined}[]}):ReactElement {
  const points=history.map(x=>x.day?.status==='partial'?x.day.physical:null);
  const measured=points.filter((n):n is number=>n!==null&&n!==undefined);
  if(!measured.length)return <Hint>No measured dates in this range.</Hint>;
  const min=Math.min(...measured),max=Math.max(...measured),span=Math.max(1,max-min);
  const x=(i:number)=>24+i*552/Math.max(1,points.length-1);
  const y=(n:number)=>132-(n-min)*100/span;
  let path='',prev=false;
  points.forEach((n,i)=>{if(n==null){prev=false;return;}path+=(prev?' L':' M')+x(i)+','+y(n);prev=true;});
  const maxFlow=Math.max(1,...history.flatMap(r=>[r.day?.additions??0,r.day?.deletions??0]));
  return <div className="panel">
    <h3>Daily repository trend</h3>
    <Hint>Physical text stock · {fmt(min)}–{fmt(max)} lines. Missing dates break the line.</Hint>
    <svg role="img" aria-label="Daily physical text stock trend with missing dates" viewBox="0 0 600 152" style={{width:'100%',maxHeight:190}}>
      <path d="M24 132 H576" fill="none" stroke="currentColor" opacity=".25"/>
      <path d={path} fill="none" stroke="currentColor" strokeWidth="2"/>
      {points.map((n,i)=>n==null?null:<circle key={history[i]?.date??i} cx={x(i)} cy={y(n)} r="3" fill="currentColor"><title>{history[i]?.date}: {fmt(n)}</title></circle>)}
    </svg>
    <Hint>Physical additions (solid) and deletions (outlined) · per-day first-parent flow.</Hint>
    <svg role="img" aria-label="Daily additions and deletions trend" viewBox="0 0 600 112" style={{width:'100%',maxHeight:150}}>
      {history.map((r,i)=>r.day?.status!=='partial'?null:<g key={r.date}>
        <rect x={x(i)-3} y={100-88*(r.day.additions??0)/maxFlow} width="5" height={88*(r.day.additions??0)/maxFlow} fill="currentColor"><title>{r.date}: +{fmt(r.day.additions)}</title></rect>
        <rect x={x(i)+3} y={100-88*(r.day.deletions??0)/maxFlow} width="5" height={88*(r.day.deletions??0)/maxFlow} fill="none" stroke="currentColor"><title>{r.date}: -{fmt(r.day.deletions)}</title></rect>
      </g>)}
    </svg>
  </div>;
}

function Detail({day,dimension}:{day:AnalyticsDay;dimension:Dimension}):ReactElement|null{
  const [language,setLanguage]=useState(''),[purpose,setPurpose]=useState(''),[origin,setOrigin]=useState('');
  const d=day.detail;if(!d)return null;
  const s=d.semantic;
  const rows=s?.cross.filter(g=>(!language||g.language===language)&&(!purpose||g.purpose===purpose)&&(!origin||g.origin===origin))??[];
  const groups=new Map<string,{physical:number;code:number;comment_only:number;blank:number;unknown:number}>();
  for(const row of rows){
    const name=row[dimension],g=groups.get(name)??{physical:0,code:0,comment_only:0,blank:0,unknown:0};
    for(const k of ['physical','code','comment_only','blank','unknown'] as const)g[k]+=row[k];
    groups.set(name,g);
  }
  return <>
    <Grid cols="three">
      <Metric label="Regular files" value={fmt(d.inventory.regular_files)} note={fmt(d.inventory.text)+' text files'}/>
      <Metric label="Non-text entries" value={fmt(day.files===null?null:day.files-d.inventory.text)} note="Binary, links, LFS and unknown"/>
      <Metric label="Daily physical net change" value={fmt(d.stock_delta)} note="Day-end stock delta, not cumulative flow"/>
      <Metric label="Authored SLOC" value={fmt(s?.authored_sloc)} note="Parsed source, excludes generated/vendor"/>
      <Metric label="Source additions" value={fmt(s?.code_additions)} note="Semantic line map, partial coverage"/>
      <Metric label="Source deletions" value={fmt(s?.code_deletions)} note="Semantic line map, partial coverage"/>
      <Metric label="Generated physical lines" value={fmt(s?.generated_physical)} note="Orthogonal to purpose"/>
      <Metric label="Vendor physical lines" value={fmt(s?.vendor_physical)} note="Orthogonal to purpose"/>
      <Metric label="Reclassified lines" value={fmt(s?.reclassified_lines)} note="Unchanged content, changed classification"/>
    </Grid>
    <div className="panel" style={{overflowX:'auto'}}>
      <h3>Files by extension</h3>
      <table aria-label="Files by extension"><thead><tr><th>Extension</th><th>Entries</th><th>Text files</th><th>Physical</th><th>Blank</th></tr></thead>
        <tbody>{d.extensions.map(g=><tr key={g.name}><th scope="row">{g.name}</th><td>{fmt(g.entries)}</td><td>{fmt(g.text_files)}</td><td>{fmt(g.physical)}</td><td>{fmt(g.blank)}</td></tr>)}</tbody>
      </table>
    </div>
    {s&&<div className="panel" style={{overflowX:'auto'}}>
      <h3>Cross-dimensional line counts</h3>
      <label>Language <select aria-label="Filter language" value={language} onChange={e=>setLanguage(e.target.value)}><option value="">All</option>{[...new Set(s.cross.map(x=>x.language))].sort().map(n=><option key={n}>{n}</option>)}</select></label>{' '}
      <label>Purpose <select aria-label="Filter purpose" value={purpose} onChange={e=>setPurpose(e.target.value)}><option value="">All</option>{[...new Set(s.cross.map(x=>x.purpose))].sort().map(n=><option key={n}>{n}</option>)}</select></label>{' '}
      <label>Origin <select aria-label="Filter origin" value={origin} onChange={e=>setOrigin(e.target.value)}><option value="">All</option>{[...new Set(s.cross.map(x=>x.origin))].sort().map(n=><option key={n}>{n}</option>)}</select></label>
      <Hint>Filtered physical lines: {fmt(rows.reduce((n,g)=>n+g.physical,0))} · parse errors: {fmt(s.diagnostics.parse_error)} files · unsupported parsers: {fmt(s.diagnostics.parser_unavailable)} files</Hint>
      <table aria-label="Cross-dimensional line counts"><thead><tr><th>{dimension}</th><th>Physical</th><th>Code</th><th>Comments</th><th>Blank</th><th>Unknown</th></tr></thead>
        <tbody>{[...groups].sort(([a],[b])=>a.localeCompare(b)).map(([name,g])=><tr key={name}><th scope="row">{name}</th><td>{fmt(g.physical)}</td><td>{fmt(g.code)}</td><td>{fmt(g.comment_only)}</td><td>{fmt(g.blank)}</td><td>{fmt(g.unknown)}</td></tr>)}</tbody>
      </table>
    </div>}
  </>;
}

export function RepositoryAnalyticsPanel({analytics,index}: {analytics: RepositoryAnalytics;index?:RepositoryAnalyticsIndex}): ReactElement {
  const [dimension,setDimension]=useState<Dimension>('language');
  const [selected,setSelected]=useState('');
  const [period,setPeriod]=useState(30);
  const earliest=analytics.days[0]?.date ?? '';
  const latest=analytics.days.at(-1);
  const summaryDay=analytics.days.find(d=>d.date===selected)??latest;
  const month=summaryDay?.date.slice(0,7)??'';
  const [loaded,setLoaded]=useState<{index:RepositoryAnalyticsIndex;month:string;days:AnalyticsDay[];error:boolean}|null>(null);
  useEffect(()=>{
    if(!index||!month)return;
    const controller=new AbortController();
    loadAnalyticsMonth(index,month,document.baseURI,controller.signal).then(days=>{if(!controller.signal.aborted)setLoaded({index,month,days,error:false});}).catch(()=>{if(!controller.signal.aborted)setLoaded({index,month,days:[],error:true});});
    return ()=>controller.abort();
  },[index,month]);
  const matching=loaded?.index===index&&loaded?.month===month?loaded:null;
  const day=index?matching?.days.find(d=>d.date===summaryDay?.date)??summaryDay:summaryDay;
  const detailsReady=!index||Boolean(matching&&!matching.error&&matching.days.some(d=>d.date===day?.date));
  // Window is in calendar days, not number of observed records.
  const lastDate=latest?Date.parse(latest.date+'T00:00:00Z'):0;
  const byDate=new Map(analytics.days.map(d=>[d.date,d]));
  const history=latest?Array.from({length:period},(_,i)=>{
    const date=new Date(lastDate-(period-1-i)*86400000).toISOString().slice(0,10);
    return {date,day:byDate.get(date)};
  }).filter(x=>x.date>=earliest):[];
  return <Section kicker="REPOSITORY ANALYTICS" title="Daily repository analytics" hint="Git inventory and semantic preview · UTC+8">
    {analytics.status==='unavailable'||!day ? <Hint>Daily repository analytics unavailable.</Hint> : <>
      <Hint>Partial measurements · reconstructed history, not observed ref updates. Metrics SHA: {analytics.metrics_sha}</Hint>
      <div className="panel">
        <label>Snapshot date <select aria-label="Snapshot date" value={day.date} onChange={e=>setSelected(e.target.value)}>
          {analytics.days.map(d=><option key={d.date} value={d.date}>{d.date}</option>)}
        </select></label>{' '}
        <label>Group by <select aria-label="Group by" value={dimension} onChange={e=>setDimension(e.target.value as Dimension)}>
          <option value="language">Language</option><option value="purpose">Purpose</option><option value="module">Module</option>
        </select></label>
      </div>
      {detailsReady?<><DayMetrics day={day} dimension={dimension}/><Detail key={day.date} day={day} dimension={dimension}/></>:<Hint>{matching?.error?'Daily detail unavailable: month digest or source verification failed.':'Loading verified monthly details…'}</Hint>}
      <Trend history={history}/>
      <div className="panel" style={{overflowX:'auto'}}>
        <h3>Daily physical change history</h3>
        <label>History range <select aria-label="History range" value={period} onChange={e=>setPeriod(Number(e.target.value))}>
          <option value={7}>7 days</option><option value={30}>30 days</option><option value={90}>90 days</option>
        </select></label>
        <Hint>Git first-parent physical additions/deletions, not semantic SLOC churn. Missing days are not zero.</Hint>
        <table aria-label="Daily physical change history">
          <thead><tr><th scope="col">Date</th><th scope="col">Physical</th><th scope="col">Additions</th><th scope="col">Deletions</th><th scope="col">Churn</th></tr></thead>
          <tbody>{history.map(row=><tr key={row.date}><th scope="row">{row.date}</th>{row.day?.status==='partial'?<>
            <td>{fmt(row.day.physical)}</td><td>{fmt(row.day.additions)}</td><td>{fmt(row.day.deletions)}</td><td>{fmt(row.day.churn)}</td>
          </>:<td colSpan={4}>{row.day?.status??'missing'}</td>}</tr>)}</tbody>
        </table>
      </div>
    </>}
  </Section>;
}
