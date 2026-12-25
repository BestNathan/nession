import { useEffect, useRef, type RefObject } from 'react';
import { RefreshCw } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import type { SessionFilterFacetOption } from '@/app/patterns/SessionFiltersPopover';
import type { WebSessionView } from '@/app/webSessionNavigation';
import {
  EXTENDED_REACHABILITY_LABELS,
  SESSION_PROVIDER_FACET_OPTIONS,
  SESSION_STATUS_FACET_OPTIONS,
  toggleMultiFilterValue,
  type SessionMultiSelectFilters,
  type SessionProjectScope,
  type SessionReachabilityFacet,
} from '@/product/session/model/sessionAttention';
import { cn } from '@/shared/lib/utils';
import { bodyAppClass, metadataAppClass } from './appTypography';
import type { AppSessionSortKey, AppSessionSortOption } from './useAppSessionsModel';

const ALL_REACH_OPTIONS: readonly { value: SessionReachabilityFacet; label: string }[] = [
  { value: 'online', label: EXTENDED_REACHABILITY_LABELS.online },
  { value: 'offline', label: EXTENDED_REACHABILITY_LABELS.offline },
  { value: 'unknown', label: EXTENDED_REACHABILITY_LABELS.unknown },
  { value: 'degraded', label: EXTENDED_REACHABILITY_LABELS.degraded },
];

export interface AppSessionsFilterSheetProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  triggerRef: RefObject<HTMLButtonElement | null>;
  view: WebSessionView;
  projectScope: SessionProjectScope;
  projectScopeOptions: readonly { value: string; label: string }[];
  onProjectScopeChange: (scope: SessionProjectScope) => void;
  filters: SessionMultiSelectFilters;
  onFiltersChange: (next: SessionMultiSelectFilters) => void;
  agentOptions: readonly SessionFilterFacetOption[];
  sortKey: AppSessionSortKey;
  sortOptions: readonly AppSessionSortOption[];
  onSortChange: (key: AppSessionSortKey) => void;
  relationshipMode: boolean;
  onRelationshipModeChange: (enabled: boolean) => void;
  matchingCount: number;
  hasAnyActive: boolean;
  onClearAll: () => void;
  onRefresh: () => void;
  refreshing: boolean;
}

function AppSheetFacetGroup({
  legend,
  facet,
  options,
  selectedValues,
  onToggle,
}: {
  legend: string;
  facet: keyof SessionMultiSelectFilters;
  options: readonly SessionFilterFacetOption[];
  selectedValues: readonly string[];
  onToggle: (value: string) => void;
}) {
  if (options.length === 0) {
    return null;
  }
  return (
    <fieldset className="m-0 flex min-w-0 flex-col gap-[var(--nession-shell-space-1)] border-0 p-0">
      <legend
        className={cn(
          'mb-[var(--nession-shell-space-1)] text-muted-foreground',
          metadataAppClass,
        )}
      >
        {legend}
      </legend>
      <div className="flex flex-wrap gap-[var(--nession-shell-space-1)]">
        {options.map((option) => {
          const active = selectedValues.includes(option.value);
          return (
            <Button
              key={option.value}
              type="button"
              size="sm"
              variant={active ? 'default' : 'outline'}
              data-facet={facet}
              data-value={option.value}
              aria-pressed={active}
              onClick={() => onToggle(option.value)}
              className={cn(
                'min-h-[length:var(--nession-control-md)]',
                bodyAppClass,
              )}
            >
              {option.label}
            </Button>
          );
        })}
      </div>
    </fieldset>
  );
}

