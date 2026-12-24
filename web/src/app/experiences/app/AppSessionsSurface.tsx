import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import {
  ArrowDown,
  ArrowUp,
  ChevronDown,
  Plus,
  SearchX,
  X,
} from 'lucide-react';
import { cn } from '@/shared/lib/utils';
import { agentDisplayName } from '@/shared/lib/format';
import { Button } from '@/components/ui/button';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { RefreshButton } from '@/components/ui/RefreshButton';
import { HostPullIndicator } from './HostPullIndicator';
import { useHostPullRefresh } from './useHostPullRefresh';
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from '@/components/ui/collapsible';
import { SearchBar } from '@/product/session/components/SearchBar';
import { NeedsAttentionSection } from '@/app/patterns/NeedsAttentionSection';
import {
  SessionFiltersPopover,
  type SessionFilterFacetOption,
} from '@/app/patterns/SessionFiltersPopover';
import { useSessionAttention } from '@/product/session/hooks/sessionAttentionState';
import {
  buildActiveFilterChips,
  buildNeedsAttentionQueue,
  computeProjectAttentionCounts,
  EMPTY_SESSION_MULTI_FILTERS,
  filterOrdinarySessions,
  hasActiveSessionFilters,
  loadPersistedProjectFilters,
  savePersistedProjectFilters,
  toggleMultiFilterValue,
  type ActiveFilterChipDescriptor,
  type SessionMultiSelectFilters,
  type SessionProjectScope,
} from '@/product/session/model/sessionAttention';
import { sortSessions } from '@/product/session/model/sortSessions';
import { SessionList } from '@/product/session/patterns/SessionList';
import {
  SessionListViewToggle,
  type SessionListView,
} from '@/product/session/patterns/SessionListViewToggle';
import { useSessionListViewState } from '@/product/session/hooks/useSessionListViewState';
import { SidebarAgents } from '@/app/patterns/SidebarAgents';
import { SidebarFooter } from '@/app/SidebarFooter';
import { ProjectNavSection } from '@/app/patterns/ProjectsSection';
import { emptyProjectShell } from '@/product/project/types';
import type { Agent, Session } from '@/types';
import { appHeaderBandClass } from '@/app/patterns/SessionHeader';
import {
  shellIconButtonClass,
  shellMotionClass,
  shellRowControlMinClass,
} from '@/app/shellStyles';
import { bodyAppClass, secondaryAppClass, titleAppClass } from './appTypography';
import { APP_START_SESSION_COPY } from './AppHome';
import { bucketSessions, type SessionBucket } from '@/product/session/model/sessionHistory';
import type { SidebarProps } from '@/app/Sidebar';
import type { ConnectionState } from '@/platform/socket';
import type { SortDirection, SortField, StatusFilter } from '@/app/useDashboard';

/**
 * The App Sessions surface's shape: the fields `Sidebar` needs, minus the two
 * that describe *a column in the Web shell* rather than the data.
 *
 * `collapsible` is omitted rather than defaulted to `false`. The App renders
 * this surface full-width inside its own overlay, so a rail would be a way to
 * hide navigation that nothing brings back — `SidebarRail` is not in this
 * composition and `AppLayout` has no re-expand affordance. Saying so in the type
 * means the App cannot be handed the prop at all, which is the failure Finding 1
 * of #1050 recorded: the App inherited `collapsible`'s `true` default and could
 * collapse itself inside its own overlay.
 */
export type AppSessionsSurfaceProps = Omit<
  SidebarProps,
  // `collapsed`/`onCollapsedChange` join `collapsible` outside the boundary
  // (#1196 §8): the App Sessions layer must not gain rail state in any form.
  'className' | 'collapsible' | 'collapsed' | 'onCollapsedChange'
>;

/**
 * The Session list host's floor.
 *
 * `flex-1` alone cannot keep the list on screen: its flex basis is 0, so when
 * the column is shorter than its chrome the list takes no share of the deficit
 * and absorbs all of it — measured at 844×390 the wrapper was exactly 0px tall
 * and no Session row could be reached (#1057).
 *
 * App-scoped by construction. The token is emitted only under
 * `[data-experience="app"]`, so the binding has to say which experience the
 * class belongs to (`nession/no-cross-experience-token`); outside the App the
 * variable would resolve to nothing and the declaration would be dropped
 * silently rather than failing.
 */
const sessionsListFloorAppClass =
  'min-h-[length:var(--nession-shell-sessions-list-min-height)]';

function SortButton({
  label,
  field,
  activeField,
  direction,
  onToggle,
}: {
  label: string;
  field: SortField;
  activeField: SortField;
  direction: SortDirection;
  onToggle: (field: SortField) => void;
}) {
  return (
    <button
      type="button"
      className="flex items-center gap-[var(--nession-shell-space-1)] hover:text-foreground"
      onClick={() => onToggle(field)}
    >
      {label}
      {activeField === field &&
        (direction === 'asc' ? (
          <ArrowUp className="size-[length:var(--nession-icon-sm)]" />
        ) : (
          <ArrowDown className="size-[length:var(--nession-icon-sm)]" />
        ))}
    </button>
  );
}

