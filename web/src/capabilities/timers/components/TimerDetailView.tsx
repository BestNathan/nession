import { useState } from 'react';
import { ArrowLeft, ChevronDown } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { chromeLabelRole, chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { TimerRunRecord, TimerSummary } from '../TimerPlugin';
import {
  deriveTimerStatus,
  formatScheduleLabel,
  parseSessionExecutorConfig,
  runOutcomeTone,
  TIMER_PROVIDER_CAPABILITIES,
  type TimerStatusDisplay,
} from '../model';

export interface TimerDetailViewProps {
  summary: TimerSummary;
  runs: readonly TimerRunRecord[];
  runsLoading: boolean;
  isApp: boolean;
  agentOnline: boolean;
  mutating: boolean;
  actionError: string | null;
  onBack: () => void;
  onEdit: () => void;
  onToggleEnabled: () => void;
  onRunNow: () => void;
  onDelete: () => void;
  onCancelRun: (runId: string) => void;
  onKeepSession: (runId: string) => void;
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

function Fact({ label, value, mono = false }: { label: string; value: string; mono?: boolean }) {
  return (
    <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)] rounded-[var(--nession-radius-surface)] bg-muted/40 p-[var(--nession-shell-space-2)]">
      <span className={cn('text-muted-foreground', chromeLabelRole('metadata'))}>{label}</span>
      <span className={cn('break-words text-foreground', mono ? chromeMonoRole('metadata') : chromeSansRole('caption'))}>
        {value}
      </span>
    </div>
  );
}

function TimerOverviewSection({
  summary,
  status,
  agentOnline,
}: {
  summary: TimerSummary;
  status: TimerStatusDisplay;
  agentOnline: boolean;
}) {
  const { timer, assignment } = summary;
  const cfg = parseSessionExecutorConfig(timer.executor.config);
  const providerCaps =
    cfg?.provider_id === 'codex' || cfg?.provider_id === 'agy' || cfg?.provider_id === 'claude-code'
      ? TIMER_PROVIDER_CAPABILITIES[cfg.provider_id]
      : null;
  const nextDue = assignment?.next_due_at_ms
    ? new Date(assignment.next_due_at_ms).toISOString().slice(0, 16).replace('T', ' ')
    : status.label;
  const applied = assignment?.applied_revision ? `r${assignment.applied_revision} applied` : 'unapplied';
  const cleanup = cfg?.mode === 'existing_session' ? 'never auto-reclaim' : (cfg?.cleanup_policy ?? 'reclaim_on_success');

  return (
    <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)]">
      <div className="grid min-w-0 gap-[var(--nession-shell-space-3)] sm:grid-cols-2 lg:grid-cols-3">
        <Fact label="Schedule" value={formatScheduleLabel(timer.schedule)} mono />
        <Fact label="Next due" value={nextDue} mono />
        <Fact label="Desired vs Observed" value={`r${timer.revision} desired · ${applied}`} mono />
        <Fact label="Executor mode" value={cfg?.mode === 'existing_session' ? 'Existing Session (borrowed)' : 'New Session (managed)'} />
        <Fact label="Provider" value={providerCaps ? `${providerCaps.label}${cfg?.model ? ` · ${cfg.model}` : ''}` : (cfg?.provider_id ?? 'Not set')} />
        <Fact label="Permission / Cleanup" value={`${cfg?.permission_scope ?? 'read_only'} · ${cleanup}`} />
      </div>

      <details data-testid="timer-diagnostics" className="group rounded-[var(--nession-radius-surface)] border border-border bg-muted/30 p-[var(--nession-shell-space-3)]">
        <summary className="flex cursor-pointer list-none items-center justify-between gap-[var(--nession-shell-space-2)] text-foreground [&::-webkit-details-marker]:hidden">
          <span className={chromeSansRole('secondary')}>Deployment &amp; provider diagnostics</span>
          <ChevronDown aria-hidden className="size-[length:var(--nession-icon-sm)] text-muted-foreground transition-transform group-open:rotate-180" />
        </summary>
        <div className="mt-[var(--nession-shell-space-3)] grid min-w-0 gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
          <Fact label="Assignment / epoch" value={assignment ? `${assignment.agent_id} · epoch ${assignment.epoch}` : 'Unassigned'} mono />
          <Fact label="Scheduler provider" value={assignment?.provider_kind ?? 'Pending probe'} mono />
          <Fact label="Agent online" value={agentOnline ? 'Online' : 'Offline'} />
          <Fact
            label="Execution policy"
            value={`${timer.execution_policy.connectivity_mode.kind} · overlap ${timer.execution_policy.overlap.kind} · timeout ${timer.execution_policy.timeout_seconds}s`}
          />
          <Fact label="Exactly-once" value="Not guaranteed (unknown retained on ambiguous exit)" />
          <Fact label="Raw logs" value="Retained locally on Agent (0600)" />
        </div>
      </details>
    </div>
  );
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

