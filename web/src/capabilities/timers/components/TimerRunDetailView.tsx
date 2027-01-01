import { useMemo, useState } from 'react';
import { ArrowLeft, ChevronDown, Copy, ExternalLink, RefreshCw, Search } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Select, SelectContent, SelectItem, SelectTrigger } from '@/components/ui/select';
import { cn } from '@/shared/lib/utils';
import { chromeLabelRole, chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type {
  TimerRunEvent,
  TimerRunLogChunk,
  TimerRunLogPayload,
  TimerRunLogResponsePayload,
  TimerRunRecord,
  TimerRunTimelineResponsePayload,
} from '../TimerPlugin';
import { useRunObservability } from '../hooks/useRunObservability';
import {
  filterLogChunks,
  formatRunDuration,
  formatStepDeltaMs,
  formatTimelineStageLabel,
  formatUnavailableNotice,
  getRunDrillDown,
  runOutcomeTone,
  splitFailureSummaryLines,
} from '../model';

export interface TimerRunDetailViewProps {
  timerId: string;
  timerName: string;
  run: TimerRunRecord;
  isApp: boolean;
  mutating: boolean;
  actionError: string | null;
  onBack: () => void;
  onCancelRun: (runId: string) => void;
  onKeepSession: (runId: string) => void;
  onOpenSession: (run: TimerRunRecord) => void;
  onViewConversation: (run: TimerRunRecord) => void;
  onLoadTimeline: (timerId: string, runId: string) => Promise<TimerRunTimelineResponsePayload>;
  onLoadLog: (payload: TimerRunLogPayload) => Promise<TimerRunLogResponsePayload>;
}

function toneClass(tone: 'neutral' | 'warn' | 'danger'): string {
  if (tone === 'danger') {
    return 'border-destructive/40 bg-destructive/10 text-destructive';
  }
  if (tone === 'warn') {
    return 'border-amber-500/40 bg-amber-500/10 text-foreground';
  }
  return 'border-border bg-muted/50 text-foreground';
}

function eventDotClass(level: TimerRunEvent['level']): string {
  if (level === 'error') {
    return 'border-destructive bg-destructive';
  }
  if (level === 'warn') {
    return 'border-amber-500 bg-amber-500';
  }
  return 'border-foreground bg-foreground';
}

function canKeepRunSession(run: TimerRunRecord): boolean {
  return Boolean(
    run.session_name
      && run.cleanup_status !== 'not_applicable'
      && run.cleanup_status !== 'reclaimed'
      && run.cleanup_status !== 'detached_keep_session'
      && !run.keep_session,
  );
}

function UnavailableBanner({ testId, reason }: { testId: string; reason?: string | null }) {
  const notice = formatUnavailableNotice(reason);
  return (
    <div
      data-testid={testId}
      className="flex flex-col gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-surface)] border border-amber-500/40 bg-amber-500/10 p-[var(--nession-shell-space-3)] text-foreground"
    >
      <span className={chromeSansRole('secondary')}>{notice.title}</span>
      <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>{notice.detail}</p>
      {reason ? <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>reason: {reason}</span> : null}
    </div>
  );
}

function TimelineEventItem({ ev, prevTs }: { ev: TimerRunEvent; prevTs: number | null }) {
  const meta = ev.metadata ?? [];
  const cardTone = ev.level === 'error'
    ? 'border-destructive/40 bg-destructive/5'
    : ev.level === 'warn'
      ? 'border-amber-500/40 bg-amber-500/5'
      : 'border-border bg-card';
  return (
    <li
      data-testid={`timer-run-event-${ev.stage}-${ev.seq}`}
      className={cn('relative flex min-w-0 flex-col gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-surface)] border p-[var(--nession-shell-space-3)]', cardTone)}
    >
      <span
        aria-hidden
        className={cn('absolute top-[var(--nession-shell-space-3)] -left-[var(--nession-shell-space-5)] size-[length:var(--nession-shell-space-2)] rounded-full border', eventDotClass(ev.level))}
      />
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeSansRole('secondary'))}>{formatTimelineStageLabel(ev.stage)}</span>
          <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>{ev.stage}</span>
          {ev.quiet_terminal_count && ev.quiet_terminal_count > 0 ? (
            <span className={cn('rounded-[var(--nession-radius-control)] border border-border bg-muted/50 px-[var(--nession-shell-space-1)] text-foreground', chromeLabelRole('metadata'))}>
              quiet_terminal ×{ev.quiet_terminal_count}
            </span>
          ) : null}
        </div>
        <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>
          {new Date(ev.ts_ms).toISOString().slice(11, 23)} · {formatStepDeltaMs(prevTs, ev.ts_ms)}
        </span>
      </div>
      <p className={cn('break-words text-foreground', chromeSansRole('caption'))}>{ev.summary}</p>
      {meta.length > 0 ? (
        <details className="group pt-[var(--nession-shell-space-1)]">
          <summary className={cn('flex cursor-pointer list-none items-center gap-[var(--nession-shell-space-1)] text-muted-foreground hover:text-foreground [&::-webkit-details-marker]:hidden', chromeLabelRole('metadata'))}>
            Metadata ({meta.length} keys)
            <ChevronDown aria-hidden className="size-[length:var(--nession-icon-sm)] transition-transform group-open:rotate-180" />
          </summary>
          <dl className="mt-[var(--nession-shell-space-2)] grid gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-control)] bg-muted/40 p-[var(--nession-shell-space-2)]">
            {meta.map((entry) => (
              <div key={entry.key} className="flex min-w-0 flex-wrap gap-[var(--nession-shell-space-2)]">
                <dt className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>{entry.key}:</dt>
                <dd className={cn('break-all text-foreground', chromeMonoRole('metadata'))}>{entry.value}</dd>
              </div>
            ))}
          </dl>
        </details>
      ) : null}
    </li>
  );
}