/**
 * The Agents entry: infrastructure demoted to one row *below* history.
 *
 * The rows themselves are `SidebarAgents` unchanged — still inert, still flat,
 * still not a navigation parent for Sessions (`session-list.md`, anti-pattern
 * 1). What changed in #1083 is the entry, and it changed twice over:
 *
 * - **It sits below the list**, not above it. The screen is a navigator, and a
 *   navigator's first row is history; infrastructure that leads the page is the
 *   management console the issue is about. It renders through `SessionList`'s
 *   `footer` slot, so "below" is the scroll area's own order and an expanded
 *   disclosure is the container's problem rather than a second flex region
 *   competing with the list's floor (#1057).
 * - **It counts what it names.** The old head showed `agents.length` under the
 *   label "Agents", which is a total and reads as a count of the things you can
 *   reach. The entry says `3 online` because that is the set it is about, and
 *   it is the same number `createDisabled` is derived from below.
 *
 * The load-bearing invariant from #1050 survives: there is exactly **one**
 * Agents entry, not a label plus a separate trigger. It is re-expressed against
 * `app-agents-disclosure` rather than against the bare text "Agents", which is
 * no longer a whole label.
 */
function AgentsDisclosure({
  agents,
  activeAgentId,
  onlineCount,
  staleAgentIds,
  agentShell,
  onRefreshAgents,
  refreshingAgents,
}: {
  agents: AppSessionsSurfaceProps['agents'];
  activeAgentId: string | null;
  onlineCount: number;
  staleAgentIds?: string[];
  agentShell?: AppSessionsSurfaceProps['agentShell'];
  onRefreshAgents?: () => void;
  refreshingAgents?: boolean;
}) {
  const [agentsOpen, setAgentsOpen] = useState(false);

  if (agents.length === 0) {
    return null;
  }

  return (
    <Collapsible
      open={agentsOpen}
      onOpenChange={setAgentsOpen}
      className="flex flex-col"
    >
      <CollapsibleTrigger
        data-testid="app-agents-disclosure"
        aria-expanded={agentsOpen}
        render={
          <button
            type="button"
            className={cn(
              shellRowControlMinClass,
              shellMotionClass,
              'flex w-full items-center gap-[var(--nession-shell-space-1)] rounded-[var(--nession-shell-session-row-radius)] px-[var(--nession-shell-space-2)] text-left text-muted-foreground hover:text-foreground',
              bodyAppClass,
            )}
          />
        }
      >
        <span>Agents</span>
        <span aria-hidden>·</span>
        <span data-testid="app-agents-count" className="tabular-nums">
          {onlineCount} online
        </span>
        <ChevronDown
          aria-hidden
          className={cn(
            'ml-auto size-[length:var(--nession-icon-sm)] transition-transform',
            agentsOpen && 'rotate-180',
          )}
        />
      </CollapsibleTrigger>
      <CollapsibleContent>
        {onRefreshAgents ? (
          <div className="flex justify-end px-[var(--nession-shell-space-2)]">
            <RefreshButton
              onClick={() => onRefreshAgents()}
              loading={refreshingAgents ?? false}
              variant="ghost"
              ariaLabel="Refresh agents"
            />
          </div>
        ) : null}
        <SidebarAgents
          agents={agents}
          activeAgentId={activeAgentId}
          staleAgentIds={staleAgentIds}
          agentShell={agentShell}
          variant="app"
          showSectionHead={false}
        />
      </CollapsibleContent>
    </Collapsible>
  );
}

/**
 * Status filters and sort behind one trigger, with Refresh opposite it.
 *
 * The chips carry no counts. They used to carry Agent counts while filtering
 * Sessions — the inconsistency #1050 Finding 2 recorded — and the App cannot
 * correct it by counting Sessions instead: `filterSessions` keys the filter off
 * each Session's Agent status (`useDashboard.ts`), and this surface receives
 * only the *already filtered* list, so it has no set to count. The remaining
 * candidate, `Agent.session_count`, is a heartbeat snapshot taken on the
 * Agent — stale for an Offline Agent, and not the list the filter runs on — so
 * summing it would swap one wrong number for another.
 *
 * A number that describes a different set from the one its control filters is
 * worse than no number, so the chips state the filter and nothing else. Giving
 * the App true Session counts means handing it the unfiltered Session list,
 * which is a change to what `WorkspaceRegion` passes rather than to this
 * composition; recorded for #1050 rather than smuggled in here. Web is
 * untouched: its chips are `SearchBar`'s own, and this surface renders none of
 * them (`showStatusFilters={false}`).
 */
/**
 * One active filter indicator rendered under the App search field.
 */
function SessionsActiveFilter({
  label,
  onClear,
}: {
  label: string;
  onClear: () => void;
}) {
  return (
    <button
      type="button"
      data-testid="session-list-filter-chip"
      onClick={() => onClear()}
      className={cn(
        shellRowControlMinClass,
        shellMotionClass,
        'flex w-fit items-center gap-[var(--nession-shell-space-1)] rounded-full bg-muted px-[var(--nession-shell-space-2)] text-muted-foreground',
        bodyAppClass,
      )}
    >
      {label}
      <X aria-hidden className="size-[length:var(--nession-icon-sm)]" />
      <span className="sr-only">Clear {label} filter</span>
    </button>
  );
}

/**
 * The list region: the rows, and everything the shared pattern is handed to
 * render *around* them.
 *
 * Extracted rather than inlined for the reason `SessionsChrome` is: the surface
 * reads as the order of its regions — header, chrome, list, foot — and the list
 * is where the App's decisions about the shared pattern accumulate. Four of
 * them live here and each is the App's to make, not `SessionList`'s:
 *
 * - **`groups`**, with the label's element and type class, so the shared pattern
 *   stays free of type decisions (`secondary` outranks the `metadata` its rows
 *   use, and `--typography-metadata-size` resolves to Web's value at `:root`).
 * - **`showRowRecency={!grouped}`**, which is the "never both" rule as one
 *   expression.
 * - **`emptyState` / `searchMissState`**, which the App words because it owns
 *   the creation action the empty state offers.
 *
 * The Projects section and the Agents entry are siblings rendered *below* this
 * region by the surface: Projects sit after Session history and before Agents
 * (#3025), and both remain reachable when the list is empty.
 */