function TimerRunCard({
  run,
  mutating,
  onCancelRun,
  onKeepSession,
}: {
  run: TimerRunRecord;
  mutating: boolean;
  onCancelRun: (runId: string) => void;
  onKeepSession: (runId: string) => void;
}) {
  const canCancel = run.status === 'running' || run.status === 'waiting_attention';
  const canKeep = canKeepRunSession(run);
  const businessResult = run.business_outcome ?? run.result_summary ?? run.error_reason ?? 'Pending';
  const sessionLine = run.session_name
    ? `${run.agent_id}:${run.session_name}${run.session_instance_id ? `@${run.session_instance_id}` : ''}${run.cleanup_status ? ` · cleanup: ${run.cleanup_status}` : ''}`
    : null;

  return (
    <article
      data-testid={`timer-run-card-${run.run_id}`}
      className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-border bg-card p-[var(--nession-shell-space-3)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeMonoRole('metadata'))}>{run.run_id}</span>
          <span className={cn('rounded-[var(--nession-radius-control)] border px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)]', chromeLabelRole('metadata'), toneClass(runOutcomeTone(run.status)))}>
            {run.status}
          </span>
          {run.possible_external_side_effect ? (
            <span className={cn('rounded-[var(--nession-radius-control)] border border-amber-500/40 bg-amber-500/10 px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-foreground', chromeLabelRole('metadata'))}>
              possible external effect
            </span>
          ) : null}
          {run.attention_reason ? (
            <span className={cn('rounded-[var(--nession-radius-control)] border border-destructive/40 bg-destructive/10 px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-destructive', chromeLabelRole('metadata'))}>
              Needs attention
            </span>
          ) : null}
        </div>
        <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>{run.trigger_source} · r{run.desired_revision}</span>
      </div>

      <p className={cn('text-foreground', chromeSansRole('caption'))}>
        <strong>Business result:</strong> {businessResult}
      </p>
      {sessionLine ? <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>Session: {sessionLine}</p> : null}
      {run.attention_reason ? <p className={cn('text-destructive', chromeSansRole('caption'))}>Attention: {run.attention_reason}</p> : null}

      {canCancel || canKeep ? (
        <div className="flex flex-wrap gap-[var(--nession-shell-space-2)]">
          {canCancel ? (
            <Button type="button" size="sm" variant="destructive" disabled={mutating} data-testid={`timer-cancel-run-${run.run_id}`} onClick={() => onCancelRun(run.run_id)}>
              Cancel run
            </Button>
          ) : null}
          {canKeep ? (
            <Button type="button" size="sm" variant="outline" disabled={mutating} data-testid={`timer-keep-session-${run.run_id}`} onClick={() => onKeepSession(run.run_id)}>
              Keep Session
            </Button>
          ) : null}
        </div>
      ) : null}
    </article>
  );
}

