import { useEffect, useRef, type ReactNode, type RefObject } from 'react';
import { Filter, X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from '@/components/ui/popover';
import { bodyAppClass } from '@/app/experiences/app/appTypography';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import {
  countActiveSessionFilters,
  SESSION_PROVIDER_FACET_OPTIONS,
  SESSION_REACHABILITY_FACET_OPTIONS,
  SESSION_STATUS_FACET_OPTIONS,
  toggleMultiFilterValue,
  type SessionMultiSelectFilters,
  type SessionReachabilityFacet,
} from '@/product/session/model/sessionAttention';

export interface SessionFilterFacetOption {
  value: string;
  label: string;
}

export interface SessionFiltersPopoverProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  experience: 'web' | 'app';
  filters: SessionMultiSelectFilters;
  onFiltersChange: (next: SessionMultiSelectFilters) => void;
  onClearAll: () => void;
  agentOptions: readonly SessionFilterFacetOption[];
  extraReachOptions?: readonly { value: SessionReachabilityFacet; label: string }[];
  matchingCount: number;
  triggerRef?: RefObject<HTMLButtonElement | null>;
  triggerClassName?: string;
  /** Owning Sidebar / App Sessions root used to dismiss on list scroll. */
  scrollRootRef?: RefObject<HTMLElement | null>;
  /** Optional sort / relationship / refresh controls rendered in the popover body. */
  extraControls?: ReactNode;
}

