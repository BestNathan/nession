import { Plus, Search } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Select, SelectContent, SelectItem, SelectTrigger } from '@/components/ui/select';
import { resolveProjectLabel } from '@/capabilities/project';
import type { Project } from '@/product/project/types';
import { cn } from '@/shared/lib/utils';
import { chromeLabelRole, chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { TimerSummary } from '../TimerPlugin';
import {
  deriveTimerStatus,
  executionLineageSummary,
  formatScheduleLabel,
  type TimerFilterMode,
} from '../model';

export interface TimerListViewProps {
  timers: readonly TimerSummary[];
  projects?: readonly Project[];
  loading: boolean;
  error: string | null;
  search: string;
  filter: TimerFilterMode;
  onSearchChange: (value: string) => void;
  onFilterChange: (value: TimerFilterMode) => void;
  onSelect: (timerId: string) => void;
  onCreate: () => void;
  isAgentOnline: (agentId: string) => boolean;
}

function TimerListRow({
  entry,
  projects,
  isAgentOnline,
  onSelect,
}: {
  entry: TimerSummary;
  projects?: readonly Project[];
  isAgentOnline: (agentId: string) => boolean;
  onSelect: (timerId: string) => void;
}) {
  const { timer, assignment } = entry;
  const ownerLabel = timer.owner.kind === 'project'
    ? resolveProjectLabel(timer.owner.project_id, projects)
    : timer.owner.owner_id;
  const agentId = assignment?.agent_id ?? 'unassigned';
  const online = assignment ? isAgentOnline(assignment.agent_id) : false;
  const st = deriveTimerStatus(timer, assignment, online);
  const lineage = executionLineageSummary(timer, assignment);
  const toneClass =
    st.tone === 'danger'
      ? 'border-destructive/40 bg-destructive/10 text-destructive'
      : st.tone === 'warn'
        ? 'border-amber-500/40 bg-amber-500/10 text-foreground'
        : 'border-border bg-muted/50 text-foreground';

  return (
    <li className="min-w-0">
      <button
        type="button"
        data-testid={`timer-row-${timer.timer_id}`}
        onClick={() => onSelect(timer.timer_id)}
        className="flex w-full min-w-0 flex-wrap items-center justify-between gap-[var(--nession-shell-space-3)] rounded-[var(--nession-radius-surface)] border border-border bg-card p-[var(--nession-shell-space-3)] text-left transition-colors hover:bg-muted/50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
      >
        <div className="flex min-w-0 flex-1 flex-col gap-[var(--nession-shell-space-1)]">
          <span className={cn('truncate text-foreground', chromeSansRole('secondary'))}>{timer.name}</span>
          <span className={cn('truncate text-muted-foreground', chromeSansRole('caption'))}>
            {ownerLabel} · {timer.executor.executor_type} v{timer.executor.executor_version} · {lineage}
          </span>
        </div>
        <div className="flex shrink-0 flex-col items-end gap-[var(--nession-shell-space-1)]">
          <span className={cn('text-foreground', chromeMonoRole('metadata'))}>{formatScheduleLabel(timer.schedule)}</span>
          <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>{agentId}</span>
        </div>
        <span
          data-testid={`timer-status-${timer.timer_id}`}
          className={cn(
            'shrink-0 rounded-[var(--nession-radius-control)] border px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)]',
            chromeLabelRole('metadata'),
            toneClass,
          )}
        >
          {st.label}
        </span>
      </button>
    </li>
  );
}

const TIMER_FILTER_LABELS: Record<TimerFilterMode, string> = {
  all: 'All timers',
  worker_execution: 'Worker Execution',
  session_submit_execution: 'Session Submit Execution',
  pending: 'Pending',
};

export function TimerListView({
  timers,
  projects,
  loading,
  error,
  search,
  filter,
  onSearchChange,
  onFilterChange,
  onSelect,
  onCreate,
  isAgentOnline,
}: TimerListViewProps) {
  const hasQuery = search.trim().length > 0 || filter !== 'all';

  return (
    <div data-testid="timer-list-view" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)]">
      <div className="flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-3)]">
        <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
          <h2 className={cn('text-foreground', chromeSansRole('primary'))}>Timers</h2>
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            Server-owned schedules bound to <code>worker_execution</code> or <code>session_submit_execution</code>.
          </p>
        </div>
        <Button type="button" size="sm" data-testid="timer-create-button" onClick={() => onCreate()}>
          <Plus aria-hidden className="size-[length:var(--nession-icon-sm)]" />
          New Timer
        </Button>
      </div>

      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <div className="relative min-w-0 flex-1">
          <Search
            aria-hidden
            className="pointer-events-none absolute top-1/2 left-[var(--nession-shell-space-2)] size-[length:var(--nession-icon-sm)] -translate-y-1/2 text-muted-foreground"
          />
          <Input
            data-testid="timer-search-input"
            aria-label="Search Timers"
            placeholder="Search timers…"
            value={search}
            onChange={(event) => onSearchChange(event.target.value)}
            className="pl-[var(--nession-shell-space-5)]"
          />
        </div>
        <Select
          value={filter}
          onValueChange={(next) => {
            if (next) {
              onFilterChange(next as TimerFilterMode);
            }
          }}
        >
          <SelectTrigger
            data-testid="timer-filter-select"
            aria-label="Filter Timers"
            size="field"
            className="w-auto"
          >
            <span className="truncate">{TIMER_FILTER_LABELS[filter]}</span>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="all">{TIMER_FILTER_LABELS.all}</SelectItem>
            <SelectItem value="worker_execution">{TIMER_FILTER_LABELS.worker_execution}</SelectItem>
            <SelectItem value="session_submit_execution">{TIMER_FILTER_LABELS.session_submit_execution}</SelectItem>
            <SelectItem value="pending">{TIMER_FILTER_LABELS.pending}</SelectItem>
          </SelectContent>
        </Select>
      </div>

      {error ? (
        <div
          role="alert"
          data-testid="timer-list-error"
          className={cn(
            'rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] text-destructive',
            chromeSansRole('caption'),
          )}
        >
          {error}
        </div>
      ) : null}

      {loading ? (
        <div data-testid="timer-list-loading" className={cn('py-[var(--nession-shell-space-5)] text-center text-muted-foreground', chromeSansRole('caption'))}>
          Loading Timers…
        </div>
      ) : timers.length === 0 ? (
        <div
          data-testid={hasQuery ? 'timer-search-empty' : 'timer-empty-state'}
          className="flex flex-col items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-dashed border-border px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-5)] text-center"
        >
          <p className={cn('text-foreground', chromeSansRole('secondary'))}>
            {hasQuery ? 'No timers match your search' : 'Create a Timer'}
          </p>
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            {hasQuery ? 'Change your search or clear the filter.' : 'Choose a Worker template or pin a live Session.'}
          </p>
        </div>
      ) : (
        <ul data-testid="timer-resource-list" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)]">
          {timers.map((entry) => (
            <TimerListRow key={entry.timer.timer_id} entry={entry} projects={projects} isAgentOnline={isAgentOnline} onSelect={onSelect} />
          ))}
        </ul>
      )}
    </div>
  );
}