function TimelinePanel({
  loading,
  error,
  response,
  onRetry,
}: {
  loading: boolean;
  error: string | null;
  response: TimerRunTimelineResponsePayload | null;
  onRetry: () => void;
}) {
  if (loading) {
    return <p data-testid="timer-run-timeline-loading" className={cn('text-muted-foreground', chromeSansRole('caption'))}>Loading Agent-local timeline…</p>;
  }
  if (error) {
    return (
      <div role="alert" data-testid="timer-run-timeline-error" className="flex items-center justify-between gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] text-destructive">
        <span className={chromeSansRole('caption')}>{error}</span>
        <Button type="button" size="sm" variant="outline" onClick={() => onRetry()}>Retry</Button>
      </div>
    );
  }
  if (!response) {
    return null;
  }
  if (!response.available) {
    return <UnavailableBanner testId="timer-run-timeline-unavailable" reason={response.unavailable_reason} />;
  }
  const events = response.events ?? [];
  return (
    <div data-testid="timer-run-timeline-panel" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-3)]">
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>{events.length} event{events.length === 1 ? '' : 's'} (Agent-local 0600)</span>
        {response.truncated ? (
          <span data-testid="timer-run-timeline-truncated" className={cn('rounded-[var(--nession-radius-control)] border border-amber-500/40 bg-amber-500/10 px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-foreground', chromeLabelRole('metadata'))}>
            truncated (head + tail preserved)
          </span>
        ) : null}
        {response.quiet_terminal_count && response.quiet_terminal_count > 0 ? (
          <span data-testid="timer-run-quiet-terminal-chip" className={cn('rounded-[var(--nession-radius-control)] border border-border bg-muted/50 px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-foreground', chromeLabelRole('metadata'))}>
            quiet_terminal ×{response.quiet_terminal_count} (collapsed)
          </span>
        ) : null}
      </div>
      {events.length === 0 ? (
        <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>No timeline events recorded yet.</p>
      ) : (
        <ol className="relative flex min-w-0 flex-col gap-[var(--nession-shell-space-3)] border-l border-border pl-[var(--nession-shell-space-4)]">
          {events.map((ev, idx) => <TimelineEventItem key={`${ev.seq}-${ev.stage}`} ev={ev} prevTs={idx > 0 ? events[idx - 1].ts_ms : null} />)}
        </ol>
      )}
    </div>
  );
}

