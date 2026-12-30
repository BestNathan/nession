import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { ChevronRight, FolderKanban, List, Server } from 'lucide-react';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { SessionList, type SessionGroup } from '@/product/session/patterns/SessionList';
import { NeedsAttentionSection } from '@/app/patterns/NeedsAttentionSection';
import { useSessionAttention } from '@/product/session/hooks/sessionAttentionState';
import { useSessionListViewState } from '@/product/session/hooks/useSessionListViewState';
import { useSessionMetadata } from '@/product/session/hooks/useSessionMetadata';
import { metadataDisplayTitle } from '@/product/session/model/sessionMetadata';
import { bucketSessions } from '@/product/session/model/sessionHistory';
import {
  buildActiveFilterChips,
  buildNeedsAttentionQueue,
  computeProjectAttentionCounts,
  EMPTY_SESSION_MULTI_FILTERS,
  EXTENDED_REACHABILITY_LABELS,
  filterOrdinarySessions,
  hasActiveSessionFilters,
  loadPersistedProjectFilters,
  savePersistedProjectFilters,
  toggleMultiFilterValue,
  type ActiveFilterChipDescriptor,
  type SessionMultiSelectFilters,
  type SessionProjectScope,
  type SessionReachabilityFacet,
} from '@/product/session/model/sessionAttention';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { SidebarAgentsEntry } from '@/app/patterns/SidebarAgentsEntry';
import { SidebarServerStatus } from '@/app/patterns/SidebarServerStatus';
import { SidebarTopActions } from '@/app/patterns/SidebarTopActions';
import { SessionListHeader } from '@/app/patterns/SessionListHeader';
import { ProjectNavSection } from '@/app/patterns/ProjectsSection';
import { useSidebarSections } from '@/app/useSidebarSections';
import { emptyProjectShell, type ProjectShellProps } from '@/product/project/types';
import type { AgentShellProps } from '@/product/agent/types';
import { sortSessions } from '@/product/session/model/sortSessions';
import type { SortDirection, SortField, StatusFilter } from '@/product/session/types';
import {
  webSessionNavigation,
  webSessionViews,
  type WebSessionGroup,
  type WebSessionView,
} from '@/app/webSessionNavigation';
import type { Agent, Session } from '@/types';
import type { ConnectionState } from '@/platform/socket';
import type { DomainState } from '@/product/session/model/domainState';

export interface SidebarProps {
  className?: string;
  agents: Agent[];
  filteredSessions: Session[];
  sessions?: Session[];
  serverScope?: string;
  /**
   * Total Sessions before search/filter. Retained for the App's composition,
   * which owns its own counts; the Web column states the rows it actually
   * shows.
   */
  totalSessionCount: number;
  staleAgents: string[];
  selectedId: string | null;
  clientSessionId: string;
  loadingSessions: boolean;
  searchQuery: string;
  setSearchQuery: (q: string) => void;
  statusFilter: StatusFilter;
  setStatusFilter: (f: StatusFilter) => void;
  sortField: SortField;
  sortDirection: SortDirection;
  toggleSort: (field: SortField) => void;
  isSearchActive: boolean;
  connectionStatus: ConnectionState;
  /** Kept for the shared SidebarProps contract; the Web footer shows server state only. */
  domain: DomainState | null;
  /** False in the narrow overlay, where there is no column to collapse. */
  collapsible?: boolean;
  /**
   * Controlled collapse state. The WebLayout owns the column geometry; this is
   * only the sidebar's view of it, used for `data-collapsed` and accessibility.
   */
  collapsed?: boolean;
  onCollapsedChange?: (collapsed: boolean) => void;
  /** The narrow overlay's close path. */
  onCloseDrawer?: () => void;
  onCreate: () => void;
  onRefresh: () => void;
  /** #4602: live refresh state, and the Agent registry's own manual entry. */
  refreshingSessions?: boolean;
  refreshingAgents?: boolean;
  onRefreshAgents?: () => void;
  onSelect: (session: Session) => void;
  onSelectAttention?: (item: import('@/product/session/model/sessionAttention').NeedsAttentionQueueItem) => void;
  onConfigure: (session: Session) => void;
  onKill: (session: Session) => void;
  onViewDetails?: (session: Session) => void;
  onEditDetails?: (session: Session) => void;
  onAssociateProject?: (session: Session) => void;
  /** Projects are a first-class sibling destination, not a Session parent (#3025). */
  projectShell?: ProjectShellProps;
  /** Agent Details and registry removal callbacks; independent of Session (#5660). */
  agentShell?: AgentShellProps;
  /** The canonical search input, focused when the rail's Search shortcut expands. */
  searchInputRef?: RefObject<HTMLInputElement | null>;
  searchDisclosure?: { open: boolean; onOpenChange: (open: boolean) => void };
  /** Controlled collapse state & focus target for the `Needs attention` queue (#5658). */
  attentionDisclosure?: {
    collapsed: boolean;
    onCollapsedChange: (collapsed: boolean) => void;
  };
  attentionToggleRef?: RefObject<HTMLButtonElement | null>;
  /** Focus target after the rail expands the column (#3075). */
  collapseButtonRef?: RefObject<HTMLButtonElement | null>;
}

