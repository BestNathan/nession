import {useState, type ReactElement} from 'react';
import type {AnalyticsDay, RepositoryAnalytics} from '../../data/types.ts';
const fmt = (n: number | null | undefined) => typeof n === 'number' ? n.toLocaleString('en-US',{maximumFractionDigits:0}) : 'N/A';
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

export function RepositoryAnalyticsPanel({analytics}: {analytics: RepositoryAnalytics}): ReactElement {
  const [dimension,setDimension]=useState<Dimension>('language');
  const [selected,setSelected]=useState('');
  const [period,setPeriod]=useState(30);
  const earliest=analytics.days[0]?.date ?? '';
  const latest=analytics.days.at(-1);
  const day=analytics.days.find(d=>d.date===selected)??latest;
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
      <DayMetrics day={day} dimension={dimension}/>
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