const LOG_LEVEL_LABELS: Record<'all' | 'info' | 'warn' | 'error', string> = {
  all: 'All levels',
  info: 'Info',
  warn: 'Warn',
  error: 'Error',
};

function LogToolbar({
  level,
  query,
  loading,
  hasMore,
  isRunning,
  copied,
  onLevelChange,
  onQueryChange,
  onLoadOlder,
  onRefreshTail,
  onCopy,
}: {
  level: 'all' | 'info' | 'warn' | 'error';
  query: string;
  loading: boolean;
  hasMore: boolean;
  isRunning: boolean;
  copied: boolean;
  onLevelChange: (v: 'all' | 'info' | 'warn' | 'error') => void;
  onQueryChange: (v: string) => void;
  onLoadOlder: () => void;
  onRefreshTail: () => void;
  onCopy: () => void;
}) {
  return (
    <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
      <Select
        value={level}
        onValueChange={(next) => {
          if (next) {
            onLevelChange(next as 'all' | 'info' | 'warn' | 'error');
          }
        }}
      >
        <SelectTrigger
          data-testid="timer-run-log-level-filter"
          aria-label="Filter log level"
          size="field"
          className="w-auto"
        >
          <span className="truncate">{LOG_LEVEL_LABELS[level]}</span>
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="all">{LOG_LEVEL_LABELS.all}</SelectItem>
          <SelectItem value="info">{LOG_LEVEL_LABELS.info}</SelectItem>
          <SelectItem value="warn">{LOG_LEVEL_LABELS.warn}</SelectItem>
          <SelectItem value="error">{LOG_LEVEL_LABELS.error}</SelectItem>
        </SelectContent>
      </Select>
      <div className="relative min-w-0 flex-1">
        <Search aria-hidden className="pointer-events-none absolute top-1/2 left-[var(--nession-shell-space-2)] size-[length:var(--nession-icon-sm)] -translate-y-1/2 text-muted-foreground" />
        <Input data-testid="timer-run-log-search" aria-label="Search execution logs" placeholder="Filter logs…" value={query} onChange={(e) => onQueryChange(e.target.value)} className="pl-[var(--nession-shell-space-5)]" />
      </div>
      {hasMore ? (
        <Button type="button" size="sm" variant="outline" disabled={loading} data-testid="timer-run-log-load-older" onClick={() => onLoadOlder()}>Load older</Button>
      ) : null}
      <Button type="button" size="sm" variant="outline" disabled={loading} data-testid="timer-run-log-refresh-tail" onClick={() => onRefreshTail()}>
        <RefreshCw aria-hidden className="size-[length:var(--nession-icon-sm)]" />
        {isRunning ? 'Refresh tail' : 'Refresh'}
      </Button>
      <Button type="button" size="sm" variant="outline" data-testid="timer-run-log-copy" onClick={() => onCopy()}>
        <Copy aria-hidden className="size-[length:var(--nession-icon-sm)]" />
        {copied ? 'Copied' : 'Copy'}
      </Button>
    </div>
  );
}