function AppSheetSelectField({
  label,
  value,
  options,
  onChange,
}: {
  label: string;
  value: string;
  options: readonly { value: string; label: string }[];
  onChange: (next: string) => void;
}) {
  const activeLabel =
    options.find((opt) => opt.value === value)?.label ?? value;
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
      <span className={cn('text-muted-foreground', metadataAppClass)}>
        {label}
      </span>
      <Select
        value={value}
        items={[...options]}
        onValueChange={(next) => {
          if (next !== null) {
            onChange(next);
          }
        }}
      >
        <SelectTrigger
          aria-label={label}
          className={cn(
            'min-h-[length:var(--nession-control-md)] w-full',
            bodyAppClass,
          )}
        >
          <SelectValue>{activeLabel}</SelectValue>
        </SelectTrigger>
        <SelectContent align="start">
          {options.map((opt) => (
            <SelectItem key={opt.value} value={opt.value}>
              {opt.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

function AppFilterSheetBody(props: AppSessionsFilterSheetProps) {
  const { filters, onFiltersChange } = props;
  return (
    <DialogBody
      data-testid="session-filters-body"
      className="flex flex-col gap-[var(--nession-shell-space-3)]"
    >
      <AppSheetSelectField
        label="Project"
        value={props.projectScope}
        options={props.projectScopeOptions}
        onChange={(next) =>
          props.onProjectScopeChange((next || 'all') as SessionProjectScope)
        }
      />
      <AppSheetFacetGroup
        legend="Agent"
        facet="agent"
        options={props.agentOptions}
        selectedValues={filters.agent}
        onToggle={(value) =>
          onFiltersChange(toggleMultiFilterValue(filters, 'agent', value))
        }
      />
      <AppSheetFacetGroup
        legend="Agent status"
        facet="reach"
        options={ALL_REACH_OPTIONS}
        selectedValues={filters.reach}
        onToggle={(value) =>
          onFiltersChange(
            toggleMultiFilterValue(
              filters,
              'reach',
              value as SessionMultiSelectFilters['reach'][number],
            ),
          )
        }
      />
      <AppSheetFacetGroup
        legend="Session status"
        facet="status"
        options={SESSION_STATUS_FACET_OPTIONS}
        selectedValues={filters.status}
        onToggle={(value) =>
          onFiltersChange(
            toggleMultiFilterValue(
              filters,
              'status',
              value as SessionMultiSelectFilters['status'][number],
            ),
          )
        }
      />
      <AppSheetFacetGroup
        legend="Provider"
        facet="provider"
        options={SESSION_PROVIDER_FACET_OPTIONS}
        selectedValues={filters.provider}
        onToggle={(value) =>
          onFiltersChange(
            toggleMultiFilterValue(
              filters,
              'provider',
              value as SessionMultiSelectFilters['provider'][number],
            ),
          )
        }
      />
      <AppSheetSelectField
        label="Sort by"
        value={props.sortKey}
        options={props.sortOptions}
        onChange={(next) => props.onSortChange(next as AppSessionSortKey)}
      />
      {props.view === 'flat' ? (
        <label
          className={cn(
            'flex min-h-[length:var(--nession-control-md)] cursor-pointer items-center justify-between gap-[var(--nession-shell-space-2)] border-t pt-[var(--nession-shell-space-2)]',
            bodyAppClass,
          )}
        >
          <span>Show session relationships</span>
          <Checkbox
            checked={props.relationshipMode}
            onCheckedChange={(checked) =>
              props.onRelationshipModeChange(Boolean(checked))
            }
          />
        </label>
      ) : null}
    </DialogBody>
  );
}

function AppFilterSheetFooter({
  matchingCount,
  hasAnyActive,
  refreshing,
  onRefresh,
  onClearAll,
  onDone,
}: {
  matchingCount: number;
  hasAnyActive: boolean;
  refreshing: boolean;
  onRefresh: () => void;
  onClearAll: () => void;
  onDone: () => void;
}) {
  return (
    <DialogFooter className="flex-row flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)] pb-[max(var(--nession-shell-space-3),env(safe-area-inset-bottom))] sm:flex-row sm:justify-between">
      <Button
        type="button"
        variant="outline"
        size="sm"
        data-testid="app-sessions-sheet-refresh"
        aria-label="Refresh sessions"
        disabled={refreshing}
        onClick={() => onRefresh()}
        className={cn('min-h-[length:var(--nession-control-md)]', bodyAppClass)}
      >
        <RefreshCw
          className={cn(
            'size-[length:var(--nession-icon-sm)]',
            refreshing && 'animate-spin',
          )}
          aria-hidden
        />
        {refreshing ? 'Refreshing…' : 'Refresh'}
      </Button>
      <span
        data-testid="session-filters-matching"
        aria-live="polite"
        className={cn(
          'tabular-nums text-muted-foreground',
          metadataAppClass,
        )}
      >
        {matchingCount} matching
      </span>
      <div className="flex items-center gap-[var(--nession-shell-space-2)]">
        <Button
          type="button"
          variant="outline"
          size="sm"
          data-testid="session-filters-clear"
          disabled={!hasAnyActive}
          onClick={() => onClearAll()}
          className={cn('min-h-[length:var(--nession-control-md)]', bodyAppClass)}
        >
          Clear all
        </Button>
        <Button
          type="button"
          variant="default"
          size="sm"
          data-testid="session-filters-done"
          onClick={() => onDone()}
          className={cn('min-h-[length:var(--nession-control-md)]', bodyAppClass)}
        >
          Done
        </Button>
      </div>
    </DialogFooter>
  );
}

/**
 * Mobile App bottom sheet for Session filtering, sorting, relationship mode
 * and manual refresh (#5670). Reuses the canonical `Dialog` sheet variant so
 * focus containment, scrim dismissal, Escape handling and internal body scroll
 * stay owned by `components/ui/dialog.tsx`.
 */
export function AppSessionsFilterSheet(props: AppSessionsFilterSheetProps) {
  const { open, onOpenChange, triggerRef } = props;
  const wasOpenRef = useRef(false);

  useEffect(() => {
    if (wasOpenRef.current && !open) {
      requestAnimationFrame(() => {
        triggerRef.current?.focus({ preventScroll: true });
      });
    }
    wasOpenRef.current = open;
  }, [open, triggerRef]);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        id="session-list-filters-panel"
        variant="sheet"
        data-experience="app"
        data-testid="session-list-filters-panel"
        aria-label="Filters and sort"
      >
        <DialogHeader>
          <DialogTitle>Filters &amp; sort</DialogTitle>
          <DialogDescription className="sr-only">
            Filter, sort, and refresh sessions
          </DialogDescription>
        </DialogHeader>
        <AppFilterSheetBody {...props} />
        <AppFilterSheetFooter
          matchingCount={props.matchingCount}
          hasAnyActive={props.hasAnyActive}
          refreshing={props.refreshing}
          onRefresh={props.onRefresh}
          onClearAll={props.onClearAll}
          onDone={() => onOpenChange(false)}
        />
      </DialogContent>
    </Dialog>
  );
}
