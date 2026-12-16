import { useRef, useState, type ReactNode, type RefObject } from 'react';
import { Filter, X } from 'lucide-react';
import { SearchBar } from '@/product/session/components/SearchBar';
import { Button } from '@/components/ui/button';
import { RefreshButton } from '@/components/ui/RefreshButton';
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@/components/ui/select';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { SidebarSectionHead } from './SidebarSectionHead';
import { shellMotionClass, shellRowControlMinClass } from '@/app/shellStyles';

export interface SessionFilterOption {
  value: string;
  label: string;
}

export interface SessionFilterField {
  label: string;
  value: string;
  options: SessionFilterOption[];
  onChange: (value: string) => void;
}

function SessionNavigationSelect({ label, value, options, onChange }: SessionFilterField) {
  return (
    <Select
      value={value}
      items={options}
      onValueChange={(next) => { if (next !== null) {onChange(next);} }}
    >
      <SelectTrigger size="sm" aria-label={label} className="max-w-full">
        <SelectValue>{options.find((option) => option.value === value)?.label ?? value}</SelectValue>
      </SelectTrigger>
      <SelectContent align="end">
        {options.map((option) => (
          <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

export interface SessionListHeaderProps {
  searchOpen: boolean;
  viewActions: ReactNode;
  searchQuery: string;
  setSearchQuery: (query: string) => void;
  filters: SessionFilterField[];
  sort: SessionFilterField;
  relationshipControl?: ReactNode;
  onRefresh: () => void;
  loadingSessions: boolean;
  searchInputRef?: RefObject<HTMLInputElement | null>;
}

export function SessionListHeader({
  searchOpen, viewActions, searchQuery, setSearchQuery, filters, sort, relationshipControl,
  onRefresh, loadingSessions, searchInputRef,
}: SessionListHeaderProps) {
  const [filtersOpen, setFiltersOpen] = useState(false);
  const filterButtonRef = useRef<HTMLButtonElement>(null);
  const active = filters.filter((field) => field.value);

  return (
    <div
      data-testid="session-list-header"
      className="flex shrink-0 flex-col gap-[var(--nession-shell-space-2)] pb-[var(--nession-shell-space-1)]"
    >
      <div id="sidebar-search-field" hidden={!searchOpen} className="px-[var(--nession-shell-space-2)]">
        {searchOpen && (
          <SearchBar
            searchQuery={searchQuery}
            setSearchQuery={setSearchQuery}
            statusFilter="all" setStatusFilter={() => {}}
            onlineCount={0} offlineCount={0} showStatusFilters={false}
            placeholder="Search sessions..."
            inputAriaLabel="Search sessions"
            inputClassName={cn('h-[length:var(--nession-control-lg)] rounded-[var(--nession-radius-control)]', chromeSansRole('secondary'))}
            inputRef={searchInputRef}
          />
        )}
      </div>
      <SidebarSectionHead label="Sessions" action={(
        <div className="flex min-w-0 items-center">
          {viewActions}
          <Button
            type="button" variant="ghost" size="icon-sm"
            ref={filterButtonRef}
            data-testid="session-list-filters"
            aria-label="Filters"
            aria-expanded={filtersOpen}
            aria-controls="session-list-filters-panel"
            title="Filters and sort"
            onClick={() => setFiltersOpen((open) => !open)}
            className={cn('text-muted-foreground hover:text-foreground max-lg:size-[length:var(--nession-projects-actions-touch-size)]', shellMotionClass)}
          >
            <Filter className="size-[length:var(--nession-icon-sm)]" aria-hidden />
          </Button>
        </div>
      )} />
      {active.length > 0 && (
        <div className="flex flex-wrap gap-[var(--nession-shell-space-1)] px-[var(--nession-shell-space-2)]">
          {active.map((field) => (
            <button
              key={field.label} type="button" data-testid="session-list-filter-chip"
              aria-label={`Clear ${field.label} filter`}
              onClick={() => {
                field.onChange('');
                if (searchOpen) {searchInputRef?.current?.focus();}
                else {filterButtonRef.current?.focus();}
              }}
              className={cn(shellRowControlMinClass, shellMotionClass, 'flex min-w-0 items-center gap-[var(--nession-shell-space-1)] rounded-full bg-muted px-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('metadata'))}
            >
              <span className="truncate">{field.options.find((option) => option.value === field.value)?.label ?? field.value}</span>
              <X aria-hidden className="size-[length:var(--nession-icon-sm)] shrink-0" />
            </button>
          ))}
        </div>
      )}
      {filtersOpen && (
        <div
          id="session-list-filters-panel" data-testid="session-list-filters-panel"
          className="flex shrink-0 flex-col gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-2)]"
        >
          {[...filters, sort].map((field) => (
            <div key={field.label} className={cn('flex min-w-0 items-center justify-between gap-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('metadata'))}>
              <span className="shrink-0">{field.label}</span>
              <div className="min-w-0"><SessionNavigationSelect {...field} /></div>
            </div>
          ))}
          <div className="flex items-center justify-between gap-[var(--nession-shell-space-1)]">
            {relationshipControl}
            <RefreshButton onClick={onRefresh} loading={loadingSessions} variant="ghost" ariaLabel="Refresh sessions" />
          </div>
        </div>
      )}
    </div>
  );
}