function LogPanel({
  loading,
  error,
  available,
  unavailableReason,
  chunks,
  hasMore,
  truncated,
  isRunning,
  onLoadOlder,
  onRefreshTail,
}: {
  loading: boolean;
  error: string | null;
  available: boolean | null;
  unavailableReason: string | null;
  chunks: readonly TimerRunLogChunk[];
  hasMore: boolean;
  truncated: boolean;
  isRunning: boolean;
  onLoadOlder: () => void;
  onRefreshTail: () => void;
}) {
  const [level, setLevel] = useState<'all' | 'info' | 'warn' | 'error'>('all');
  const [query, setQuery] = useState('');
  const [copied, setCopied] = useState(false);
  const filtered = useMemo(() => filterLogChunks(chunks, level, query), [chunks, level, query]);

  if (loading && chunks.length === 0) {
    return <p data-testid="timer-run-log-loading" className={cn('text-muted-foreground', chromeSansRole('caption'))}>Fetching Agent-local execution log…</p>;
  }
  if (error) {
    return <div role="alert" data-testid="timer-run-log-error" className="rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] text-destructive"><span className={chromeSansRole('caption')}>{error}</span></div>;
  }
  if (available === false) {
    return <UnavailableBanner testId="timer-run-log-unavailable" reason={unavailableReason} />;
  }

  const copyLogs = () => {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(filtered.map((c) => c.text).join('\n')).then(() => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      });
    }
  };

  return (
    <div data-testid="timer-run-log-panel" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-3)]">
      <LogToolbar level={level} query={query} loading={loading} hasMore={hasMore} isRunning={isRunning} copied={copied} onLevelChange={setLevel} onQueryChange={setQuery} onLoadOlder={onLoadOlder} onRefreshTail={onRefreshTail} onCopy={copyLogs} />
      {truncated ? (
        <span data-testid="timer-run-log-truncated" className={cn('w-fit rounded-[var(--nession-radius-control)] border border-amber-500/40 bg-amber-500/10 px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-foreground', chromeLabelRole('metadata'))}>
          256 KB ring-truncated on Agent (oldest lines evicted)
        </span>
      ) : null}
      <div data-testid="timer-run-log-lines" className="min-h-0 flex-1 overflow-auto rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
        {filtered.length === 0 ? (
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>No matching log lines.</p>
        ) : (
          <pre className={cn('m-0 whitespace-pre-wrap break-all text-foreground', chromeMonoRole('metadata'))}>
            {filtered.map((chunk) => (
              <div key={`${chunk.offset}-${chunk.text.slice(0, 12)}`} className={cn('py-[var(--nession-shell-space-1)]', chunk.level === 'error' ? 'text-destructive' : 'text-foreground')}>
                {chunk.text}
              </div>
            ))}
          </pre>
        )}
      </div>
    </div>
  );
}