export function TimerDetailView(props: TimerDetailViewProps) {
  const [tab, setTab] = useState<'overview' | 'runs'>('overview');
  const { summary, runs, runsLoading, isApp, agentOnline, mutating, actionError } = props;
  const { timer, assignment } = summary;
  const st = deriveTimerStatus(timer, assignment, agentOnline);
  const bannerText = !timer.enabled
    ? 'Timer is paused on Server. Assigned Agent reconciles disabled state.'
    : !agentOnline && assignment
      ? `Server saved desired revision r${timer.revision}. ${assignment.agent_id} is offline; deployment is Pending (not Ready).`
      : (assignment?.last_error ?? 'Deployment is not yet Ready on the assigned Agent.');

  return (
    <div data-testid="timer-detail-view" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)]">
      {!isApp ? (
        <button type="button" data-testid="timer-detail-back" onClick={() => props.onBack()} className={cn('inline-flex w-fit items-center gap-[var(--nession-shell-space-2)] text-muted-foreground hover:text-foreground', chromeSansRole('caption'))}>
          <ArrowLeft aria-hidden className="size-[length:var(--nession-icon-sm)]" />
          All Timers
        </button>
      ) : null}

      <div className="flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-3)]">
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <h2 className={cn('text-foreground', chromeSansRole('primary'))}>{timer.name}</h2>
          <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>
            {timer.timer_id} · executor {timer.executor.executor_type} v{timer.executor.executor_version} · desired r{timer.revision}
          </p>
        </div>
        <span data-testid="timer-detail-status" className={cn('shrink-0 rounded-[var(--nession-radius-control)] border px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)]', chromeLabelRole('metadata'), toneClass(st.tone))}>
          {st.label}
        </span>
      </div>

      {!st.isReady ? (
        <div data-testid="timer-detail-banner" className={cn('rounded-[var(--nession-radius-surface)] border p-[var(--nession-shell-space-3)]', chromeSansRole('caption'), toneClass(st.tone))}>
          {bannerText}
        </div>
      ) : null}

      {actionError ? (
        <div role="alert" data-testid="timer-detail-error" className={cn('rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] text-destructive', chromeSansRole('caption'))}>
          {actionError}
        </div>
      ) : null}

      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <Button type="button" size="sm" variant="outline" data-testid="timer-edit-button" onClick={() => props.onEdit()}>Edit</Button>
        <Button type="button" size="sm" variant="outline" disabled={mutating} data-testid="timer-toggle-button" onClick={() => props.onToggleEnabled()}>{timer.enabled ? 'Pause' : 'Resume'}</Button>
        <Button type="button" size="sm" disabled={mutating || !st.isReady} title={st.isReady ? 'Trigger one manual run' : 'A Ready target is required'} data-testid="timer-run-now-button" onClick={() => props.onRunNow()}>Run now</Button>
        <Button type="button" size="sm" variant="destructive" disabled={mutating} data-testid="timer-delete-button" onClick={() => props.onDelete()}>Delete</Button>
      </div>

      <div role="tablist" aria-label="Timer detail sections" className="flex gap-[var(--nession-shell-space-2)] border-b border-border">
        <button type="button" role="tab" aria-selected={tab === 'overview'} data-testid="timer-tab-overview" onClick={() => setTab('overview')} className={cn('border-b-2 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]', chromeSansRole('caption'), tab === 'overview' ? 'border-foreground text-foreground' : 'border-transparent text-muted-foreground hover:text-foreground')}>
          Overview
        </button>
        <button type="button" role="tab" aria-selected={tab === 'runs'} data-testid="timer-tab-runs" onClick={() => setTab('runs')} className={cn('border-b-2 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]', chromeSansRole('caption'), tab === 'runs' ? 'border-foreground text-foreground' : 'border-transparent text-muted-foreground hover:text-foreground')}>
          Runs ({runs.length})
        </button>
      </div>

      {tab === 'overview' ? (
        <TimerOverviewSection summary={summary} status={st} agentOnline={agentOnline} />
      ) : (
        <div data-testid="timer-runs-panel" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)]">
          {runsLoading ? (
            <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>Loading runs…</p>
          ) : runs.length === 0 ? (
            <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>No runs yet. The assigned Agent has not reported any Run records.</p>
          ) : (
            runs.map((run) => (
              <TimerRunCard key={run.run_id} run={run} mutating={mutating} onCancelRun={props.onCancelRun} onKeepSession={props.onKeepSession} />
            ))
          )}
        </div>
      )}
    </div>
  );
}