const sortOptions = [
  { value: 'recent', label: 'Last active ↓', field: 'activity', direction: 'desc' },
  { value: 'oldest', label: 'Last active ↑', field: 'activity', direction: 'asc' },
  { value: 'name', label: 'Name A–Z', field: 'name', direction: 'asc' },
  { value: 'reverse', label: 'Name Z–A', field: 'name', direction: 'desc' },
] satisfies { value: string; label: string; field: SortField; direction: SortDirection }[];

function WebSearchMiss({
  query,
  hasFilters,
  onClear,
}: {
  query: string;
  hasFilters: boolean;
  onClear: () => void;
}) {
  const searching = query.trim().length > 0;
  return (
    <div
      data-testid="session-search-miss"
      className="flex flex-col items-center gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-4)] text-center text-muted-foreground"
    >
      <p className={chromeSansRole('secondary')}>
        {searching ? `No sessions match “${query}”` : 'No sessions match these filters.'}
      </p>
      <Button
        type="button"
        variant="ghost"
        onClick={() => onClear()}
        data-testid={searching ? 'session-search-clear' : 'session-filter-clear'}
        className={chromeSansRole('body')}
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

function useCurrentSessionRow({
  containerRef,
  visibleRows,
  results,
  selectedId,
  relationshipMode,
  expandedSessionIds,
}: {
  containerRef: RefObject<HTMLDivElement | null>;
  visibleRows: SessionGroup[] | undefined;
  results: Session[];
  selectedId: string | null;
  relationshipMode: boolean;
  expandedSessionIds: Iterable<string>;
}) {
  const [outside, setOutside] = useState(false);
  const pendingFocus = useRef(false);

  useEffect(() => {
    const container = containerRef.current;
    const row =
      container?.querySelector<HTMLElement>('[data-selected="true"]') ?? null;
    const viewport = row?.closest('[data-slot="scroll-area-viewport"]');
    if (pendingFocus.current && row) {
      pendingFocus.current = false;
      row.scrollIntoView({ block: 'nearest' });
      row
        .querySelector<HTMLButtonElement>('button[aria-current="true"]')
        ?.focus({ preventScroll: true });
    }
    if (!row || !viewport || typeof IntersectionObserver === 'undefined') {
      return;
    }
    const observer = new IntersectionObserver(
      ([entry]) => setOutside(!entry.isIntersecting),
      { root: viewport },
    );
    observer.observe(row);
    return () => observer.disconnect();
  }, [
    containerRef,
    visibleRows,
    results,
    selectedId,
    relationshipMode,
    expandedSessionIds,
  ]);

  return { outside, pendingFocus };
}

function sidebarGroups({
  groupedRows,
  history,
  view,
  relationshipMode,
  filtering,
  isGroupClosed,
  toggleGroup,
}: {
  groupedRows: WebSessionGroup[];
  history: ReturnType<typeof bucketSessions>;
  view: WebSessionView;
  relationshipMode: boolean;
  filtering: boolean;
  isGroupClosed: (key: string) => boolean;
  toggleGroup: (key: string) => void;
}): SessionGroup[] | undefined {
  return relationshipMode
    ? undefined
    : view !== 'flat'
      ? groupedRows.map((group) => {
          const isOpen = !isGroupClosed(group.key);
          return {
            key: group.key,
            header: (
              <button
                type="button"
                data-testid="sidebar-session-group"
                data-group-key={group.key}
                aria-expanded={isOpen}
                disabled={filtering}
                onClick={() => toggleGroup(group.key)}
                className={cn(
                  'flex min-h-[length:var(--nession-control-sm)] min-w-0 items-center gap-[var(--nession-shell-space-1)] px-[var(--nession-shell-space-2)] text-left text-muted-foreground',
                  chromeSansRole('secondary'),
                )}
              >
                <ChevronRight
                  aria-hidden
                  className={cn(
                    'size-[length:var(--nession-icon-sm)] shrink-0',
                    isOpen && 'rotate-90',
                  )}
                />
                <span className="min-w-0 flex-1 truncate" title={group.name}>
                  {group.name}
                  {group.status && (
                    <span className={cn('block', chromeSansRole('metadata'))}>
                      {group.status}
                    </span>
                  )}
                </span>
                <span className="tabular-nums">{group.sessions.length}</span>
              </button>
            ),
            sessions: isOpen ? group.sessions : [],
          };
        })
      : history.length <= 1
        ? undefined
        : history.map((bucket) => ({
            key: bucket.key,
            header: (
              <h2
                data-testid="session-group-label"
                className={cn(
                  'px-[var(--nession-shell-space-2)] pt-[var(--nession-shell-space-2)] pb-[var(--nession-shell-space-1)] text-muted-foreground',
                  chromeSansRole('secondary'),
                )}
              >
                {bucket.label}
              </h2>
            ),
            sessions: bucket.sessions,
          }));
}

const viewIcons = { flat: List, project: FolderKanban, agent: Server };

function SidebarViewActions({
  count,
  total,
  filtering,
  view,
  setView,
}: {
  count: number;
  total: number;
  filtering: boolean;
  view: WebSessionView;
  setView: (view: WebSessionView) => void;
}) {
  const Icon = viewIcons[view];
  const label = webSessionViews.find((option) => option.value === view)?.label;
  return (
    <>
      <output
        data-testid="sidebar-session-count"
        className={
          filtering
            ? cn('tabular-nums text-muted-foreground', chromeSansRole('caption'))
            : 'sr-only'
        }
      >
        {filtering ? `${count} of ${total}` : count}
      </output>
      <DropdownMenu>
        <DropdownMenuTrigger
          render={
            <Button
              type="button"
              size="icon-sm"
              variant="ghost"
              aria-label="Session view"
              aria-description={label}
              title={`Session view · ${label}`}
              data-view={view}
              className="text-muted-foreground hover:text-foreground max-lg:size-[length:var(--nession-projects-actions-touch-size)]"
            />
          }
        >
          <Icon className="size-[length:var(--nession-icon-sm)]" aria-hidden />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-max whitespace-nowrap">
          <DropdownMenuRadioGroup
            value={view}
            onValueChange={(value) => {
              const next = webSessionViews.find((option) => option.value === value);
              if (next) {
                setView(next.value);
              }
            }}
          >
            {webSessionViews.map(({ value, label: optionLabel }) => {
              const ViewIcon = viewIcons[value];
              return (
                <DropdownMenuRadioItem key={value} value={value} closeOnClick>
                  <ViewIcon aria-hidden />
                  {optionLabel}
                </DropdownMenuRadioItem>
              );
            })}
          </DropdownMenuRadioGroup>
        </DropdownMenuContent>
      </DropdownMenu>
    </>
  );
}

function CurrentSessionHint({
  title,
  onLocate,
}: {
  title: string;
  onLocate: () => void;
}) {
  return (
    <button
      type="button"
      data-testid="sidebar-current-session"
      onClick={() => onLocate()}
      className={cn(
        'mx-[var(--nession-shell-space-2)] shrink-0 rounded-[var(--nession-radius-control)] bg-muted px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-left',
        chromeSansRole('secondary'),
      )}
    >
      <span className="block text-muted-foreground">Current session</span>
      <span className="block wrap-anywhere">{title}</span>
    </button>
  );
}

function useSidebarSearch(
  searchInputRef: SidebarProps['searchInputRef'],
  searchDisclosure: SidebarProps['searchDisclosure'],
  setSearchQuery: SidebarProps['setSearchQuery'],
) {
  const fallbackSearchRef = useRef<HTMLInputElement>(null);
  const searchRef = searchInputRef ?? fallbackSearchRef;
  const [localSearchOpen, setLocalSearchOpen] = useState(false);
  const searchOpen = searchDisclosure?.open ?? localSearchOpen;
  const setSearchOpen = searchDisclosure?.onOpenChange ?? setLocalSearchOpen;
  const focusSearchOnOpen = useRef(false);
  useEffect(() => {
    if (searchOpen && focusSearchOnOpen.current) {
      focusSearchOnOpen.current = false;
      searchRef.current?.focus();
    }
  }, [searchOpen, searchRef]);

  function toggleSearch() {
    if (searchOpen) {
      setSearchQuery('');
    } else {
      focusSearchOnOpen.current = true;
    }
    setSearchOpen(!searchOpen);
  }
  return { searchRef, searchOpen, toggleSearch };
}

function buildExtraReachOptions(
  agents: Agent[],
  sessions: Session[],
  staleAgents: string[],
): { value: SessionReachabilityFacet; label: string }[] {
  const extras: { value: SessionReachabilityFacet; label: string }[] = [];
  const staleSet = new Set(staleAgents);
  const hasDegraded = agents.some((a) => a.status === 'degraded');
  const hasUnknown =
    sessions.some((s) => !agents.some((a) => a.agent_id === s.agent_id)) ||
    agents.some((a) => staleSet.has(a.agent_id) && a.status !== 'offline');
  if (hasDegraded) {
    extras.push({ value: 'degraded', label: EXTENDED_REACHABILITY_LABELS.degraded });
  }
  if (hasUnknown) {
    extras.push({ value: 'unknown', label: EXTENDED_REACHABILITY_LABELS.unknown });
  }
  return extras;
}

function SidebarProjectScopeBar({
  visible,
  projectScope,
  options,
  onChange,
}: {
  visible: boolean;
  projectScope: SessionProjectScope;
  options: readonly { value: string; label: string }[];
  onChange: (next: SessionProjectScope) => void;
}) {
  if (!visible) {
    return null;
  }
  return (
    <div
      data-testid="sidebar-project-scope"
      className="px-[var(--nession-shell-space-2)] pb-[var(--nession-shell-space-1)]"
    >
      <Select
        value={projectScope}
        items={[...options]}
        onValueChange={(next) => {
          if (next) {
            onChange(next as SessionProjectScope);
          }
        }}
      >
        <SelectTrigger size="sm" aria-label="Project scope" className="w-full">
          <SelectValue>
            {options.find((opt) => opt.value === projectScope)?.label ??
              'All projects'}
          </SelectValue>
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

function useSidebarFilterPersistence(
  serverScope: string,
  setSearchQuery: (query: string) => void,
) {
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
      setMultiFilters(next);
      savePersistedProjectFilters(serverScope, projectScope, next);
    },
    [serverScope, projectScope],
  );
  const handleRemoveChip = useCallback(
    (chip: ActiveFilterChipDescriptor) => {
      if (chip.key.startsWith('project-scope:')) {
        handleProjectScopeChange('all');
        return;
      }
      handleMultiFiltersChange(
        toggleMultiFilterValue(multiFilters, chip.dimension, chip.value as never),
      );
    },
    [handleMultiFiltersChange, handleProjectScopeChange, multiFilters],
  );
  const clearConditions = useCallback(() => {
    setSearchQuery('');
    handleMultiFiltersChange(EMPTY_SESSION_MULTI_FILTERS);
    if (projectScope !== 'all') {
      setProjectScope('all');
    }
  }, [handleMultiFiltersChange, projectScope, setSearchQuery]);

  return {
    projectScope,
    multiFilters,
    handleProjectScopeChange,
    handleMultiFiltersChange,
    handleRemoveChip,
    clearConditions,
  };
}

function useSidebarAttentionFiltering({
  sessions,
  agents,
  projectShell,
  staleAgents,
  connectionStatus,
  serverScope,
  searchQuery,
  setSearchQuery,
  navigation,
}: {
  sessions: Session[];
  agents: Agent[];
  projectShell: ProjectShellProps;
  staleAgents: string[];
  connectionStatus: ConnectionState;
  serverScope: string;
  searchQuery: string;
  setSearchQuery: (query: string) => void;
  navigation: ReturnType<typeof webSessionNavigation>;
}) {
  const persisted = useSidebarFilterPersistence(serverScope, setSearchQuery);
  const attention = useSessionAttention();
  const serverConnected = connectionStatus === 'connected' && !attention.streamStale;

  const attentionQueue = useMemo(
    () =>
      buildNeedsAttentionQueue({
        sessions, agents, projects: projectShell.projects, staleAgentIds: staleAgents,
        serverConnected, projectScope: persisted.projectScope,
        openAttentionBySession: attention.openAttentionBySession,
        executionBySession: attention.executionBySession,
        acknowledgedRefs: attention.acknowledgedRefs,
      }),
    [sessions, agents, projectShell.projects, staleAgents, serverConnected, persisted.projectScope, attention],
  );

  const projectCounts = useMemo(
    () =>
      computeProjectAttentionCounts({
        sessions,
        openAttentionBySession: attention.openAttentionBySession,
        serverReportedCounts: attention.projectAttentionCounts,
      }),
    [sessions, attention.openAttentionBySession, attention.projectAttentionCounts],
  );

  const { matching: filteredOrdinary, totalOrdinaryInScope } = useMemo(
    () =>
      filterOrdinarySessions({
        sessions, agents, projects: projectShell.projects, staleAgentIds: staleAgents,
        serverConnected, projectScope: persisted.projectScope, searchQuery,
        filters: persisted.multiFilters,
        openAttentionBySession: attention.openAttentionBySession,
        executionBySession: attention.executionBySession,
        deduplicateAttention: attention.attentionSectionActive,
      }),
    [sessions, agents, projectShell.projects, staleAgents, serverConnected, persisted.projectScope, searchQuery, persisted.multiFilters, attention],
  );

  const projectScopeOptions = useMemo(() => {
    const valid = navigation.projectOptions.filter(
      (opt) => opt.value === 'unbound' || opt.value.startsWith('project:'),
    );
    return [{ value: 'all', label: 'All projects' }, ...valid];
  }, [navigation.projectOptions]);

  const extraReachOptions = useMemo(
    () => buildExtraReachOptions(agents, sessions, staleAgents),
    [agents, sessions, staleAgents],
  );

  const activeChips = useMemo(() => {
    const chips = buildActiveFilterChips(persisted.multiFilters, navigation.agentOptions);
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
  }, [persisted.multiFilters, navigation.agentOptions, persisted.projectScope, projectScopeOptions]);

  return {
    attention,
    ...persisted,
    attentionQueue,
    projectCounts,
    filteredOrdinary,
    totalOrdinaryInScope,
    projectScopeOptions,
    extraReachOptions,
    activeChips,
  };
}

function useSidebarGroupingState({
  view,
  filtering,
  navigation,
  results,
  relationshipMode,
  selectedId,
  listRef,
  expandedSessionIds,
}: {
  view: WebSessionView;
  filtering: boolean;
  navigation: ReturnType<typeof webSessionNavigation>;
  results: Session[];
  relationshipMode: boolean;
  selectedId: string | null;
  listRef: RefObject<HTMLDivElement | null>;
  expandedSessionIds: Iterable<string>;
}) {
  const [closedGroups, setClosedGroups] = useState<Set<string>>(() => new Set());
  const history = useMemo(() => bucketSessions(results, Date.now()), [results]);
  const groupedRows = useMemo(
    () => (view === 'flat' ? [] : navigation.groups(results, view)),
    [view, navigation, results],
  );
  const selectedGroup = groupedRows.find((group) =>
    group.sessions.some((session) => session.session_id === selectedId),
  );
  const isGroupClosed = useCallback(
    (key: string) => !filtering && closedGroups.has(`${view}:${key}`),
    [filtering, closedGroups, view],
  );
  const toggleGroup = useCallback(
    (key: string) => {
      const groupKey = `${view}:${key}`;
      setClosedGroups((previous) => {
        const next = new Set(previous);
        if (next.has(groupKey)) {
          next.delete(groupKey);
        } else {
          next.add(groupKey);
        }
        return next;
      });
    },
    [view],
  );
  const groups = useMemo(
    () =>
      sidebarGroups({
        groupedRows,
        history,
        view,
        relationshipMode,
        filtering,
        isGroupClosed,
        toggleGroup,
      }),
    [groupedRows, history, view, relationshipMode, filtering, isGroupClosed, toggleGroup],
  );
  const { outside, pendingFocus } = useCurrentSessionRow({
    containerRef: listRef,
    visibleRows: groups,
    results,
    selectedId,
    relationshipMode,
    expandedSessionIds,
  });
  const [treeRowMissing, setTreeRowMissing] = useState(false);
  useEffect(() => {
    setTreeRowMissing(
      relationshipMode && !listRef.current?.querySelector('[data-selected="true"]'),
    );
  }, [relationshipMode, results, selectedId, expandedSessionIds, listRef]);

  return {
    history,
    groups,
    selectedGroup,
    isGroupClosed,
    toggleGroup,
    outside,
    pendingFocus,
    treeRowMissing,
  };
}

function focusAttentionSessionRow(
  sidebarRoot: HTMLElement | null,
  selectedId: string,
  setAttentionCollapsed: (collapsed: boolean) => void,
) {
  setAttentionCollapsed(false);
  requestAnimationFrame(() => {
    const attnBtn = sidebarRoot?.querySelector<HTMLButtonElement>(
      `[data-attention-session-id="${CSS.escape(selectedId)}"]`,
    );
    attnBtn?.scrollIntoView({ block: 'nearest' });
    attnBtn?.focus({ preventScroll: true });
  });
}

function locateCurrentSessionRow({
  active,
  selectedId,
  projectScope,
  onResetProjectScope,
  openAttentionBySession,
  sidebarRoot,
  setAttentionCollapsed,
  selectedInResults,
  clearConditions,
  selectedGroup,
  isGroupClosed,
  toggleGroup,
  treeRowMissing,
  resetTreeView,
  listRoot,
  pendingFocus,
}: {
  active: Session | undefined;
  selectedId: string | null;
  projectScope: SessionProjectScope;
  onResetProjectScope: () => void;
  openAttentionBySession: ReadonlyMap<string, unknown[]>;
  sidebarRoot: HTMLElement | null;
  setAttentionCollapsed: (collapsed: boolean) => void;
  selectedInResults: boolean;
  clearConditions: () => void;
  selectedGroup: WebSessionGroup | undefined;
  isGroupClosed: (key: string) => boolean;
  toggleGroup: (key: string) => void;
  treeRowMissing: boolean;
  resetTreeView: () => void;
  listRoot: HTMLElement | null;
  pendingFocus: RefObject<boolean>;
}) {
  pendingFocus.current = true;
  if (active) {
    const desiredScope: SessionProjectScope = active.project_id
      ? `project:${active.project_id}`
      : 'unbound';
    if (projectScope !== 'all' && projectScope !== desiredScope) {
      onResetProjectScope();
    }
  }
  if (selectedId && (openAttentionBySession.get(selectedId)?.length ?? 0) > 0) {
    focusAttentionSessionRow(sidebarRoot, selectedId, setAttentionCollapsed);
    pendingFocus.current = false;
    return;
  }
  if (!selectedInResults) {
    clearConditions();
  }
  if (selectedGroup && isGroupClosed(selectedGroup.key)) {
    toggleGroup(selectedGroup.key);
  }
  if (treeRowMissing) {
    resetTreeView();
  }
  const row = listRoot?.querySelector<HTMLButtonElement>('button[aria-current="true"]');
  if (row) {
    row.scrollIntoView({ block: 'nearest' });
    row.focus({ preventScroll: true });
    pendingFocus.current = false;
  }
}

function shouldShowCurrentHint({
  activeTitle,
  attentionSectionActive,
  attentionQueue,
  selectedId,
  attentionCollapsed,
  results,
  selectedGroup,
  isGroupClosed,
  outside,
  treeRowMissing,
}: {
  activeTitle: string | null;
  attentionSectionActive: boolean;
  attentionQueue: readonly { session: Session }[];
  selectedId: string | null;
  attentionCollapsed: boolean;
  results: readonly Session[];
  selectedGroup: WebSessionGroup | undefined;
  isGroupClosed: (key: string) => boolean;
  outside: boolean;
  treeRowMissing: boolean;
}): { showCurrent: boolean; selectedInResults: boolean } {
  const selectedInAttention = attentionQueue.some(
    (item) => item.session.session_id === selectedId,
  );
  const visibleInAttention =
    attentionSectionActive && selectedInAttention && !attentionCollapsed;
  const selectedInResults = results.some((s) => s.session_id === selectedId);
  const groupHidden = Boolean(selectedGroup && isGroupClosed(selectedGroup.key));
  const showCurrent = Boolean(
    activeTitle &&
      !visibleInAttention &&
      (!selectedInResults || groupHidden || outside || treeRowMissing),
  );
  return { showCurrent, selectedInResults };
}

function useSidebarViewModel(
  props: SidebarProps,
  sidebarRootRef: RefObject<HTMLElement | null>,
  listRef: RefObject<HTMLDivElement | null>,
) {
  const {
    agents,
    filteredSessions,
    sessions = filteredSessions,
    serverScope = 'fixture',
    totalSessionCount,
    staleAgents,
    selectedId,
    searchQuery,
    setSearchQuery,
    connectionStatus,
    projectShell = emptyProjectShell(),
    searchInputRef,
    searchDisclosure,
    attentionDisclosure,
  } = props;

  const sections = useSidebarSections(serverScope);
  const [view, setView] = useState<WebSessionView>('flat');
  const [sort, setSort] = useState('recent');
  const [localAttentionCollapsed, setLocalAttentionCollapsed] = useState(false);
  const attentionCollapsed = attentionDisclosure?.collapsed ?? localAttentionCollapsed;
  const setAttentionCollapsed =
    attentionDisclosure?.onCollapsedChange ?? setLocalAttentionCollapsed;

  const relations = useSessionListViewState();
  const navigation = useMemo(
    () =>
      webSessionNavigation({
        sessions, agents, projects: projectShell.projects,
        projectLoading: projectShell.loading, staleAgentIds: staleAgents,
      }),
    [sessions, agents, projectShell.projects, projectShell.loading, staleAgents],
  );

  const filterState = useSidebarAttentionFiltering({
    sessions, agents, projectShell, staleAgents, connectionStatus,
    serverScope, searchQuery, setSearchQuery, navigation,
  });
  const lastAgentFilterNonceRef = useRef<number | null>(null);
  const agentFilterRequest = props.agentShell?.agentFilterRequest;
  useEffect(() => {
    if (!agentFilterRequest || agentFilterRequest.nonce === lastAgentFilterNonceRef.current) {
      return;
    }
    lastAgentFilterNonceRef.current = agentFilterRequest.nonce;
    filterState.handleMultiFiltersChange({
      ...filterState.multiFilters,
      agent: [agentFilterRequest.agentId],
    });
  }, [agentFilterRequest, filterState]);

  const sortOption = sortOptions.find((option) => option.value === sort) ?? sortOptions[0];
  const results = useMemo(
    () => sortSessions(filterState.filteredOrdinary, sortOption.field, sortOption.direction),
    [filterState.filteredOrdinary, sortOption],
  );

  const hasFacetFilters =
    hasActiveSessionFilters(filterState.multiFilters) || filterState.projectScope !== 'all';
  const filtering = Boolean(searchQuery.trim()) || hasFacetFilters;
  const relationshipMode = view === 'flat' && relations.relationshipMode;
  const grouping = useSidebarGroupingState({
    view, filtering, navigation, results, relationshipMode, selectedId, listRef,
    expandedSessionIds: relations.expandedSessionIds,
  });

  const active = sessions.find((session) => session.session_id === selectedId);
  const metadata = useSessionMetadata(selectedId);
  const activeTitle = active ? metadataDisplayTitle(metadata.metadata, active.session_name) : null;
  const search = useSidebarSearch(searchInputRef, searchDisclosure, setSearchQuery);
  const onlineCount = agents.filter((agent) => agent.status === 'online').length;
  const { showCurrent, selectedInResults } = shouldShowCurrentHint({
    activeTitle, attentionSectionActive: filterState.attention.attentionSectionActive,
    attentionQueue: filterState.attentionQueue, selectedId, attentionCollapsed, results,
    selectedGroup: grouping.selectedGroup, isGroupClosed: grouping.isGroupClosed,
    outside: grouping.outside, treeRowMissing: grouping.treeRowMissing,
  });
  const locateCurrent = () =>
    locateCurrentSessionRow({
      active, selectedId, projectScope: filterState.projectScope,
      onResetProjectScope: () => filterState.handleProjectScopeChange('all'),
      openAttentionBySession: filterState.attention.openAttentionBySession,
      sidebarRoot: sidebarRootRef.current, setAttentionCollapsed, selectedInResults,
      clearConditions: filterState.clearConditions, selectedGroup: grouping.selectedGroup,
      isGroupClosed: grouping.isGroupClosed, toggleGroup: grouping.toggleGroup,
      treeRowMissing: grouping.treeRowMissing, resetTreeView: () => relations.setView('flat'),
      listRoot: listRef.current, pendingFocus: grouping.pendingFocus,
    });
  const effectiveTotalCount = filterState.attention.attentionSectionActive
    ? filterState.totalOrdinaryInScope
    : totalSessionCount;

  return {
    projectShell, sections, view, setView, sort, setSort, attentionCollapsed,
    setAttentionCollapsed, relations, navigation, filterState, results,
    hasFacetFilters, filtering, relationshipMode, grouping, active, activeTitle,
    search, onlineCount, showCurrent, locateCurrent, effectiveTotalCount,
  };
}

export function Sidebar(props: SidebarProps) {
  const sidebarRootRef = useRef<HTMLElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const vm = useSidebarViewModel(props, sidebarRootRef, listRef);
  const { filterState, relations, grouping, search } = vm;

  return (
    <aside
      ref={sidebarRootRef}
      data-testid="sidebar"
      data-collapsed={props.collapsed ? 'true' : undefined}
      aria-label="Session navigation"
      className={cn('bg-sidebar flex h-full w-full shrink-0 flex-col overflow-hidden', props.className)}
    >
      <SidebarTopActions
        collapsible={props.collapsible ?? true}
        onCollapse={() => props.onCollapsedChange?.(true)}
        onCloseDrawer={props.onCloseDrawer}
        onCreate={props.onCreate}
        createDisabled={vm.onlineCount === 0}
        collapseButtonRef={props.collapseButtonRef}
        searchOpen={search.searchOpen}
        onToggleSearch={search.toggleSearch}
      />
      <SidebarProjectScopeBar
        visible={filterState.attention.attentionSectionActive && vm.projectShell.projects.length > 0}
        projectScope={filterState.projectScope}
        options={filterState.projectScopeOptions}
        onChange={filterState.handleProjectScopeChange}
      />
      <NeedsAttentionSection
        visible={filterState.attention.attentionSectionActive}
        items={filterState.attentionQueue}
        selectedId={props.selectedId}
        collapsed={vm.attentionCollapsed}
        onToggleCollapsed={() => vm.setAttentionCollapsed(!vm.attentionCollapsed)}
        stale={filterState.attention.streamStale || props.connectionStatus !== 'connected'}
        experience="web"
        toggleRef={props.attentionToggleRef}
        onSelect={props.onSelect}
        onSelectAttention={props.onSelectAttention}
      />
      <SessionListHeader
        searchOpen={search.searchOpen}
        viewActions={<SidebarViewActions count={vm.results.length} total={vm.effectiveTotalCount} filtering={vm.filtering} view={vm.view} setView={vm.setView} />}
        searchQuery={props.searchQuery}
        setSearchQuery={props.setSearchQuery}
        searchInputRef={search.searchRef}
        scrollRootRef={sidebarRootRef}
        onRefresh={props.onRefresh}
        loadingSessions={props.refreshingSessions ?? props.loadingSessions}
        multiFilters={filterState.multiFilters}
        onMultiFiltersChange={filterState.handleMultiFiltersChange}
        onClearAllFilters={() => filterState.handleMultiFiltersChange(EMPTY_SESSION_MULTI_FILTERS)}
        activeChips={filterState.activeChips}
        onRemoveChip={filterState.handleRemoveChip}
        agentOptions={vm.navigation.agentOptions}
        extraReachOptions={filterState.extraReachOptions}
        matchingCount={vm.results.length}
        projectScopeField={
          filterState.projectScopeOptions.length > 1
            ? { label: 'Project', value: filterState.projectScope, options: filterState.projectScopeOptions, onChange: (val) => filterState.handleProjectScopeChange((val || 'all') as SessionProjectScope) }
            : undefined
        }
        sort={{ label: 'Sort by', value: vm.sort, options: sortOptions, onChange: vm.setSort }}
        relationshipControl={
          vm.view === 'flat' ? (
            <label className={cn('flex items-center gap-[var(--nession-shell-space-1)] text-muted-foreground', chromeSansRole('metadata'))}>
              <Checkbox checked={relations.relationshipMode} onCheckedChange={(checked) => relations.setView(checked ? 'relationship' : 'flat')} />
              Show session relationships
            </label>
          ) : null
        }
      />
      <div ref={listRef} className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {vm.showCurrent && vm.activeTitle ? <CurrentSessionHint title={vm.activeTitle} onLocate={vm.locateCurrent} /> : null}
        <SessionList
          sessions={vm.results} agents={props.agents} staleAgentIds={props.staleAgents}
          selectedId={props.selectedId} clientSessionId={props.clientSessionId}
          loading={props.loadingSessions} isSearchActive={vm.filtering} groups={grouping.groups}
          serverConnected={props.connectionStatus === 'connected'}
          compactRows showRowRecency={vm.view !== 'flat' || grouping.history.length <= 1}
          relationshipMode={vm.relationshipMode} expandedSessionIds={relations.expandedSessionIds}
          onToggleSessionExpanded={relations.toggleSessionExpanded} onSelect={props.onSelect}
          onConfigure={props.onConfigure} onKill={props.onKill}
          onViewDetails={props.onViewDetails} onEditDetails={props.onEditDetails}
          onAssociateProject={props.onAssociateProject}
          searchMissState={<WebSearchMiss query={props.searchQuery} hasFilters={vm.hasFacetFilters} onClear={filterState.clearConditions} />}
        />
      </div>
      <ProjectNavSection shell={vm.projectShell} disclosure={{ open: vm.sections.projects, onToggle: () => vm.sections.toggle('projects') }} attentionCounts={filterState.projectCounts} />
      <SidebarAgentsEntry
        agents={props.agents} activeAgentId={vm.active?.agent_id ?? null} onlineCount={vm.onlineCount}
        staleAgentIds={props.staleAgents} agentShell={props.agentShell}
        onRefresh={props.onRefreshAgents} refreshing={props.refreshingAgents}
        open={vm.sections.agents} onToggle={() => vm.sections.toggle('agents')}
      />
      <SidebarServerStatus connectionStatus={props.connectionStatus} />
    </aside>
  );
}
