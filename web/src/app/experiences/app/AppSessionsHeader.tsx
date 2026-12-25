import type { RefObject } from 'react';
import { Filter, FolderKanban, List, Plus, Search, Server, X } from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { SearchBar } from '@/product/session/components/SearchBar';
import { appHeaderBandClass } from '@/app/patterns/SessionHeader';
import {
  shellIconButtonClass,
  shellMotionClass,
  shellRowControlMinClass,
} from '@/app/shellStyles';
import { webSessionViews, type WebSessionView } from '@/app/webSessionNavigation';
import { cn } from '@/shared/lib/utils';
import {
  bodyAppClass,
  captionAppClass,
  primaryAppClass,
  titleAppClass,
} from './appTypography';

const VIEW_ICONS = {
  flat: List,
  project: FolderKanban,
  agent: Server,
} as const;

export interface AppSessionChipItem {
  key: string;
  label: string;
  ariaLabel: string;
  onRemove: () => void;
}

export interface AppSessionsHeaderProps {
  matchingCount: number;
  totalCount: number;
  filtering: boolean;
  searchOpen: boolean;
  searchToggleRef: RefObject<HTMLButtonElement | null>;
  onToggleSearch: () => void;
  view: WebSessionView;
  onViewChange: (view: WebSessionView) => void;
  filtersOpen: boolean;
  filterTriggerRef: RefObject<HTMLButtonElement | null>;
  activeFilterCount: number;
  relationshipMode: boolean;
  onOpenFilters: () => void;
  createDisabled: boolean;
  onCreate: () => void;
}