function SessionsListRegion({
  buckets,
  grouped,
  filteredSessions,
  agents,
  staleAgents,
  selectedId,
  clientSessionId,
  loadingSessions,
  isSearchActive,
  onSelect,
  onConfigure,
  onKill,
  onViewDetails,
  onEditDetails,
  onAssociateProject,
  createDisabled,
  onCreate,
  searchQuery,
  hasFilters,
  onClearConditions,
  relationshipMode,
  expandedSessionIds,
  onToggleSessionExpanded,
  footer,
}: {
  buckets: SessionBucket[];
  grouped: boolean;
  filteredSessions: AppSessionsSurfaceProps['filteredSessions'];
  agents: AppSessionsSurfaceProps['agents'];
  staleAgents: AppSessionsSurfaceProps['staleAgents'];
  selectedId: AppSessionsSurfaceProps['selectedId'];
  clientSessionId: AppSessionsSurfaceProps['clientSessionId'];
  loadingSessions: boolean;
  isSearchActive: boolean;
  onSelect: AppSessionsSurfaceProps['onSelect'];
  onConfigure: AppSessionsSurfaceProps['onConfigure'];
  onKill: AppSessionsSurfaceProps['onKill'];
  onViewDetails: AppSessionsSurfaceProps['onViewDetails'];
  onAssociateProject?: AppSessionsSurfaceProps['onAssociateProject'];
  onEditDetails: AppSessionsSurfaceProps['onEditDetails'];
  createDisabled: boolean;
  onCreate: () => void;
  searchQuery: string;
  hasFilters: boolean;
  onClearConditions: () => void;
  relationshipMode: boolean;
  expandedSessionIds: Iterable<string>;
  onToggleSessionExpanded: (sessionId: string) => void;
  footer: React.ReactNode;
}) {
  return (
    <div
      data-testid="app-sessions-list"
      className="flex min-h-0 flex-1 flex-col overflow-hidden"
    >
      <SessionList
        sessions={filteredSessions}
        agents={agents}
        staleAgentIds={staleAgents}
        selectedId={selectedId}
        clientSessionId={clientSessionId}
        loading={loadingSessions}
        isSearchActive={isSearchActive}
        onSelect={onSelect}
        onConfigure={onConfigure}
        onKill={onKill}
        onViewDetails={onViewDetails}
        onAssociateProject={onAssociateProject}
        onEditDetails={onEditDetails}
        groups={
          grouped && !relationshipMode
            ? buckets.map((bucket) => ({
                key: bucket.key,
                header: (
                  <h2
                    data-testid="session-group-label"
                    className={cn(
                      'px-[var(--nession-shell-space-2)] pt-[var(--nession-shell-space-3)] pb-[var(--nession-shell-space-1)] text-muted-foreground',
                      secondaryAppClass,
                    )}
                  >
                    {bucket.label}
                  </h2>
                ),
                sessions: bucket.sessions,
              }))
            : undefined
        }
        showRowRecency={!grouped && !relationshipMode}
        relationshipMode={relationshipMode}
        expandedSessionIds={expandedSessionIds}
        onToggleSessionExpanded={onToggleSessionExpanded}
        footer={footer}
        emptyState={
          <SessionsEmptyState
            createDisabled={createDisabled}
            onCreate={onCreate}
          />
        }
        searchMissState={
          <SessionsSearchMiss
            searchQuery={searchQuery}
            hasFilters={hasFilters}
            onClear={onClearConditions}
          />
        }
      />
    </div>
  );
}

/**
 * The Sessions layer with no Sessions at all (#1083 §9).
 *
 * Not the same screen as `AppHome`, and deliberately the same words: the root
 * exists before any Session does, this exists when the list is empty, and
 * #1083's requirement is that "create new work" means one thing on both. The
 * copy is imported from `AppHome` rather than repeated, so the two cannot drift.
 *
 * The heading is an `h2` where `AppHome`'s is an `h1` — this one sits under the
 * surface's own `Sessions` title, so it heads a section rather than the page.
 * The words are shared; the depth is not.
 *
 * A disabled control that does not say why is a dead end one click earlier, so
 * the explanation travels with the button, not with the heading.
 */
function SessionsEmptyState({
  createDisabled,
  onCreate,
}: {
  createDisabled: boolean;
  onCreate: () => void;
}) {
  return (
    <div
      data-testid="app-sessions-empty"
      className="flex flex-1 flex-col items-center justify-center gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-4)] text-center"
    >
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <h2 className={titleAppClass}>
          {APP_START_SESSION_COPY.heading}
        </h2>
        <p className={secondaryAppClass}>{APP_START_SESSION_COPY.supporting}</p>
      </div>
      <Button
        type="button"
        onClick={() => onCreate()}
        disabled={createDisabled}
        data-testid="app-sessions-empty-new-session"
      >
        <Plus />
        {APP_START_SESSION_COPY.create}
      </Button>
      {createDisabled ? (
        <p className={secondaryAppClass} data-testid="app-sessions-empty-no-agent">
          {APP_START_SESSION_COPY.noAgent}
        </p>
      ) : null}
    </div>
  );
}

/**
 * The Sessions layer when a search matched nothing (#1083 §9).
 *
 * `visual-language.md` has a rule for this case — a search that found nothing
 * "reports what happened rather than inviting an action" — and **Clear search**
 * is an action, so the distinction it draws has to be stated rather than
 * assumed. The rule is about not answering a failed search with *new work*,
 * which would silently change the subject: the user asked to narrow a list, and
 * being offered a different task reads as "your list is gone". Clearing the
 * query returns them to the list they were searching — the same subject, wider.
 *
 * The query is quoted because "no sessions match" without saying what was
 * searched is a status report the user cannot act on.
 */
