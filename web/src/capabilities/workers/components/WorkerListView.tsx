import { Bot, Play, Plus, Search } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import type { Project } from '@/product/project/types';
import { cn } from '@/shared/lib/utils';
import { chromeLabelRole, chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { WorkerDefinition } from '../WorkerPlugin';
import {
  formatLaunchModeLabel,
  formatProviderLabel,
  formatWorkerEnvLabel,
  formatWorkerTargetLabel,
  type WorkerFilterMode,
} from '../model';

export interface WorkerListViewProps {
  workers: readonly WorkerDefinition[];
  projects?: readonly Project[];
  loading: boolean;
  error: string | null;
  search: string;
  filter: WorkerFilterMode;
  onSearchChange: (value: string) => void;
  onFilterChange: (value: WorkerFilterMode) => void;
  onSelect: (workerId: string) => void;
  onCreate: () => void;
  onQuickRun: (workerId: string) => void;
}

const FILTERS: readonly { id: WorkerFilterMode; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'project', label: 'Project' },
  { id: 'direct', label: 'Direct' },
];

function WorkerRow({
  worker,
  projects,
  onSelect,
  onQuickRun,
}: {
  worker: WorkerDefinition;
  projects?: readonly Project[];
  onSelect: (workerId: string) => void;
  onQuickRun: (workerId: string) => void;
}) {
  return (
    <li
      data-testid={`worker-row-${worker.worker_id}`}
      className="flex min-w-0 items-center justify-between gap-[var(--nession-shell-space-3)] rounded-[var(--nession-radius-surface)] border border-border px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-3)] transition-colors hover:bg-muted/40"
    >
      <button
        type="button"
        className="flex min-w-0 flex-1 flex-col items-start gap-[var(--nession-shell-space-1)] text-left"
        onClick={() => onSelect(worker.worker_id)}
      >
        <div className="flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('truncate text-foreground', chromeSansRole('primary'))}>{worker.name}</span>
          <Badge variant="outline" className={chromeMonoRole('metadata')}>r{worker.revision}</Badge>
          <Badge variant="secondary" className={chromeLabelRole('metadata')}>
            {worker.target.kind === 'project' ? 'Project' : 'Direct'}
          </Badge>
        </div>
        {worker.description ? (
          <p className={cn('line-clamp-1 text-muted-foreground', chromeSansRole('caption'))}>{worker.description}</p>
        ) : null}
        <div className={cn('flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('metadata'))}>
          <span>{formatProviderLabel(worker.provider_id)}</span>
          <span>·</span>
          <span>{formatLaunchModeLabel(worker.launch_mode)}</span>
          <span>·</span>
          <span className="truncate">{formatWorkerTargetLabel(worker.target, projects)}</span>
          <span>·</span>
          <span className="truncate">{formatWorkerEnvLabel(worker.env_selection)}</span>
        </div>
      </button>
      <Button type="button" size="sm" variant="outline" data-testid={`worker-quick-run-${worker.worker_id}`} onClick={() => onQuickRun(worker.worker_id)}>
        <Play aria-hidden className="size-[length:var(--nession-icon-sm)]" />
        Run
      </Button>
    </li>
  );
}

export function WorkerListView({
  workers,
  projects,
  loading,
  error,
  search,
  filter,
  onSearchChange,
  onFilterChange,
  onSelect,
  onCreate,
  onQuickRun,
}: WorkerListViewProps) {
  return (
    <div data-testid="worker-list-view" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)]">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="min-w-0">
          <h2 className={cn('text-foreground', chromeSansRole('title'))}>Workers</h2>
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            Reusable execution templates. Model, account, and credentials live in #170 ENV profiles.
          </p>
        </div>
        <Button data-testid="worker-create-button" size="sm" onClick={() => onCreate()}>
          <Plus aria-hidden className="size-[length:var(--nession-icon-sm)]" />
          New Worker
        </Button>
      </div>
      <div className="flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <div className="flex min-w-0 flex-1 items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-input bg-background px-[var(--nession-shell-space-2)]">
          <Search aria-hidden className="size-[length:var(--nession-icon-sm)] shrink-0 text-muted-foreground" />
          <Input data-testid="worker-search-input" value={search} onChange={(e) => onSearchChange(e.target.value)} placeholder="Search workers by name, ID, or provider…" className="border-0 bg-transparent px-0 shadow-none focus-visible:ring-0" />
        </div>
        <div className="flex items-center gap-[var(--nession-shell-space-1)]" role="tablist" aria-label="Filter workers">
          {FILTERS.map((item) => (
            <Button key={item.id} type="button" size="sm" variant={filter === item.id ? 'secondary' : 'ghost'} data-testid={`worker-filter-${item.id}`} onClick={() => onFilterChange(item.id)}>
              {item.label}
            </Button>
          ))}
        </div>
      </div>
      {error ? (
        <p role="alert" data-testid="worker-list-error" className={cn('rounded-[var(--nession-radius-surface)] bg-destructive/10 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-destructive', chromeSansRole('caption'))}>
          {error}
        </p>
      ) : null}
      {loading && workers.length === 0 ? (
        <p data-testid="worker-list-loading" className={cn('text-muted-foreground', chromeSansRole('caption'))}>Loading Workers…</p>
      ) : workers.length === 0 ? (
        <div data-testid="worker-list-empty" className="flex flex-col items-start gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-dashed border-border p-[var(--nession-shell-space-4)]">
          <div className="flex items-center gap-[var(--nession-shell-space-2)] text-foreground">
            <Bot aria-hidden className="size-[length:var(--nession-icon-md)] text-muted-foreground" />
            <span className={chromeSansRole('secondary')}>No Workers configured yet</span>
          </div>
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>Create a reusable template for Project-backed or Direct Agent launches with automatic Work prompt augmentation.</p>
          <Button size="sm" variant="outline" onClick={() => onCreate()}>Create first Worker</Button>
        </div>
      ) : (
        <ul data-testid="worker-list" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)]">
          {workers.map((worker) => (
            <WorkerRow key={worker.worker_id} worker={worker} projects={projects} onSelect={onSelect} onQuickRun={onQuickRun} />
          ))}
        </ul>
      )}
    </div>
  );
}