function RunDetailHeader(props: Omit<TimerRunDetailViewProps, 'timerId' | 'onLoadTimeline' | 'onLoadLog'>) {
  const { timerName, run, isApp, mutating, actionError } = props;
  const drillDown = getRunDrillDown(run);
  const failureLines = run.status === 'failed' || run.status === 'blocked' ? splitFailureSummaryLines(run.error_reason) : [];
  const canCancel = run.status === 'running' || run.status === 'waiting_attention' || run.status === 'scheduled';
  const canKeep = canKeepRunSession(run);
  const lineageParts = [
    run.worker_id ? `${run.worker_id}${run.worker_revision ? `@r${run.worker_revision}` : ''}` : run.executor_type,
    run.work_ref ? `work ${run.work_ref}` : null,
    run.session_name ? `session ${run.session_name}` : null,
  ].filter(Boolean);

  return (
    <>
      {!isApp ? (
        <button type="button" data-testid="timer-run-detail-back" onClick={() => props.onBack()} className={cn('inline-flex w-fit items-center gap-[var(--nession-shell-space-2)] text-muted-foreground hover:text-foreground', chromeSansRole('caption'))}>
          <ArrowLeft aria-hidden className="size-[length:var(--nession-icon-sm)]" />
          Back to {timerName}
        </button>
      ) : null}
      <div className="flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-3)]">
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <h2 className={cn('text-foreground', chromeMonoRole('primary'))}>{run.run_id}</h2>
          <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>{lineageParts.join(' · ')} · {run.trigger_source} · {formatRunDuration(run)}</p>
        </div>
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('rounded-[var(--nession-radius-control)] border px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)]', chromeLabelRole('metadata'), toneClass(runOutcomeTone(run.status)))}>{run.status}</span>
          {run.cleanup_status ? <span className={cn('rounded-[var(--nession-radius-control)] border border-border bg-muted/50 px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-foreground', chromeLabelRole('metadata'))}>{run.cleanup_status}</span> : null}
        </div>
      </div>
      {actionError ? <div role="alert" className={cn('rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] text-destructive', chromeSansRole('caption'))}>{actionError}</div> : null}
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        {drillDown?.kind === 'open_session' ? (
          <Button type="button" size="sm" data-testid="timer-run-open-session" onClick={() => props.onOpenSession(run)}>
            <ExternalLink aria-hidden className="size-[length:var(--nession-icon-sm)]" />{drillDown.label}
          </Button>
        ) : null}
        {drillDown?.kind === 'view_conversation' ? (
          <Button type="button" size="sm" variant="outline" data-testid="timer-run-view-conversation" onClick={() => props.onViewConversation(run)}>
            <ExternalLink aria-hidden className="size-[length:var(--nession-icon-sm)]" />{drillDown.label}
          </Button>
        ) : null}
        {canCancel ? <Button type="button" size="sm" variant="destructive" disabled={mutating} onClick={() => props.onCancelRun(run.run_id)}>Cancel run</Button> : null}
        {canKeep ? <Button type="button" size="sm" variant="outline" disabled={mutating} onClick={() => props.onKeepSession(run.run_id)}>Keep Session</Button> : null}
      </div>
      {failureLines.length > 0 ? (
        <section data-testid="timer-run-failure-summary" className="flex flex-col gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)]">
          <span className={cn('text-destructive', chromeLabelRole('metadata'))}>Server failure summary (always available offline)</span>
          <pre className={cn('m-0 whitespace-pre-wrap break-words text-foreground', chromeMonoRole('metadata'))}>{failureLines.join('\n')}</pre>
        </section>
      ) : null}
    </>
  );
}

export function TimerRunDetailView(props: TimerRunDetailViewProps) {
  const [tab, setTab] = useState<'timeline' | 'log'>('timeline');
  const obs = useRunObservability(props.timerId, props.run.run_id, props.onLoadTimeline, props.onLoadLog);
  const isRunning = props.run.status === 'running' || props.run.status === 'waiting_attention';

  return (
    <div data-testid="timer-run-detail-view" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)]">
      <RunDetailHeader {...props} />
      <div role="tablist" aria-label="Run observability sections" className="flex gap-[var(--nession-shell-space-2)] border-b border-border">
        <button type="button" role="tab" aria-selected={tab === 'timeline'} data-testid="timer-run-tab-timeline" onClick={() => setTab('timeline')} className={cn('border-b-2 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]', chromeSansRole('caption'), tab === 'timeline' ? 'border-foreground text-foreground' : 'border-transparent text-muted-foreground hover:text-foreground')}>
          Execution Timeline
        </button>
        <button type="button" role="tab" aria-selected={tab === 'log'} data-testid="timer-run-tab-log" onClick={() => { setTab('log'); obs.ensureLogLoaded(); }} className={cn('border-b-2 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]', chromeSansRole('caption'), tab === 'log' ? 'border-foreground text-foreground' : 'border-transparent text-muted-foreground hover:text-foreground')}>
          Execution Log
        </button>
      </div>
      {tab === 'timeline' ? (
        <TimelinePanel loading={obs.tlLoading} error={obs.tlError} response={obs.tlResponse} onRetry={obs.retryTimeline} />
      ) : (
        <LogPanel loading={obs.logLoading} error={obs.logError} available={obs.logAvailable} unavailableReason={obs.logUnavailableReason} chunks={obs.logChunks} hasMore={obs.logHasMore} truncated={obs.logTruncated} isRunning={isRunning} onLoadOlder={obs.loadOlderLog} onRefreshTail={obs.refreshTailLog} />
      )}
    </div>
  );
}