function SessionsSearchMiss({
  searchQuery,
  hasFilters,
  onClear,
}: {
  searchQuery: string;
  hasFilters: boolean;
  onClear: () => void;
}) {
  const searching = searchQuery.trim().length > 0;
  return (
    <div
      data-testid="app-sessions-search-miss"
      className="flex flex-1 flex-col items-center justify-center gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-4)] text-center text-muted-foreground"
    >
      <SearchX aria-hidden className="size-[length:var(--nession-control-md)]" />
      <p className={secondaryAppClass}>
        {searching ? `No sessions match "${searchQuery}"` : 'No sessions match these filters'}
      </p>
      <Button
        type="button"
        variant="ghost"
        onClick={() => onClear()}
        data-testid="app-sessions-clear-search"
      >
        {searching && hasFilters
          ? 'Clear search and filters'
          : searching
            ? 'Clear search'
            : 'Clear filters'}
      </Button>
    </div>
  );
}

/**
 * The Sessions page header (#1083): the title, and the one creation action.
 *
 * The App has no bar above this layer — `AppLayers` stacks the Sessions layer
 * over the whole root — so the surface draws its own. It draws it from the same
 * band `SessionHeader` and `AppHomeHeader` use, so moving between a Session and
 * this list does not move the chrome; the three bars replace one another at one
 * position, which is what `appHeaderBandClass` is exported for.
 *
 * `Sessions` is an `h1` in the App's title role — a page title, not the muted
 * section label this screen used to open with. The action is a `+` in the
 * header rather than a row in the list: "start new work" is a page action, and
 * as a list row it sat between search and filters, reading as another item in a
 * catalogue rather than the one thing you can always do.
 *
 * `aria-label="New Session"` is spelled out because the control is an icon. The
 * `create-session` testid is reused from `SessionListHeader` rather than
 * renamed: the ids name the controls, not the layout, and this is the same
 * control — the two experiences are exclusive branches of `WorkspaceRegion`, so
 * the ids never meet in one document.
 */
function SessionsHeader({
  createDisabled,
  onCreate,
  onRefresh,
  refreshing,
}: {
  createDisabled: boolean;
  onCreate: () => void;
  onRefresh: () => void;
  refreshing: boolean;
}) {
  return (
    <header
      data-testid="app-sessions-header"
      className={cn(appHeaderBandClass, 'justify-between')}
    >
      <h1 className={cn('min-w-0 truncate', titleAppClass)}>
        Sessions
      </h1>
      <div className="flex items-center gap-[var(--nession-shell-space-1)]">
        {/* #4602 supersedes #1083 §6's resting-chrome ruling for this action:
            the manual refresh must exist while healthy and empty, hosted in the
            existing header rather than as a permanent refresh row. The host
            pull gesture is only an accelerator over the same current-scope read. */}
        <RefreshButton
          onClick={() => onRefresh()}
          loading={refreshing}
          variant="ghost"
          ariaLabel="Refresh sessions"
        />
        <Button
          type="button"
          variant="ghost"
          size="icon"
          className={shellIconButtonClass}
          aria-label="New Session"
          data-testid="create-session"
          disabled={createDisabled}
          onClick={() => onCreate()}
        >
          <Plus className="size-[length:var(--nession-icon-md)]" />
        </Button>
      </div>
    </header>
  );
}

/**
 * The App's Session-navigation chrome: the search field and the Filters
 * disclosure.
 *
 * Split out of `AppSessionsSurface` rather than inlined so the surface reads as
 * what it is — chrome that yields, a list that does not, a foot that stays put.
 * The blocks are the same ones `Sidebar` and `SessionListHeader` compose; this
 * arrangement is App-specific and neither of those files moved for it.
 */