function AppSessionsViewMenu({
  view,
  onViewChange,
}: {
  view: WebSessionView;
  onViewChange: (view: WebSessionView) => void;
}) {
  const ViewIcon = VIEW_ICONS[view];
  const viewLabel =
    webSessionViews.find((option) => option.value === view)?.label ?? 'List';

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={
          <Button
            type="button"
            variant="ghost"
            size="icon"
            data-testid="app-sessions-view-trigger"
            aria-label="Session view"
            aria-description={viewLabel}
            title={`Session view · ${viewLabel}`}
            data-view={view}
            className={cn(
              shellIconButtonClass,
              'text-muted-foreground hover:text-foreground',
            )}
          />
        }
      >
        <ViewIcon className="size-[length:var(--nession-icon-sm)]" aria-hidden />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-max whitespace-nowrap">
        <DropdownMenuRadioGroup
          value={view}
          onValueChange={(value) => {
            const next = webSessionViews.find((option) => option.value === value);
            if (next) {
              onViewChange(next.value);
            }
          }}
        >
          {webSessionViews.map(({ value, label }) => {
            const OptionIcon = VIEW_ICONS[value];
            return (
              <DropdownMenuRadioItem key={value} value={value} closeOnClick>
                <OptionIcon aria-hidden />
                {label}
              </DropdownMenuRadioItem>
            );
          })}
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function AppSessionsHeader(props: AppSessionsHeaderProps) {
  const hasFilterIndicator =
    props.activeFilterCount > 0 || props.relationshipMode;

  return (
    <header
      data-testid="app-sessions-header"
      className={cn(appHeaderBandClass, 'justify-between')}
    >
      <div className="flex min-w-0 flex-1 items-baseline gap-[var(--nession-shell-space-2)]">
        <h1 className={cn('min-w-0 truncate', titleAppClass)}>Sessions</h1>
        <output
          data-testid="app-sessions-count"
          className={
            props.filtering
              ? cn(
                  'shrink-0 tabular-nums text-muted-foreground',
                  captionAppClass,
                )
              : 'sr-only'
          }
        >
          {props.filtering
            ? `${props.matchingCount} of ${props.totalCount}`
            : props.matchingCount}
        </output>
      </div>
      <div className="flex shrink-0 items-center">
        <Button
          type="button"
          variant="ghost"
          size="icon"
          ref={props.searchToggleRef}
          data-testid="app-sessions-search-toggle"
          aria-label="Search sessions"
          aria-expanded={props.searchOpen}
          aria-controls="app-sessions-search-row"
          data-active={props.searchOpen ? 'true' : undefined}
          className={cn(
            shellIconButtonClass,
            'text-muted-foreground hover:text-foreground',
            props.searchOpen && 'bg-accent text-accent-foreground',
          )}
          onClick={() => props.onToggleSearch()}
        >
          <Search className="size-[length:var(--nession-icon-sm)]" aria-hidden />
        </Button>
        <AppSessionsViewMenu
          view={props.view}
          onViewChange={props.onViewChange}
        />
        <Button
          type="button"
          variant="ghost"
          size="icon"
          ref={props.filterTriggerRef}
          data-testid="session-list-filters"
          aria-label="Filters"
          aria-haspopup="dialog"
          aria-expanded={props.filtersOpen}
          aria-controls={props.filtersOpen ? 'session-list-filters-panel' : undefined}
          data-active={hasFilterIndicator ? 'true' : undefined}
          className={cn(
            'relative',
            shellIconButtonClass,
            'text-muted-foreground hover:text-foreground',
            (props.filtersOpen || hasFilterIndicator) &&
              'bg-accent text-accent-foreground',
          )}
          onClick={() => props.onOpenFilters()}
        >
          <Filter className="size-[length:var(--nession-icon-sm)]" aria-hidden />
          {props.activeFilterCount > 0 ? (
            <span
              data-testid="session-list-filters-count"
              className={cn(
                'pointer-events-none absolute top-[var(--nession-shell-space-1)] right-[var(--nession-shell-space-1)] tabular-nums text-foreground',
                captionAppClass,
              )}
            >
              {props.activeFilterCount}
            </span>
          ) : props.relationshipMode ? (
            <span
              data-testid="session-list-filters-active-dot"
              aria-hidden
              className="pointer-events-none absolute top-[var(--nession-shell-space-2)] right-[var(--nession-shell-space-2)] size-[length:var(--nession-shell-status-dot-size)] rounded-full bg-foreground"
            />
          ) : null}
        </Button>
        <Button
          type="button"
          variant="ghost"
          size="icon"
          data-testid="create-session"
          aria-label="New Session"
          disabled={props.createDisabled}
          className={cn(
            shellIconButtonClass,
            'text-muted-foreground hover:text-foreground',
          )}
          onClick={() => props.onCreate()}
        >
          <Plus className="size-[length:var(--nession-icon-md)]" aria-hidden />
        </Button>
      </div>
    </header>
  );
}

export function AppSessionsSearchRow({
  open,
  searchQuery,
  setSearchQuery,
  inputRef,
  onClose,
}: {
  open: boolean;
  searchQuery: string;
  setSearchQuery: (query: string) => void;
  inputRef: RefObject<HTMLInputElement | null>;
  onClose: () => void;
}) {
  if (!open) {
    return null;
  }
  return (
    <div
      id="app-sessions-search-row"
      data-testid="app-sessions-search-row"
      className="shrink-0 px-[var(--nession-shell-space-2)] pb-[var(--nession-shell-space-2)]"
    >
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
        inputRef={inputRef}
        inputClassName={cn(
          'h-[length:var(--nession-control-md)] rounded-[var(--nession-radius-control)]',
          primaryAppClass,
          'md:text-[length:var(--nession-typography-primary-size)]',
        )}
        fieldAction={
          <Button
            type="button"
            variant="ghost"
            size="icon"
            data-testid="app-sessions-search-close"
            aria-label="Close search"
            className={cn(
              shellIconButtonClass,
              'text-muted-foreground hover:text-foreground',
            )}
            onClick={() => onClose()}
          >
            <X className="size-[length:var(--nession-icon-sm)]" aria-hidden />
          </Button>
        }
      />
    </div>
  );
}

export function AppSessionsActiveChips({
  chips,
}: {
  chips: readonly AppSessionChipItem[];
}) {
  if (chips.length === 0) {
    return null;
  }
  return (
    <div
      data-testid="app-sessions-active-chips"
      className="flex shrink-0 flex-wrap gap-[var(--nession-shell-space-1)] px-[var(--nession-shell-space-2)] pb-[var(--nession-shell-space-2)]"
    >
      {chips.map((chip) => (
        <button
          key={chip.key}
          type="button"
          data-testid="session-list-filter-chip"
          aria-label={chip.ariaLabel}
          onClick={() => chip.onRemove()}
          className={cn(
            shellRowControlMinClass,
            shellMotionClass,
            'flex max-w-full items-center gap-[var(--nession-shell-space-1)] rounded-full bg-muted px-[var(--nession-shell-space-3)] text-muted-foreground hover:text-foreground',
            bodyAppClass,
          )}
        >
          <span className="truncate">{chip.label}</span>
          <X aria-hidden className="size-[length:var(--nession-icon-sm)] shrink-0" />
        </button>
      ))}
    </div>
  );
}
