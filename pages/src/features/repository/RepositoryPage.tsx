import type {ReactElement} from 'react';
import {RepositoryAnalyticsPanel} from './RepositoryAnalyticsPanel.tsx';
import type {SiteSnapshot} from '../../data/types.ts';
import {date, fmt, pct} from '../../lib/format.ts';
import {GitHubLink} from '../../components/Links.tsx';
import {Entry, Grid, Hint, List, Metric, PageHead, Section} from '../../components/Primitives.tsx';

export function RepositoryPage({snapshot}: {snapshot: SiteSnapshot}): ReactElement {
  const repository = snapshot.repository || {};
  const current = repository.current || {};
  const efficiency = repository.efficiency || {};
  const health = repository.health;
  const healthNames: Record<string,string> = {'rust-test-unit':'Rust unit tests','rust-test-integration':'Rust integration tests','rust-coverage':'Rust coverage','web-test-unit':'Web unit tests','web-test-integration':'Web integration tests','web-coverage':'Web coverage','e2e-playwright':'Full E2E'};
  const note=(key:string,fallback:string)=>health?.[key]?health[key].status+' · '+date(health[key].measured_at):fallback;
  return (
    <>
      <PageHead
        kicker="ENGINEERING SIGNALS"
        title="Built in the open."
        description="Repository health and engineering throughput come from the existing canonical metrics pipeline. Measured SHA and age remain visible."
      />
      <Hint>
        {'Repository metrics source: ' +
          (repository.freshness?.state || 'unavailable') +
          ' · measured ' +
          date(repository.generated_at) +
          ' · site built ' +
          date(snapshot.generated_at)}
      </Hint>
      <Section
        kicker="REPOSITORY METRICS"
        title="Structure and quality"
        hint={'Current measured main revision · ' + (repository.sha ? repository.sha.slice(0, 12) : 'unavailable')}
      >
        <Grid cols="three">
          <Metric label="Tracked source lines" value={fmt(current.loc)} note={fmt(current.files) + ' files'} />
          <Metric label="Tests discovered" value={fmt(current.tests)} note={health?"same measured SHA only":"unit / integration / E2E"} />
          <Metric label="Rust coverage" value={pct(current.rust_coverage)} note={note("rust-coverage","line-weighted coverage")} />
          <Metric label="Web coverage" value={pct(current.web_coverage)} note={note("web-coverage","measured source, not Pages")} />
          <Metric label="Protocol units" value={fmt(current.protocol_units)} note="canonical catalog" />
          <Metric label="Unit test pass" value={pct(current.unit_pass)} note={health?"same measured SHA · excludes skipped":"excludes skipped"} />
        </Grid>
      </Section>
      {health && <Section kicker="LATEST TEST EVIDENCE" title="Independent measurements" hint="Existing Gate results only · no test reruns for metrics">
        <List>
          {Object.entries(healthNames).map(([key,label])=>{
            const metric=health[key];
            if(!metric)return null;
            const url=metric.run_id?'https://github.com/BestNathan/nession/actions/runs/'+metric.run_id:null;
            const latestUrl=metric.latest_run_id?'https://github.com/BestNathan/nession/actions/runs/'+metric.latest_run_id:null;
            const value=key.endsWith('coverage')?pct(metric.value):fmt(metric.value)+' tests';
            return <Entry key={key} title={label} url={url}
              subtitle={<>
                {metric.status+' · '+(metric.sha?.slice(0,12)??'no measurement')+' · '+date(metric.measured_at)}
                {metric.latest_outcome && ' · latest attempt '}
                {metric.latest_outcome && (latestUrl
                  ? <GitHubLink text={metric.latest_outcome} url={latestUrl}/>
                  : metric.latest_outcome)}
              </>}
              value={metric.status==='unavailable'?'N/A':value}
              stamp={metric.pass_rate===null?'':pct(metric.pass_rate)+' pass'}/>;
          })}
        </List>
      </Section>}
      <Section kicker="ENGINEERING EFFICIENCY" title="Flow and throughput" hint="Rolling 7 days · window bound to metrics generation.">
        <Grid cols="four">
          <Metric label="Commits" value={fmt(efficiency.commits_7d)} note="last 7 days" />
          <Metric label="Code additions" value={fmt(efficiency.additions_7d)} note="lines · last 7 days" />
          <Metric label="Code deletions" value={fmt(efficiency.deletions_7d)} note="lines · last 7 days" />
          <Metric label="Merged PRs" value={fmt(efficiency.merged_7d)} note="last 7 days" />
        </Grid>
      </Section>
      {repository.analytics_index ? <RepositoryAnalyticsPanel analytics={repository.analytics_index.summary} index={repository.analytics_index}/> : repository.analytics && <RepositoryAnalyticsPanel analytics={repository.analytics}/>}
      <Section
        kicker="SOURCE"
        title="The measurements"
        hint="Measurements are published outside main to avoid committing changing counters."
      >
        <div className="panel">
          <p>{'Snapshot: ' + date(repository.generated_at) + ' · commit: ' + (repository.sha || 'unavailable')}</p>
          <GitHubLink text="Open the canonical metrics branch  ↗" url="https://github.com/BestNathan/nession/tree/metrics" />
        </div>
      </Section>
    </>
  );
}