function SessionsPopoverExtraControls({
  projectScope,
  projectScopeOptions,
  onProjectScopeChange,
  sortField,
  sortDirection,
  toggleSort,
}: {
  projectScope: SessionProjectScope;
  projectScopeOptions: readonly { value: string; label: string }[];
  onProjectScopeChange: (scope: SessionProjectScope) => void;
  sortField: SortField;
  sortDirection: SortDirection;
  toggleSort: (field: SortField) => void;
}) {
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
      {projectScopeOptions.length > 1 ? (
        <Select
          value={projectScope}
          items={[...projectScopeOptions]}
          onValueChange={(next) => {
            if (next) {
              onProjectScopeChange(next as SessionProjectScope);
            }
          }}
        >
          <SelectTrigger aria-label="Project" className="w-full">
            <SelectValue>
              {projectScopeOptions.find((opt) => opt.value === projectScope)
                ?.label ?? 'All projects'}
            </SelectValue>
          </SelectTrigger>
          <SelectContent align="end">
            {projectScopeOptions.map((opt) => (
              <SelectItem key={opt.value} value={opt.value}>
                {opt.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      ) : null}
      <div
        className={cn(
          'flex items-center gap-[var(--nession-shell-space-3)] text-muted-foreground',
          bodyAppClass,
        )}
      >
        <SortButton
          label="Name"
          field="name"
          activeField={sortField}
          direction={sortDirection}
          onToggle={toggleSort}
        />
        <SortButton
          label="Activity"
          field="activity"
          activeField={sortField}
          direction={sortDirection}
          onToggle={toggleSort}
        />
      </div>
    </div>
  );
}

function AppProjectScopeBar({
  visible,
  projectScope,
  projectScopeOptions,
  onProjectScopeChange,
}: {
  visible: boolean;
  projectScope: SessionProjectScope;
  projectScopeOptions: readonly { value: string; label: string }[];
  onProjectScopeChange: (scope: SessionProjectScope) => void;
}) {
  if (!visible) {
    return null;
  }
  return (
    <div data-testid="app-project-scope">
      <Select
        value={projectScope}
        items={[...projectScopeOptions]}
        onValueChange={(next) => {
          if (next) {
            onProjectScopeChange(next as SessionProjectScope);
          }
        }}
      >
        <SelectTrigger aria-label="Project scope" className="w-full">
          <SelectValue>
            {projectScopeOptions.find((opt) => opt.value === projectScope)
              ?.label ?? 'All projects'}
          </SelectValue>
        </SelectTrigger>
        <SelectContent align="start">
          {projectScopeOptions.map((opt) => (
            <SelectItem key={opt.value} value={opt.value}>
              {opt.label}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </div>
  );
}

interface SessionsChromeProps {
  searchQuery: string;
  setSearchQuery: (q: string) => void;
  statusFilter: StatusFilter;
  setStatusFilter: (f: StatusFilter) => void;
  onlineCount: number;
  offlineCount: number;
  sortField: SortField;
  sortDirection: SortDirection;
  toggleSort: (field: SortField) => void;
  sessionListView: SessionListView;
  setSessionListView: (view: SessionListView) => void;
  multiFilters: SessionMultiSelectFilters;
  onMultiFiltersChange: (next: SessionMultiSelectFilters) => void;
  onClearAllFilters: () => void;
  activeChips: readonly ActiveFilterChipDescriptor[];
  onRemoveChip: (chip: ActiveFilterChipDescriptor) => void;
  agentOptions: readonly SessionFilterFacetOption[];
  matchingCount: number;
  projectScope: SessionProjectScope;
  projectScopeOptions: readonly { value: string; label: string }[];
  onProjectScopeChange: (scope: SessionProjectScope) => void;
  showProjectScope: boolean;
  scrollRootRef: RefObject<HTMLElement | null>;
}

function SessionsChrome(props: SessionsChromeProps) {
  const [filtersOpen, setFiltersOpen] = useState(false);

  return (
    <div
      data-testid="app-sessions-chrome"
      className="flex min-h-0 shrink flex-col overflow-y-auto"
    >
      <div className="flex flex-col gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-2)] pb-[var(--nession-shell-space-2)] max-lg:gap-[var(--nession-shell-space-3)]">
        <AppProjectScopeBar
          visible={props.showProjectScope}
          projectScope={props.projectScope}
          projectScopeOptions={props.projectScopeOptions}
          onProjectScopeChange={props.onProjectScopeChange}
        />
        <SearchBar
          searchQuery={props.searchQuery}
          setSearchQuery={props.setSearchQuery}
          statusFilter={props.statusFilter}
          setStatusFilter={props.setStatusFilter}
          onlineCount={props.onlineCount}
          offlineCount={props.offlineCount}
          showStatusFilters={false}
          placeholder="Search sessions..."
          fieldAction={
            <SessionFiltersPopover
              open={filtersOpen}
              onOpenChange={setFiltersOpen}
              experience="app"
              filters={props.multiFilters}
              onFiltersChange={props.onMultiFiltersChange}
              onClearAll={props.onClearAllFilters}
              agentOptions={props.agentOptions}
              matchingCount={props.matchingCount}
              scrollRootRef={props.scrollRootRef}
              triggerClassName={cn(
                shellIconButtonClass,
                'text-muted-foreground hover:text-foreground',
                shellMotionClass,
              )}
              extraControls={
                <SessionsPopoverExtraControls
                  projectScope={props.projectScope}
                  projectScopeOptions={props.projectScopeOptions}
                  onProjectScopeChange={props.onProjectScopeChange}
                  sortField={props.sortField}
                  sortDirection={props.sortDirection}
                  toggleSort={props.toggleSort}
                />
              }
            />
          }
        />
        <div className="flex justify-end">
          <SessionListViewToggle
            view={props.sessionListView}
            onChange={props.setSessionListView}
          />
        </div>
        {props.activeChips.length > 0 ? (
          <div className="flex flex-wrap gap-[var(--nession-shell-space-1)]">
            {props.activeChips.map((chip) => (
              <SessionsActiveFilter
                key={chip.key}
                label={chip.label}
                onClear={() => props.onRemoveChip(chip)}
              />
            ))}
          </div>
        ) : null}
      </div>
    </div>
  );
}

/**
 * The App's Sessions surface (#1050 stage 1).
 *
 * A composition, not a second `Sidebar`. Both experiences are handed the same
 * `sidebarProps` by `WorkspaceRegion`, and `Sidebar` has no App-specific prop —
 * so moving the App meant either moving Web with it or giving the App its own
 * arrangement of the same primitives. This is that arrangement; `Sidebar` is
 * untouched and `SidebarSections.test.tsx` still covers the Web column.
 *
 * It differs from the Web column in these ways, each a consequence of where it
 * renders — a full-width overlay on a phone, not a 246px column beside a work
 * surface:
 *
 * 1. **Nothing collapses to a rail.** See `AppSessionsSurfaceProps`.
 * 2. **The chrome yields; the list does not.** The column it replaces was three
 *    `shrink-0` blocks against one `flex-1`, so a surface shorter than its
 *    chrome was absorbed entirely by the list — at 844×390 it measured 0px and
 *    no Session row could be reached (#1057). Here the chrome shrinks and
 *    scrolls, and the list keeps `sessionsListFloorAppClass`.
 * 3. **It opens with a page header, not a section label** (#1083). `Sessions`
 *    is an `h1` in the title role and New Session is its action; the Web column
 *    keeps its section head and its `SessionListHeader`.
 * 4. **History is grouped by time**, and rows then drop their recency slot —
 *    never both, and the two are driven from one boolean below. Web stays flat
 *    and keeps the third slot, which is what `session-lifecycle.spec.ts` pins.
 * 5. **Agents are one collapsed entry below the list**, not a section above it:
 *    infrastructure that leads the page is the management console #1083 is
 *    about. See `AgentsDisclosure`.
 * 6. **Its copy describes what it does.** The search field says "Search
 *    sessions..." rather than inheriting Web's "Search agents and sessions...",
 *    and the filter chips carry no counts. Both used to name a set they did not
 *    act on — Agents are neither searched nor filtered here — and neither had a
 *    true replacement available to this composition (`SessionsFilters` records
 *    what one would cost). The copy each experience shows is its own, so the
 *    shared default does not move: Web's field, Web's string and Web's
 *    baselines are untouched.
 *
 * `data-testid="create-session"` and the filter testids are reused from
 * `SessionListHeader` rather than renamed: they name the controls, not the
 * layout, and these are the same controls. The two experiences are exclusive
 * branches of `WorkspaceRegion`, so the ids never meet in one document.
 */
/**
 * Healthy infrastructure is invisible; degraded infrastructure is contextual
 * (#1083 §8). The region is not hidden when healthy — it is not rendered,
 * because an empty one leaves the strip the last attempt at this left behind.
 *
 * #4602 adds the resting header action; this strip keeps the contextual retry
 * for the degraded case, where a manual refresh is the only thing that helps.
 * `SidebarFooter` is unchanged and is still what the Web column renders when
 * healthy; the App overlay draws no foot at all.
 */
function SessionsProblemStrip({
  connectionStatus,
  domain,
  nodeCount,
  onRefresh,
  loading,
}: {
  connectionStatus: AppSessionsSurfaceProps['connectionStatus'];
  domain: AppSessionsSurfaceProps['domain'];
  nodeCount: number;
  onRefresh: () => void;
  loading: boolean;
}) {
  if (connectionStatus === 'connected') { return null; }
  return (
    <div
      data-testid="app-sessions-problem"
      className="flex shrink-0 items-center gap-[var(--nession-shell-space-2)] border-t px-[var(--nession-shell-space-3)] py-[var(--nession-shell-foot-pad-y)] pb-[max(var(--nession-shell-foot-pad-y),env(safe-area-inset-bottom))]"
    >
      <div className="min-w-0 flex-1">
        <SidebarFooter
          domain={domain}
          connectionStatus={connectionStatus}
          nodeCount={nodeCount}
        />
      </div>
      <RefreshButton
        onClick={() => onRefresh()}
        loading={loading}
        variant="ghost"
        ariaLabel="Refresh sessions"
      />
    </div>
  );
}

/**
 * The scroll host and the shared list (#4729). Extracted so the surface reads
 * as header, chrome, list and foot; the pull host and the list's own decisions
 * stay here, outside the experience's state.
 */
function SessionsPullRegion({
  connectionStatus,
  refreshing,
  onRefresh,
  ...list
}: React.ComponentProps<typeof SessionsListRegion> & {
  connectionStatus: ConnectionState;
  refreshing: boolean;
  onRefresh: () => void;
}) {
  const pull = useHostPullRefresh({
    surface: 'sessions',
    enabled: connectionStatus === 'connected',
    refreshing,
    onRefresh,
  });
  return (
    <div
      ref={pull.hostRef}
      data-testid="app-sessions-pull-host"
      // #4938: this host, not its nested list, participates in the surface's
      // flex allocation. Keep the existing 30% floor relative to the surface;
      // a percentage on the nested list only measures against this host and
      // lets the chrome squeeze it to ~65px in landscape.
      className={cn('flex flex-1 flex-col', sessionsListFloorAppClass)}
    >
      <HostPullIndicator distance={pull.distance} phase={pull.phase} />
      <SessionsListRegion {...list} />
    </div>
  );
}

function buildAppAgentOptions(
  agents: Agent[],
  allSessions: Session[],
): SessionFilterFacetOption[] {
  const map = new Map<string, SessionFilterFacetOption>();
  for (const agent of agents) {
    map.set(agent.agent_id, {
      value: agent.agent_id,
      label: agentDisplayName(agent),
    });
  }
  for (const session of allSessions) {
    if (!map.has(session.agent_id)) {
      map.set(session.agent_id, {
        value: session.agent_id,
        label: session.agent_id,
      });
    }
  }
  return [...map.values()];
}

function buildAppProjectScopeOptions(
  projects: readonly { project_id: string; name: string }[],
  allSessions: Session[],
): { value: string; label: string }[] {
  const opts: { value: string; label: string }[] = [
    { value: 'all', label: 'All projects' },
    ...projects.map((p) => ({
      value: `project:${p.project_id}`,
      label: p.name,
    })),
  ];
  if (allSessions.some((s) => !s.project_id)) {
    opts.push({ value: 'unbound', label: 'No project' });
  }
  return opts;
}

function syncLegacyStatusFilter(
  nextReach: readonly string[],
  currentStatusFilter: StatusFilter,
  setStatusFilter: (filter: StatusFilter) => void,
) {
  const mapped: StatusFilter =
    nextReach.length === 1 && (nextReach[0] === 'online' || nextReach[0] === 'offline')
      ? nextReach[0]
      : 'all';
  if (mapped !== currentStatusFilter) {
    setStatusFilter(mapped);
  }
}

function useAppFilterPersistence({
  serverScope,
  statusFilter,
  setStatusFilter,
  setSearchQuery,
}: {
  serverScope: string;
  statusFilter: StatusFilter;
  setStatusFilter: (f: StatusFilter) => void;
  setSearchQuery: (q: string) => void;
}) {
  const [projectScope, setProjectScope] = useState<SessionProjectScope>('all');
  const [multiFilters, setMultiFilters] = useState<SessionMultiSelectFilters>(() =>
    loadPersistedProjectFilters(serverScope, 'all'),
  );
  const handleProjectScopeChange = useCallback(
    (nextScope: SessionProjectScope) => {
      setProjectScope(nextScope);
      setMultiFilters(loadPersistedProjectFilters(serverScope, nextScope));
    },
    [serverScope],
  );
  const handleMultiFiltersChange = useCallback(
    (next: SessionMultiSelectFilters) => {
      syncLegacyStatusFilter(next.reach, statusFilter, setStatusFilter);
      setMultiFilters(next);
      savePersistedProjectFilters(serverScope, projectScope, next);
    },
    [serverScope, projectScope, statusFilter, setStatusFilter],
  );
  const effectiveFilters = useMemo<SessionMultiSelectFilters>(() => {
    if (statusFilter !== 'all' && multiFilters.reach.length === 0) {
      return { ...multiFilters, reach: [statusFilter] };
    }
    return multiFilters;
  }, [multiFilters, statusFilter]);
  const handleRemoveChip = useCallback(
    (chip: ActiveFilterChipDescriptor) => {
      if (chip.key.startsWith('project-scope:')) {
        handleProjectScopeChange('all');
        return;
      }
      handleMultiFiltersChange(
        toggleMultiFilterValue(effectiveFilters, chip.dimension, chip.value as never),
      );
    },
    [effectiveFilters, handleMultiFiltersChange, handleProjectScopeChange],
  );
  const handleClearConditions = useCallback(() => {
    setSearchQuery('');
    handleMultiFiltersChange(EMPTY_SESSION_MULTI_FILTERS);
    if (projectScope !== 'all') {
      setProjectScope('all');
    }
  }, [handleMultiFiltersChange, projectScope, setSearchQuery]);

  return {
    projectScope,
    effectiveFilters,
    handleProjectScopeChange,
    handleMultiFiltersChange,
    handleRemoveChip,
    handleClearConditions,
  };
}

function useAppSessionFiltering(props: AppSessionsSurfaceProps) {
  const {
    agents,
    filteredSessions,
    sessions,
    serverScope = 'fixture',
    staleAgents,
    connectionStatus,
    searchQuery,
    setSearchQuery,
    statusFilter,
    setStatusFilter,
    sortField,
    sortDirection,
    projectShell = emptyProjectShell(),
  } = props;
  const allSessions = sessions ?? filteredSessions;
  const persisted = useAppFilterPersistence({
    serverScope,
    statusFilter,
    setStatusFilter,
    setSearchQuery,
  });
  const attention = useSessionAttention();
  const serverConnected = connectionStatus === 'connected' && !attention.streamStale;
  const agentOptions = useMemo(
    () => buildAppAgentOptions(agents, allSessions),
    [agents, allSessions],
  );
  const projectScopeOptions = useMemo(
    () => buildAppProjectScopeOptions(projectShell.projects, allSessions),
    [projectShell.projects, allSessions],
  );
  const attentionQueue = useMemo(
    () =>
      buildNeedsAttentionQueue({
        sessions: allSessions, agents, projects: projectShell.projects,
        staleAgentIds: staleAgents, serverConnected, projectScope: persisted.projectScope,
        openAttentionBySession: attention.openAttentionBySession,
        executionBySession: attention.executionBySession,
        acknowledgedRefs: attention.acknowledgedRefs,
      }),
    [allSessions, agents, projectShell.projects, staleAgents, serverConnected, persisted.projectScope, attention],
  );
  const projectCounts = useMemo(
    () =>
      computeProjectAttentionCounts({
        sessions: allSessions,
        openAttentionBySession: attention.openAttentionBySession,
        serverReportedCounts: attention.projectAttentionCounts,
      }),
    [allSessions, attention.openAttentionBySession, attention.projectAttentionCounts],
  );
  const { matching: filteredOrdinary } = useMemo(
    () =>
      filterOrdinarySessions({
        sessions: allSessions, agents, projects: projectShell.projects,
        staleAgentIds: staleAgents, serverConnected, projectScope: persisted.projectScope,
        searchQuery, filters: persisted.effectiveFilters,
        openAttentionBySession: attention.openAttentionBySession,
        executionBySession: attention.executionBySession,
        deduplicateAttention: attention.attentionSectionActive,
      }),
    [allSessions, agents, projectShell.projects, staleAgents, serverConnected, persisted.projectScope, searchQuery, persisted.effectiveFilters, attention],
  );
  const resolvedSessions = useMemo(
    () => (sessions ? sortSessions(filteredOrdinary, sortField, sortDirection) : filteredOrdinary),
    [sessions, filteredOrdinary, sortField, sortDirection],
  );
  const activeChips = useMemo(() => {
    const chips = buildActiveFilterChips(persisted.effectiveFilters, agentOptions);
    if (persisted.projectScope !== 'all') {
      const scopeLabel =
        projectScopeOptions.find((opt) => opt.value === persisted.projectScope)?.label ??
        persisted.projectScope;
      chips.unshift({
        key: `project-scope:${persisted.projectScope}`,
        dimension: 'agent',
        value: persisted.projectScope,
        label: scopeLabel,
      });
    }
    return chips;
  }, [persisted.effectiveFilters, agentOptions, persisted.projectScope, projectScopeOptions]);

  return {
    allSessions, projectShell, attention, ...persisted,
    agentOptions, projectScopeOptions, attentionQueue,
    projectCounts, resolvedSessions, activeChips,
  };
}

export function AppSessionsSurface(props: AppSessionsSurfaceProps) {
  const surfaceRootRef = useRef<HTMLDivElement>(null);
  const onlineCount = props.agents.filter((agent) => agent.status === 'online').length;
  const [attentionCollapsed, setAttentionCollapsed] = useState(false);
  const filterState = useAppSessionFiltering(props);
  const lastAgentFilterNonceRef = useRef<number | null>(null);
  const agentFilterRequest = props.agentShell?.agentFilterRequest;
  useEffect(() => {
    if (!agentFilterRequest || agentFilterRequest.nonce === lastAgentFilterNonceRef.current) {
      return;
    }
    lastAgentFilterNonceRef.current = agentFilterRequest.nonce;
    filterState.handleMultiFiltersChange({
      ...filterState.effectiveFilters,
      agent: [agentFilterRequest.agentId],
    });
  }, [agentFilterRequest, filterState]);

  const hasFacetFilters =
    hasActiveSessionFilters(filterState.effectiveFilters) ||
    filterState.projectScope !== 'all';
  const effectiveSearchActive =
    props.isSearchActive || Boolean(props.searchQuery.trim()) || hasFacetFilters;
  const listView = useSessionListViewState();
  const activeAgentId =
    filterState.allSessions.find((s) => s.session_id === props.selectedId)?.agent_id ?? null;
  const buckets = useMemo(
    () => bucketSessions(filterState.resolvedSessions, Date.now()),
    [filterState.resolvedSessions],
  );

  return (
    <div ref={surfaceRootRef} data-testid="app-sessions-surface" className="bg-sidebar flex h-full min-h-0 w-full flex-col">
      <SessionsHeader
        createDisabled={onlineCount === 0}
        onCreate={props.onCreate}
        onRefresh={props.onRefresh}
        refreshing={props.refreshingSessions ?? false}
      />
      <SessionsChrome
        searchQuery={props.searchQuery} setSearchQuery={props.setSearchQuery}
        statusFilter={props.statusFilter} setStatusFilter={props.setStatusFilter}
        onlineCount={onlineCount} offlineCount={props.agents.length - onlineCount}
        sortField={props.sortField} sortDirection={props.sortDirection} toggleSort={props.toggleSort}
        sessionListView={listView.view} setSessionListView={listView.setView}
        multiFilters={filterState.effectiveFilters}
        onMultiFiltersChange={filterState.handleMultiFiltersChange}
        onClearAllFilters={() => filterState.handleMultiFiltersChange(EMPTY_SESSION_MULTI_FILTERS)}
        activeChips={filterState.activeChips} onRemoveChip={filterState.handleRemoveChip}
        agentOptions={filterState.agentOptions} matchingCount={filterState.resolvedSessions.length}
        projectScope={filterState.projectScope} projectScopeOptions={filterState.projectScopeOptions}
        onProjectScopeChange={filterState.handleProjectScopeChange}
        showProjectScope={filterState.attention.attentionSectionActive && filterState.projectShell.projects.length > 0}
        scrollRootRef={surfaceRootRef}
      />
      <NeedsAttentionSection
        visible={filterState.attention.attentionSectionActive}
        items={filterState.attentionQueue}
        selectedId={props.selectedId}
        collapsed={attentionCollapsed}
        onToggleCollapsed={() => setAttentionCollapsed((prev) => !prev)}
        stale={filterState.attention.streamStale || props.connectionStatus !== 'connected'}
        experience="app"
        onSelect={props.onSelect}
      />
      <SessionsPullRegion
        connectionStatus={props.connectionStatus} refreshing={props.refreshingSessions ?? false}
        onRefresh={props.onRefresh} buckets={buckets} grouped={buckets.length > 1}
        filteredSessions={filterState.resolvedSessions} agents={props.agents}
        staleAgents={props.staleAgents} selectedId={props.selectedId}
        clientSessionId={props.clientSessionId} loadingSessions={props.loadingSessions}
        isSearchActive={effectiveSearchActive} onSelect={props.onSelect}
        onConfigure={props.onConfigure} onKill={props.onKill}
        onViewDetails={props.onViewDetails} onAssociateProject={props.onAssociateProject}
        onEditDetails={props.onEditDetails} createDisabled={onlineCount === 0}
        onCreate={props.onCreate} searchQuery={props.searchQuery}
        hasFilters={hasFacetFilters} onClearConditions={filterState.handleClearConditions}
        relationshipMode={listView.relationshipMode} expandedSessionIds={listView.expandedSessionIds}
        onToggleSessionExpanded={listView.toggleSessionExpanded}
        footer={
          <>
            <ProjectNavSection shell={filterState.projectShell} variant="app" attentionCounts={filterState.projectCounts} />
            <AgentsDisclosure
              agents={props.agents} activeAgentId={activeAgentId} onlineCount={onlineCount}
              staleAgentIds={props.staleAgents} agentShell={props.agentShell}
              onRefreshAgents={props.onRefreshAgents} refreshingAgents={props.refreshingAgents ?? false}
            />
          </>
        }
      />
      <SessionsProblemStrip
        connectionStatus={props.connectionStatus} domain={props.domain}
        nodeCount={props.agents.length} onRefresh={props.onRefresh} loading={props.loadingSessions}
      />
    </div>
  );
}
