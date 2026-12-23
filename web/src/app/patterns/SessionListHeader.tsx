import { useRef, useState, type ReactNode, type RefObject } from 'react';
import { X } from 'lucide-react';
import { SearchBar } from '@/product/session/components/SearchBar';
import { RefreshButton } from '@/components/ui/RefreshButton';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import {
  SessionFiltersPopover,
  type SessionFilterFacetOption,
} from './SessionFiltersPopover';
import {
  type ActiveFilterChipDescriptor,
  type SessionMultiSelectFilters,
  type SessionReachabilityFacet,
} from '@/product/session/model/sessionAttention';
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

function SessionNavigationSelect({
  label,
  value,
  options,
  onChange,
}: SessionFilterField) {
  return (
    <Select
      value={value}
      items={options}
      onValueChange={(next) => {
        if (next !== null) {
          onChange(next);
        }
      }}
    >
      <SelectTrigger size="sm" aria-label={label} className="max-w-full">
        <SelectValue>
          {options.find((option) => option.value === value)?.label ?? value}
        </SelectValue>
      </SelectTrigger>
      <SelectContent align="end">
        {options.map((option) => (
          <SelectItem key={option.value} value={option.value}>
            {option.label}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function SessionFilterExtraControls({
  projectScopeField,
  sort,
  relationshipControl,
  onRefresh,
  loadingSessions,
}: {
  projectScopeField?: SessionFilterField;
  sort: SessionFilterField;
  relationshipControl?: ReactNode;
  onRefresh: () => void;
  loadingSessions: boolean;
}) {
  return (
    <>
      {projectScopeField ? (
        <div
          className={cn(
            'flex min-w-0 items-center justify-between gap-[var(--nession-shell-space-2)] text-muted-foreground',
            chromeSansRole('metadata'),
          )}
        >
          <span className="shrink-0">{projectScopeField.label}</span>
          <div className="min-w-0">
            <SessionNavigationSelect {...projectScopeField} />
          </div>
        </div>
      ) : null}
      <div
        className={cn(
          'flex min-w-0 items-center justify-between gap-[var(--nession-shell-space-2)] text-muted-foreground',
          chromeSansRole('metadata'),
        )}
      >
        <span className="shrink-0">{sort.label}</span>
        <div className="min-w-0">
          <SessionNavigationSelect {...sort} />
        </div>
      </div>
      <div className="flex items-center justify-between gap-[var(--nession-shell-space-1)]">
        {relationshipControl}
        <RefreshButton
          onClick={onRefresh}
          loading={loadingSessions}
          variant="ghost"
          ariaLabel="Refresh sessions"
        />
      </div>
    </>
  );
}

function ActiveFilterChipBar({
  activeChips,
  onRemoveChip,
  searchOpen,
  searchInputRef,
  filterButtonRef,
}: {
  activeChips: readonly ActiveFilterChipDescriptor[];
  onRemoveChip: (chip: ActiveFilterChipDescriptor) => void;
  searchOpen: boolean;
  searchInputRef?: RefObject<HTMLInputElement | null>;
  filterButtonRef: RefObject<HTMLButtonElement | null>;
}) {
  if (activeChips.length === 0) {
    return null;
  }
  return (
    <div className="flex flex-wrap gap-[var(--nession-shell-space-1)] px-[var(--nession-shell-space-2)]">
      {activeChips.map((chip) => (
        <button
          key={chip.key}
          type="button"
          data-testid="session-list-filter-chip"
          aria-label={`Clear ${chip.label} filter`}
          onClick={() => {
            onRemoveChip(chip);
            if (searchOpen) {
              searchInputRef?.current?.focus();
            } else {
              filterButtonRef.current?.focus();
            }
          }}
          className={cn(
            shellRowControlMinClass,
            shellMotionClass,
            'flex min-w-0 items-center gap-[var(--nession-shell-space-1)] rounded-full bg-muted px-[var(--nession-shell-space-2)] text-muted-foreground',
            chromeSansRole('metadata'),
          )}
        >
          <span className="truncate">{chip.label}</span>
          <X aria-hidden className="size-[length:var(--nession-icon-sm)] shrink-0" />
        </button>
      ))}
    </div>
  );
}

export interface SessionListHeaderProps {
  searchOpen: boolean;
  viewActions: ReactNode;
  searchQuery: string;
  setSearchQuery: (query: string) => void;
  multiFilters: SessionMultiSelectFilters;
  onMultiFiltersChange: (next: SessionMultiSelectFilters) => void;
  onClearAllFilters: () => void;
  activeChips: readonly ActiveFilterChipDescriptor[];
  onRemoveChip: (chip: ActiveFilterChipDescriptor) => void;
  agentOptions: readonly SessionFilterFacetOption[];
  extraReachOptions?: readonly { value: SessionReachabilityFacet; label: string }[];
  matchingCount: number;
  projectScopeField?: SessionFilterField;
  sort: SessionFilterField;
  relationshipControl?: ReactNode;
  onRefresh: () => void;
  loadingSessions: boolean;
  searchInputRef?: RefObject<HTMLInputElement | null>;
  scrollRootRef?: RefObject<HTMLElement | null>;
}

export function SessionListHeader({
  searchOpen,
  viewActions,
  searchQuery,
  setSearchQuery,
  multiFilters,
  onMultiFiltersChange,
  onClearAllFilters,
  activeChips,
  onRemoveChip,
  agentOptions,
  extraReachOptions,
  matchingCount,
  projectScopeField,
  sort,
  relationshipControl,
  onRefresh,
  loadingSessions,
  searchInputRef,
  scrollRootRef,
}: SessionListHeaderProps) {
  const [filtersOpen, setFiltersOpen] = useState(false);
  const filterButtonRef = useRef<HTMLButtonElement>(null);

  return (
    <div
      data-testid="session-list-header"
      className="flex shrink-0 flex-col gap-[var(--nession-shell-space-2)] pb-[var(--nession-shell-space-1)]"
    >
      <div
        id="sidebar-search-field"
        hidden={!searchOpen}
        className="px-[var(--nession-shell-space-2)]"
      >
        {searchOpen ? (
          <SearchBar
            searchQuery={searchQuery}
            setSearchQuery={setSearchQuery}
            statusFilter="all"
            setStatusFilter={() => {}}
            onlineCount={0}
            offlineCount={0}
            showStatusFilters={false}
            placeholder="Search sessions..."
            inputAriaLabel="Search sessions"
            inputClassName={cn(
              'h-[length:var(--nession-control-lg)] rounded-[var(--nession-radius-control)]',
              chromeSansRole('secondary'),
            )}
            inputRef={searchInputRef}
          />
        ) : null}
      </div>
      <SidebarSectionHead
        label="Sessions"
        action={
          <div className="flex min-w-0 items-center">
            {viewActions}
            <SessionFiltersPopover
              open={filtersOpen}
              onOpenChange={setFiltersOpen}
              experience="web"
              filters={multiFilters}
              onFiltersChange={onMultiFiltersChange}
              onClearAll={onClearAllFilters}
              agentOptions={agentOptions}
              extraReachOptions={extraReachOptions}
              matchingCount={matchingCount}
              triggerRef={filterButtonRef}
              scrollRootRef={scrollRootRef}
              triggerClassName={cn(
                'text-muted-foreground hover:text-foreground max-lg:size-[length:var(--nession-projects-actions-touch-size)]',
                shellMotionClass,
              )}
              extraControls={
                <SessionFilterExtraControls
                  projectScopeField={projectScopeField}
                  sort={sort}
                  relationshipControl={relationshipControl}
                  onRefresh={onRefresh}
                  loadingSessions={loadingSessions}
                />
              }
            />
          </div>
        }
      />
      <ActiveFilterChipBar
        activeChips={activeChips}
        onRemoveChip={onRemoveChip}
        searchOpen={searchOpen}
        searchInputRef={searchInputRef}
        filterButtonRef={filterButtonRef}
      />
    </div>
  );
}