function FacetFieldset({
  legend,
  facet,
  options,
  selectedValues,
  onToggle,
  isApp,
}: {
  legend: string;
  facet: keyof SessionMultiSelectFilters;
  options: readonly SessionFilterFacetOption[];
  selectedValues: readonly string[];
  onToggle: (value: string) => void;
  isApp: boolean;
}) {
  if (options.length === 0) {
    return null;
  }
  const controlRoleClass = isApp ? bodyAppClass : chromeSansRole('metadata');
  return (
    <fieldset className="m-0 flex min-w-0 flex-col gap-[var(--nession-shell-space-1)] border-0 p-0">
      <legend
        className={cn(
          'mb-[var(--nession-shell-space-1)] text-muted-foreground',
          chromeSansRole('metadata'),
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
                isApp
                  ? 'min-h-[length:var(--nession-control-md)]'
                  : 'h-[length:var(--nession-control-sm)] px-[var(--nession-shell-space-2)]',
                controlRoleClass,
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

function useDismissPopoverOnListScroll(
  open: boolean,
  onOpenChange: (open: boolean) => void,
  triggerRef: RefObject<HTMLButtonElement | null>,
  scrollRootRef?: RefObject<HTMLElement | null>,
) {
  useEffect(() => {
    if (!open) {
      return;
    }
    const root =
      scrollRootRef?.current ??
      triggerRef.current?.closest(
        '[data-testid="sidebar"], [data-testid="app-sessions-surface"]',
      );
    if (!root) {
      return;
    }
    const closeOnScroll = (event: Event) => {
      const target = event.target;
      if (
        target instanceof Node &&
        document
          .querySelector('[data-testid="session-list-filters-panel"]')
          ?.contains(target)
      ) {
        return;
      }
      onOpenChange(false);
    };
    root.addEventListener('scroll', closeOnScroll, { capture: true, passive: true });
    return () => {
      root.removeEventListener('scroll', closeOnScroll, { capture: true });
    };
  }, [open, onOpenChange, triggerRef, scrollRootRef]);
}

function PopoverHeader({
  isApp,
  onClose,
}: {
  isApp: boolean;
  onClose: () => void;
}) {
  return (
    <div
      data-slot="popover-header"
      className="flex shrink-0 items-center justify-between gap-[var(--nession-shell-space-2)] border-b px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]"
    >
      <h2
        className={cn(
          'min-w-0 flex-1 truncate',
          isApp ? bodyAppClass : chromeSansRole('secondary'),
        )}
      >
        Session filters
      </h2>
      <Button
        type="button"
        variant="ghost"
        size={isApp ? 'icon' : 'icon-sm'}
        data-testid="session-filters-close"
        aria-label="Close filters"
        onClick={onClose}
        className={cn(
          'text-muted-foreground hover:text-foreground',
          isApp && 'size-[length:var(--nession-control-md)]',
        )}
      >
        <X className="size-[length:var(--nession-icon-sm)]" aria-hidden />
      </Button>
    </div>
  );
}

function PopoverFacetsBody({
  isApp,
  filters,
  onFiltersChange,
  agentOptions,
  reachOptions,
  extraControls,
}: {
  isApp: boolean;
  filters: SessionMultiSelectFilters;
  onFiltersChange: (next: SessionMultiSelectFilters) => void;
  agentOptions: readonly SessionFilterFacetOption[];
  reachOptions: readonly SessionFilterFacetOption[];
  extraControls?: ReactNode;
}) {
  return (
    <div
      data-testid="session-filters-body"
      className="flex min-h-0 flex-1 flex-col gap-[var(--nession-shell-space-3)] overflow-y-auto overscroll-contain px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]"
    >
      <FacetFieldset
        legend="Session status"
        facet="status"
        options={SESSION_STATUS_FACET_OPTIONS}
        selectedValues={filters.status}
        isApp={isApp}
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
      <FacetFieldset
        legend="Provider"
        facet="provider"
        options={SESSION_PROVIDER_FACET_OPTIONS}
        selectedValues={filters.provider}
        isApp={isApp}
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
      <FacetFieldset
        legend="Agent"
        facet="agent"
        options={agentOptions}
        selectedValues={filters.agent}
        isApp={isApp}
        onToggle={(value) =>
          onFiltersChange(toggleMultiFilterValue(filters, 'agent', value))
        }
      />
      <FacetFieldset
        legend="Agent status"
        facet="reach"
        options={reachOptions}
        selectedValues={filters.reach}
        isApp={isApp}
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
      {extraControls ? (
        <div className="flex flex-col gap-[var(--nession-shell-space-2)] border-t pt-[var(--nession-shell-space-2)]">
          {extraControls}
        </div>
      ) : null}
    </div>
  );
}

function PopoverFooter({
  isApp,
  activeCount,
  matchingCount,
  onClearAll,
  onDone,
}: {
  isApp: boolean;
  activeCount: number;
  matchingCount: number;
  onClearAll: () => void;
  onDone: () => void;
}) {
  const actionRoleClass = isApp ? bodyAppClass : chromeSansRole('metadata');
  return (
    <div
      data-slot="popover-footer"
      className="flex shrink-0 items-center justify-between gap-[var(--nession-shell-space-2)] border-t bg-popover px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]"
    >
      <Button
        type="button"
        variant="outline"
        size="sm"
        data-testid="session-filters-clear"
        disabled={activeCount === 0}
        onClick={onClearAll}
        className={cn(
          isApp && 'min-h-[length:var(--nession-control-md)]',
          actionRoleClass,
        )}
      >
        Clear all
      </Button>
      <span
        data-testid="session-filters-matching"
        aria-live="polite"
        className={cn(
          'min-w-0 flex-1 truncate text-center tabular-nums text-muted-foreground',
          chromeSansRole('metadata'),
        )}
      >
        {matchingCount} matching
      </span>
      <Button
        type="button"
        variant="default"
        size="sm"
        data-testid="session-filters-done"
        onClick={onDone}
        className={cn(
          isApp && 'min-h-[length:var(--nession-control-md)]',
          actionRoleClass,
        )}
      >
        Done
      </Button>
    </div>
  );
}

/**
 * Unified anchored non-modal Session Filters Popover for Web and App (#5658).
 */
export function SessionFiltersPopover({
  open,
  onOpenChange,
  experience,
  filters,
  onFiltersChange,
  onClearAll,
  agentOptions,
  extraReachOptions,
  matchingCount,
  triggerRef,
  triggerClassName,
  scrollRootRef,
  extraControls,
}: SessionFiltersPopoverProps) {
  const internalTriggerRef = useRef<HTMLButtonElement>(null);
  const resolvedTriggerRef = triggerRef ?? internalTriggerRef;
  const activeCount = countActiveSessionFilters(filters);
  const isApp = experience === 'app';

  useDismissPopoverOnListScroll(open, onOpenChange, resolvedTriggerRef, scrollRootRef);

  const reachOptions = [
    ...SESSION_REACHABILITY_FACET_OPTIONS,
    ...(extraReachOptions ?? []).filter(
      (opt) => !SESSION_REACHABILITY_FACET_OPTIONS.some((base) => base.value === opt.value),
    ),
  ];

  function closeAndFocusTrigger() {
    onOpenChange(false);
    requestAnimationFrame(() => {
      resolvedTriggerRef.current?.focus({ preventScroll: true });
    });
  }

  return (
    <Popover modal={false} open={open} onOpenChange={onOpenChange}>
      <PopoverTrigger
        render={
          <Button
            type="button"
            variant="ghost"
            size={isApp ? 'icon' : 'icon-sm'}
            ref={resolvedTriggerRef}
            data-testid="session-list-filters"
            aria-label="Filters"
            aria-expanded={open}
            aria-controls={open ? 'session-list-filters-panel' : undefined}
            title={isApp ? undefined : 'Filters and sort'}
            className={cn('relative', triggerClassName)}
          />
        }
      >
        <Filter className="size-[length:var(--nession-icon-sm)]" aria-hidden />
        {activeCount > 0 ? (
          <span
            data-testid="session-list-filters-count"
            className={cn(
              'ml-[var(--nession-shell-space-1)] tabular-nums text-foreground',
              chromeSansRole('caption'),
            )}
          >
            {activeCount}
          </span>
        ) : null}
      </PopoverTrigger>
      <PopoverContent
        id="session-list-filters-panel"
        data-testid="session-list-filters-panel"
        aria-label="Session filters"
        initialFocus={false}
        side={isApp ? 'bottom' : 'right'}
        align={isApp ? 'end' : 'start'}
        sideOffset={6}
        className="w-[length:var(--nession-overlay-filter-popover-width)] max-h-[length:var(--nession-overlay-filter-popover-max-height)] gap-0 overflow-hidden p-0"
      >
        <PopoverHeader isApp={isApp} onClose={closeAndFocusTrigger} />
        <PopoverFacetsBody
          isApp={isApp}
          filters={filters}
          onFiltersChange={onFiltersChange}
          agentOptions={agentOptions}
          reachOptions={reachOptions}
          extraControls={extraControls}
        />
        <PopoverFooter
          isApp={isApp}
          activeCount={activeCount}
          matchingCount={matchingCount}
          onClearAll={onClearAll}
          onDone={closeAndFocusTrigger}
        />
      </PopoverContent>
    </Popover>
  );
}
