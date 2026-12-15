import type {ReactElement} from 'react';
import {RepositoryAnalyticsPanel} from './RepositoryAnalyticsPanel.tsx';
import type {RepositoryHealthMetric, SiteSnapshot} from '../../data/types.ts';
import {date, fmt, pct} from '../../lib/format.ts';
import {GitHubLink} from '../../components/Links.tsx';
import {Entry, Grid, Hint, List, Metric, PageHead, Section} from '../../components/Primitives.tsx';

const APPLICABILITY_LABELS: Record<string, string> = {
  current: 'current',
  unchanged: 'inputs unchanged',
  changed: 'inputs changed',
  unknown: 'applicability unknown',
  unavailable: 'unavailable',
};

const AVAILABILITY_LABELS: Record<string, string> = {
  no_sample: 'no sample',
  rejected_or_incomplete_report: 'rejected/incomplete report',
  discovery_incomplete: 'discovery incomplete',
  not_applicable: 'not applicable',
};

function metricApplicabilityNote(metric: RepositoryHealthMetric | undefined, fallback: string): string {
  if (!metric) return fallback;
  if (metric.status === 'unavailable') {
    const reason = metric.availability_reason && AVAILABILITY_LABELS[metric.availability_reason];
    return reason ? `unavailable · ${reason}` : 'unavailable';
  }
  const app = metric.applicability ? (APPLICABILITY_LABELS[metric.applicability] || metric.applicability) : metric.status;
  const age = metric.age_hours != null ? `${metric.age_hours}h old` : date(metric.measured_at);
  const overdue = metric.overdue ? ' · overdue' : '';
  return `${app} · ${age}${overdue}`;
}

export function RepositoryPage({snapshot}: {snapshot: SiteSnapshot}): ReactElement {
  const repository = snapshot.repository || {};
  const current = repository.current || {};
  const efficiency = repository.efficiency || {};
  const health = repository.health;
  const observed = repository.observed;
  const healthNames: Record<string, string> = {
    'rust-test-unit': 'Rust unit tests',
    'rust-test-integration': 'Rust integration tests',
    'rust-coverage': 'Rust coverage',
    'web-test-unit': 'Web unit tests',
    'web-test-integration': 'Web integration tests',
    'web-coverage': 'Web coverage',
    'e2e-playwright': 'Full E2E',
  };

  const obsAll = observed?.all;
  const testsValue = obsAll
    ? (obsAll.status === 'complete'
      ? fmt(obsAll.total)
      : obsAll.status === 'partial'
        ? `known ${fmt(obsAll.known_subtotal)} (${obsAll.measured_domains}/${obsAll.expected_domains})`
        : 'N/A')
    : fmt(current.tests);
  const testsNote = obsAll
    ? (obsAll.status === 'complete'
      ? `${obsAll.mixed_revision ? 'mixed revisions · ' : ''}latest observed · not admission`
      : obsAll.status === 'partial'
        ? `partial subtotal, not total${obsAll.mixed_revision ? ' · mixed revisions' : ''}`
        : 'no complete measurements')
    : (health ? 'latest observed · not admission' : 'unit / integration / E2E');

  const obsUnit = observed?.unit;
  const unitPassValue = obsUnit
    ? (obsUnit.status === 'complete' ? pct(obsUnit.pass_rate) : 'N/A')
    : pct(current.unit_pass);
  const unitPassNote = obsUnit
    ? (obsUnit.status === 'complete'
      ? `${obsUnit.mixed_revision ? 'mixed revisions · ' : ''}excludes skipped${obsUnit.skipped ? ` (${fmt(obsUnit.skipped)} skipped)` : ''}`
      : obsUnit.status === 'partial'
        ? `partial (${obsUnit.measured_domains}/${obsUnit.expected_domains}) · no aggregate rate`
        : 'no complete unit measurements')
    : (health ? 'latest observed · excludes skipped' : 'excludes skipped');

  return (
    <>
      <PageHead
        kicker="ENGINEERING SIGNALS"
        title="Built in the open."
        description={health || observed
          ? 'Repository health and engineering throughput come from the existing canonical metrics pipeline. Measured SHA, input applicability and age remain visible.'
          : 'Repository health and engineering throughput come from the existing canonical metrics pipeline. Measured SHA and age remain visible.'}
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
          <Metric label={health || observed ? 'Latest observed tests' : 'Tests discovered'} value={testsValue} note={testsNote} />
          <Metric label="Rust coverage" value={pct(current.rust_coverage)} note={metricApplicabilityNote(health?.['rust-coverage'], 'line-weighted coverage')} />
          <Metric label="Web coverage" value={pct(current.web_coverage)} note={metricApplicabilityNote(health?.['web-coverage'], 'measured source, not Pages')} />
          <Metric label="Protocol units" value={fmt(current.protocol_units)} note="canonical catalog" />
          <Metric label="Unit test pass" value={unitPassValue} note={unitPassNote} />
        </Grid>
      </Section>
      {health && <Section kicker="LATEST TEST EVIDENCE" title="Independent measurements" hint="Existing Gate results only · no test reruns for metrics">
        <List>
          {Object.entries(healthNames).map(([key, label]) => {
            const metric = health[key];
            if (!metric) return null;
            const url = metric.run_id ? 'https://github.com/BestNathan/nession/actions/runs/' + metric.run_id : null;
            const latestUrl = metric.latest_run_id ? 'https://github.com/BestNathan/nession/actions/runs/' + metric.latest_run_id : null;
            const value = key.endsWith('coverage') ? pct(metric.value) : fmt(metric.value) + ' tests';
            const appLabel = metric.applicability ? (APPLICABILITY_LABELS[metric.applicability] || metric.applicability) : null;
            const availReason = metric.status === 'unavailable' && metric.availability_reason
              ? (AVAILABILITY_LABELS[metric.availability_reason] || metric.availability_reason)
              : null;
            const stampParts: string[] = [];
            if (metric.pass_rate !== null) stampParts.push(pct(metric.pass_rate) + ' pass');
            if (metric.skipped != null && metric.skipped > 0) stampParts.push(fmt(metric.skipped) + ' skipped');
            return <Entry key={key} title={label} url={url}
              subtitle={<>
                {metric.status + ' · ' + (metric.sha?.slice(0, 12) ?? (availReason || 'no measurement')) + ' · ' + date(metric.measured_at)}
                {appLabel && metric.status !== 'unavailable' && ' · ' + appLabel}
                {metric.overdue && ' · overdue'}
                {metric.latest_outcome && ' · latest attempt '}
                {metric.latest_outcome && (latestUrl
                  ? <GitHubLink text={metric.latest_outcome} url={latestUrl}/>
                  : metric.latest_outcome)}
              </>}
              value={metric.status === 'unavailable' ? 'N/A' : value}
              stamp={stampParts.join(' · ')}/>;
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
