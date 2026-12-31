import { Plus, RefreshCw } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { resolveProjectLabel } from '@/capabilities/project';
import type { Project } from '@/product/project/types';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { NativeWorkStatus, WorkSessionBinding } from '../WorkPlugin';
import { formatWorkRef, type WorkRef } from '../model/workRef';
import type { WorkItemSummary, WorkSourceError } from '../model/types';
import {
  WORK_CARD_CLASS,
  WORK_EMPTY_CLASS,
  WORK_ERROR_BOX_CLASS,
  WORK_ICON_SM,
} from './workStyles';

export interface WorkNativeListProps {
  items: readonly WorkItemSummary[];
  bindings: readonly WorkSessionBinding[];
  projects?: readonly Project[];
  statusFilter: 'all' | NativeWorkStatus;
  loading: boolean;
  error: WorkSourceError | null;
  onStatusFilterChange: (next: 'all' | NativeWorkStatus) => void;
  onRefresh: () => void;
  onCreate: () => void;
  onSelect: (ref: WorkRef) => void;
}

const FILTERS: readonly { value: 'all' | NativeWorkStatus; label: string }[] = [
  { value: 'all', label: 'All' },
  { value: 'open', label: 'Open' },
  { value: 'in_progress', label: 'In progress' },
  { value: 'done', label: 'Done' },
  { value: 'archived', label: 'Archived' },
];

export function WorkNativeList({
  items,
  bindings,
  projects,
  statusFilter,
  loading,
  error,
  onStatusFilterChange,
  onRefresh,
  onCreate,
  onSelect,
}: WorkNativeListProps) {
  return (
    <div data-testid="nession-work-list" className="flex flex-col gap-[var(--nession-shell-space-3)]">
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div
          className="flex flex-wrap items-center gap-[var(--nession-shell-space-1)]"
          role="group"
          aria-label="Filter Nession Works"
        >
          {FILTERS.map((filter) => (
            <Button
              key={filter.value}
              type="button"
              size="sm"
              variant={statusFilter === filter.value ? 'default' : 'outline'}
              onClick={() => onStatusFilterChange(filter.value)}
            >
              {filter.label}
            </Button>
          ))}
        </div>
        <div className="flex items-center gap-[var(--nession-shell-space-2)]">
          <Button type="button" variant="outline" size="sm" onClick={() => onRefresh()}>
            <RefreshCw className={WORK_ICON_SM} aria-hidden />
            Refresh
          </Button>
          <Button type="button" size="sm" data-testid="work-new-button" onClick={() => onCreate()}>
            <Plus className={WORK_ICON_SM} aria-hidden />
            New Work
          </Button>
        </div>
      </div>

      {error ? (
        <div role="alert" className={WORK_ERROR_BOX_CLASS}>
          <p className={cn('text-destructive', chromeSansRole('caption'))}>{error.message}</p>
        </div>
      ) : null}

      {loading && items.length === 0 ? (
        <p className={cn('py-[var(--nession-shell-space-4)] text-center text-muted-foreground', chromeSansRole('caption'))}>
          Loading Nession Works…
        </p>
      ) : items.length === 0 ? (
        <div className={WORK_EMPTY_CLASS}>
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            No Native Works match this filter.
          </p>
        </div>
      ) : (
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
          {items.map((item) => {
            const refKey = formatWorkRef(item.ref);
            const itemBindings = bindings.filter(
              (b) => b.work_ref_kind === item.ref.work_ref_kind && b.work_ref_key === item.ref.work_ref_key,
            );
            return (
              <button
                key={refKey}
                type="button"
                data-work-ref={refKey}
                onClick={() => onSelect(item.ref)}
                className={cn(WORK_CARD_CLASS, 'w-full text-left transition-colors hover:bg-accent/50')}
              >
                <div className="flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-2)]">
                  <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
                    <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
                      <span className={cn('text-foreground', chromeSansRole('primary'))}>
                        {item.title}
                      </span>
                      <Badge variant="outline">{item.status}</Badge>
                      {item.projectId ? (
                        <Badge variant="secondary">
                          {resolveProjectLabel(item.projectId, projects)}
                        </Badge>
                      ) : null}
                    </div>
                    <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
                      {refKey}{item.updatedAt ? ` · ${item.updatedAt}` : ''}
                    </p>
                  </div>
                  <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-1)]">
                    {itemBindings.map((binding) => (
                      <Badge key={binding.binding_id} variant="secondary">
                        {binding.session_id.split(':').pop() ?? binding.session_id} · {binding.relation_state}
                      </Badge>
                    ))}
                  </div>
                </div>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
