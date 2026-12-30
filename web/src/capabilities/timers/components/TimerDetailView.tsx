import { useState } from 'react';
import { ArrowLeft, ChevronDown } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { cn } from '@/shared/lib/utils';
import { chromeLabelRole, chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { TimerRunRecord, TimerSummary } from '../TimerPlugin';
import {
  deriveTimerStatus,
  formatScheduleLabel,
  parseSessionSubmitExecutionConfig,
  parseWorkerExecutionConfig,
  runOutcomeTone,
  SESSION_SUBMIT_EXECUTOR_TYPE,
  WORKER_EXECUTOR_TYPE,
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
  onSelectRun?: (runId: string) => void;
  initialTab?: 'overview' | 'runs';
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

function ExecutionSnapshotFacts({ summary }: { summary: TimerSummary }) {
  const { timer, assignment } = summary;
  if (timer.executor.executor_type === WORKER_EXECUTOR_TYPE) {
    const cfg = parseWorkerExecutionConfig(timer.executor.config);
    const rev = assignment?.materialized_worker_revision ?? cfg?.pinned_revision;
    const workerLine = `${assignment?.materialized_worker_id ?? cfg?.worker_id ?? 'worker'}${rev ? `@r${rev}` : ''} (${cfg?.version_mode ?? 'follow_latest'})`;
    const envFiles = assignment?.materialized_env_files?.length ? assignment.materialized_env_files.join(', ') : 'none';
    return (
      <>
        <Fact label="Execution type" value="Worker Execution (worker_execution v1)" />
        <Fact label="Worker lineage" value={workerLine} mono />
        <Fact label="Cleanup / Launch" value={`${assignment?.materialized_cleanup_policy ?? cfg?.cleanup_policy_override ?? 'inherit'} · ${assignment?.materialized_launch_mode ?? 'materializing'}`} mono />
        <Fact label="Materialized working dir" value={assignment?.materialized_working_dir ?? 'Pending materialization'} mono />
        <Fact label="Provider / ENV files" value={`${assignment?.materialized_provider_id ?? 'pending'} · ${envFiles}`} mono />
      </>
    );
  }
  if (timer.executor.executor_type === SESSION_SUBMIT_EXECUTOR_TYPE) {
    const cfg = parseSessionSubmitExecutionConfig(timer.executor.config);
    return (
      <>
        <Fact label="Execution type" value="Session Submit Execution (session_submit_execution v1)" />
        <Fact label="SessionAffinity target" value={cfg ? `${cfg.target_session}@${cfg.target_instance_id}` : 'unresolved'} mono />
        <Fact label="Cleanup policy" value="not_applicable (never auto-reclaim; keep_session = true)" />
        {cfg?.work_ref ? <Fact label="Work reference" value={`${cfg.work_ref.kind}:${cfg.work_ref.ref_key}`} mono /> : null}
      </>
    );
  }
  return <Fact label="Execution type" value={`${timer.executor.executor_type} v${timer.executor.executor_version} (legacy)`} />;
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
  const nextDue = assignment?.next_due_at_ms
    ? new Date(assignment.next_due_at_ms).toISOString().slice(0, 16).replace('T', ' ')
    : status.label;
  const applied = assignment?.applied_revision ? `r${assignment.applied_revision} applied` : 'unapplied';

  return (
    <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)]">
      <div className="grid min-w-0 gap-[var(--nession-shell-space-3)] sm:grid-cols-2 lg:grid-cols-3">
        <Fact label="Schedule" value={formatScheduleLabel(timer.schedule)} mono />
        <Fact label="Next due" value={nextDue} mono />
        <Fact label="Desired vs Observed" value={`r${timer.revision} desired · ${applied}`} mono />
        <ExecutionSnapshotFacts summary={summary} />
      </div>

      <details data-testid="timer-diagnostics" className="group rounded-[var(--nession-radius-surface)] border border-border bg-muted/30 p-[var(--nession-shell-space-3)]">
        <summary className="flex cursor-pointer list-none items-center justify-between gap-[var(--nession-shell-space-2)] text-foreground [&::-webkit-details-marker]:hidden">
          <span className={chromeSansRole('secondary')}>Deployment &amp; lifecycle diagnostics</span>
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
          <Fact label="Raw logs" value="Agent-local only (Server never persists raw logs)" />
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

function formatRunSessionLine(run: TimerRunRecord): string | null {
  if (!run.session_name) {
    return null;
  }
  const parts = [`${run.agent_id}:${run.session_name}${run.session_instance_id ? `@${run.session_instance_id}` : ''}`];
  if (run.runtime_instance_id) {
    parts.push(`(runtime ${run.runtime_instance_id})`);
  }
  const meta: string[] = [];
  if (run.cleanup_status) {
    meta.push(`cleanup: ${run.cleanup_status}`);
  }
  if (run.keep_session) {
    meta.push('keep_session');
  }
  return meta.length > 0 ? `${parts.join(' ')} · ${meta.join(' · ')}` : parts.join(' ');
}

function formatRunWorkerLine(run: TimerRunRecord): string | null {
  const parts: string[] = [];
  if (run.worker_id) {
    parts.push(`${run.worker_id}${run.worker_revision ? `@r${run.worker_revision}` : ''}`);
  }
  if (run.work_ref) {
    parts.push(`work ${run.work_ref}`);
  }
  return parts.length > 0 ? parts.join(' · ') : null;
}

function TimerRunCard({
  run,
  mutating,
  onCancelRun,
  onKeepSession,
  onSelectRun,
}: {
  run: TimerRunRecord;
  mutating: boolean;
  onCancelRun: (runId: string) => void;
  onKeepSession: (runId: string) => void;
  onSelectRun?: (runId: string) => void;
  initialTab?: 'overview' | 'runs';
}) {
  const canCancel = run.status === 'running' || run.status === 'waiting_attention' || run.status === 'scheduled';
  const canKeep = canKeepRunSession(run);
  const businessResult = run.business_outcome ?? run.result_summary ?? run.error_reason ?? 'Pending';
  const sessionLine = formatRunSessionLine(run);
  const workerLine = formatRunWorkerLine(run);

  return (
    <article
      data-testid={`timer-run-card-${run.run_id}`}
      onClick={() => onSelectRun?.(run.run_id)}
      onKeyDown={(e) => {
        if (onSelectRun && (e.key === 'Enter' || e.key === ' ')) {
          e.preventDefault();
          onSelectRun(run.run_id);
        }
      }}
      role={onSelectRun ? 'button' : undefined}
      tabIndex={onSelectRun ? 0 : undefined}
      className={cn(
        'flex min-w-0 flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-border bg-card p-[var(--nession-shell-space-3)]',
        onSelectRun && 'cursor-pointer transition-colors hover:bg-muted/50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring',
      )}
    >
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeMonoRole('metadata'))}>{run.run_id}</span>
          <span
            className={cn(
              'rounded-[var(--nession-radius-control)] border px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)]',
              chromeLabelRole('metadata'),
              toneClass(runOutcomeTone(run.status)),
            )}
          >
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
        <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>
          {run.executor_type} · {run.trigger_source} · r{run.desired_revision}
        </span>
      </div>

      <p className={cn('text-foreground', chromeSansRole('caption'))}>
        <strong>Business result:</strong> {businessResult}
      </p>
      {workerLine ? <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>Worker / Work: {workerLine}</p> : null}
      {sessionLine ? <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>Session: {sessionLine}</p> : null}
      {run.attention_reason ? <p className={cn('text-destructive', chromeSansRole('caption'))}>Attention: {run.attention_reason}</p> : null}

      {canCancel || canKeep ? (
        <div className="flex flex-wrap gap-[var(--nession-shell-space-2)]">
          {canCancel ? (
            <Button type="button" size="sm" variant="destructive" disabled={mutating} data-testid={`timer-cancel-run-${run.run_id}`} onClick={(e) => { e.stopPropagation(); onCancelRun(run.run_id); }}>
              Cancel run
            </Button>
          ) : null}
          {canKeep ? (
            <Button type="button" size="sm" variant="outline" disabled={mutating} data-testid={`timer-keep-session-${run.run_id}`} onClick={(e) => { e.stopPropagation(); onKeepSession(run.run_id); }}>
              Keep Session
            </Button>
          ) : null}
        </div>
      ) : null}
    </article>
  );
}

export function TimerDetailView(props: TimerDetailViewProps) {
  const [tab, setTab] = useState<'overview' | 'runs'>(props.initialTab ?? 'overview');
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
        <button
          type="button"
          data-testid="timer-detail-back"
          onClick={() => props.onBack()}
          className={cn('inline-flex w-fit items-center gap-[var(--nession-shell-space-2)] text-muted-foreground hover:text-foreground', chromeSansRole('caption'))}
        >
          <ArrowLeft aria-hidden className="size-[length:var(--nession-icon-sm)]" />
          All Timers
        </button>
      ) : null}

      <div className="flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-3)]">
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <h2 className={cn('text-foreground', chromeSansRole('primary'))}>{timer.name}</h2>
          <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>
            {timer.timer_id} · {timer.executor.executor_type} v{timer.executor.executor_version} · desired r{timer.revision}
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
              <TimerRunCard
                key={run.run_id}
                run={run}
                mutating={mutating}
                onCancelRun={props.onCancelRun}
                onKeepSession={props.onKeepSession}
                onSelectRun={props.onSelectRun}
              />
            ))
          )}
        </div>
      )}
    </div>
  );
}
