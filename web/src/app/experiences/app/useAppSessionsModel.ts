import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type RefObject,
} from 'react';
import { useSessionAttention } from '@/product/session/hooks/sessionAttentionState';
import { useSessionListViewState } from '@/product/session/hooks/useSessionListViewState';
import { useSessionMetadata } from '@/product/session/hooks/useSessionMetadata';
import { metadataDisplayTitle } from '@/product/session/model/sessionMetadata';
import { bucketSessions } from '@/product/session/model/sessionHistory';
import { sortSessions } from '@/product/session/model/sortSessions';
import {
  buildActiveFilterChips,
  buildNeedsAttentionQueue,
  computeProjectAttentionCounts,
  countActiveSessionFilters,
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
import { emptyProjectShell } from '@/product/project/types';
import { useSidebarSections } from '@/app/useSidebarSections';
import {
  webSessionNavigation,
  type WebSessionGroup,
  type WebSessionView,
} from '@/app/webSessionNavigation';
import type { SidebarProps } from '@/app/Sidebar';
import type { Session } from '@/types';
import type { SortDirection, SortField, StatusFilter } from '@/app/useDashboard';
import type { AppSessionChipItem } from './AppSessionsHeader';

export type AppSessionSortKey = 'recent' | 'oldest' | 'name' | 'reverse';

export interface AppSessionSortOption {
  value: AppSessionSortKey;
  label: string;
  field: SortField;
  direction: SortDirection;
}

export const APP_SESSION_SORT_OPTIONS: readonly AppSessionSortOption[] = [
  { value: 'recent', label: 'Last active ↓', field: 'activity', direction: 'desc' },
  { value: 'oldest', label: 'Last active ↑', field: 'activity', direction: 'asc' },
  { value: 'name', label: 'Name A–Z', field: 'name', direction: 'asc' },
  { value: 'reverse', label: 'Name Z–A', field: 'name', direction: 'desc' },
];

export type AppSessionsSurfaceInput = Omit<
  SidebarProps,
  'className' | 'collapsible' | 'collapsed' | 'onCollapsedChange'
>;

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

function collectExactAncestorIds(
  sessions: readonly Session[],
  selectedId: string,
): string[] {
  const byId = new Map(sessions.map((s) => [s.session_id, s]));
  const ancestors: string[] = [];
  const seen = new Set<string>([selectedId]);
  let current = byId.get(selectedId);
  while (current?.parent) {
    const parent = byId.get(current.parent.session_id);
    if (!parent || seen.has(parent.session_id)) {
      break;
    }
    if (parent.instance_id && current.parent.instance_id && parent.instance_id !== current.parent.instance_id) {
      break;
    }
    seen.add(parent.session_id);
    ancestors.push(parent.session_id);
    current = parent;
  }
  return ancestors;
}

function useAppFilterState({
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
  const handleRemoveFacetChip = useCallback(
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
  const handleClearFilters = useCallback(() => {
    handleMultiFiltersChange(EMPTY_SESSION_MULTI_FILTERS);
    if (projectScope !== 'all') {
      handleProjectScopeChange('all');
    }
  }, [handleMultiFiltersChange, handleProjectScopeChange, projectScope]);
  const handleClearAllConditions = useCallback(() => {
    setSearchQuery('');
    handleClearFilters();
  }, [handleClearFilters, setSearchQuery]);

  return {
    projectScope,
    effectiveFilters,
    handleProjectScopeChange,
    handleMultiFiltersChange,
    handleRemoveFacetChip,
    handleClearFilters,
    handleClearAllConditions,
  };
}

function useCurrentSessionTracking({
  listRef,
  trackingKey,
  results,
  selectedId,
  relationshipMode,
  expandedSessionIds,
}: {
  listRef: RefObject<HTMLDivElement | null>;
  trackingKey: string;
  results: Session[];
  selectedId: string | null;
  relationshipMode: boolean;
  expandedSessionIds: Iterable<string>;
}) {
  const [outside, setOutside] = useState(false);
  const [treeRowMissing, setTreeRowMissing] = useState(false);
  const pendingFocus = useRef(false);

  useEffect(() => {
    const container = listRef.current;
    const row = container?.querySelector<HTMLElement>('[data-selected="true"]') ?? null;
    setTreeRowMissing(relationshipMode && !row);
    if (pendingFocus.current && row) {
      pendingFocus.current = false;
      row.scrollIntoView?.({ block: 'nearest' });
      row
        .querySelector<HTMLButtonElement>('button[aria-current="true"]')
        ?.focus({ preventScroll: true });
    }
    const viewport = row?.closest('[data-slot="scroll-area-viewport"]');
    if (!row || !viewport || typeof IntersectionObserver === 'undefined') {
      setOutside(false);
      return;
    }
    const observer = new IntersectionObserver(
      ([entry]) => setOutside(!entry.isIntersecting),
      { root: viewport },
    );
    observer.observe(row);
    return () => observer.disconnect();
  }, [listRef, trackingKey, results, selectedId, relationshipMode, expandedSessionIds]);

  return { outside, treeRowMissing, pendingFocus };
}

function useAppSearchDisclosure(
  setSearchQuery: (q: string) => void,
) {
  const [searchOpen, setSearchOpen] = useState(false);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const searchToggleRef = useRef<HTMLButtonElement>(null);
  const focusOnOpenRef = useRef(false);

  useEffect(() => {
    if (searchOpen && focusOnOpenRef.current) {
      focusOnOpenRef.current = false;
      searchInputRef.current?.focus();
    }
  }, [searchOpen]);

  const toggleSearch = useCallback(() => {
    if (searchOpen) {
      setSearchQuery('');
      setSearchOpen(false);
      requestAnimationFrame(() => {
        searchToggleRef.current?.focus({ preventScroll: true });
      });
    } else {
      focusOnOpenRef.current = true;
      setSearchOpen(true);
    }
  }, [searchOpen, setSearchQuery]);

  const closeSearch = useCallback(() => {
    setSearchQuery('');
    setSearchOpen(false);
    requestAnimationFrame(() => {
      searchToggleRef.current?.focus({ preventScroll: true });
    });
  }, [setSearchQuery]);

  return { searchOpen, searchInputRef, searchToggleRef, toggleSearch, closeSearch };
}

function buildAppChips({
  effectiveFilters,
  agentOptions,
  projectScope,
  projectScopeOptions,
  relationshipMode,
  onRemoveFacetChip,
  onDisableRelationships,
}: {
  effectiveFilters: SessionMultiSelectFilters;
  agentOptions: readonly { value: string; label: string }[];
  projectScope: SessionProjectScope;
  projectScopeOptions: readonly { value: string; label: string }[];
  relationshipMode: boolean;
  onRemoveFacetChip: (chip: ActiveFilterChipDescriptor) => void;
  onDisableRelationships: () => void;
}): AppSessionChipItem[] {
  const rawChips = buildActiveFilterChips(effectiveFilters, agentOptions);
  const items: AppSessionChipItem[] = [];
  if (projectScope !== 'all') {
    const scopeLabel =
      projectScopeOptions.find((opt) => opt.value === projectScope)?.label ??
      projectScope;
    items.push({
      key: `project-scope:${projectScope}`,
      label: scopeLabel,
      ariaLabel: `Clear ${scopeLabel} filter`,
      onRemove: () =>
        onRemoveFacetChip({
          key: `project-scope:${projectScope}`,
          dimension: 'agent',
          value: projectScope,
          label: scopeLabel,
        }),
    });
  }
  for (const chip of rawChips) {
    items.push({
      key: chip.key,
      label: chip.label,
      ariaLabel: `Clear ${chip.label} filter`,
      onRemove: () => onRemoveFacetChip(chip),
    });
  }
  if (relationshipMode) {
    items.push({
      key: 'relationships',
      label: 'Relationships',
      ariaLabel: 'Turn off session relationships',
      onRemove: onDisableRelationships,
    });
  }
  return items;
}

function useAppGroupCollapseState(view: WebSessionView, filtering: boolean) {
  const [closedGroups, setClosedGroups] = useState<Set<string>>(() => new Set());
  const isGroupClosed = useCallback(
    (key: string) => !filtering && closedGroups.has(`${view}:${key}`),
    [closedGroups, filtering, view],
  );
  const toggleGroup = useCallback(
    (key: string) => {
      const storageKey = `${view}:${key}`;
      setClosedGroups((previous) => {
        const next = new Set(previous);
        if (next.has(storageKey)) {
          next.delete(storageKey);
        } else {
          next.add(storageKey);
        }
        return next;
      });
    },
    [view],
  );
  return { isGroupClosed, toggleGroup, closedKey: [...closedGroups].sort().join(',') };
}

function focusAttentionRow(
  surfaceRoot: HTMLElement | null,
  selectedId: string,
  setAttentionCollapsed: (collapsed: boolean) => void,
) {
  setAttentionCollapsed(false);
  requestAnimationFrame(() => {
    const target = surfaceRoot?.querySelector<HTMLButtonElement>(
      `[data-attention-session-id="${CSS.escape(selectedId)}"]`,
    );
    target?.scrollIntoView({ block: 'nearest' });
    target?.focus({ preventScroll: true });
  });
}

function useAppSessionsFiltering(props: AppSessionsSurfaceInput) {
  const projectShell = props.projectShell ?? emptyProjectShell();
  const serverScope = props.serverScope ?? 'fixture';
  const allSessions = props.sessions ?? props.filteredSessions;
  const attention = useSessionAttention();
  const serverConnected =
    props.connectionStatus === 'connected' && !attention.streamStale;

  const navigation = useMemo(
    () =>
      webSessionNavigation({
        sessions: allSessions,
        agents: props.agents,
        projects: projectShell.projects,
        projectLoading: projectShell.loading,
        staleAgentIds: props.staleAgents,
      }),
    [allSessions, props.agents, projectShell.projects, projectShell.loading, props.staleAgents],
  );

  const filterState = useAppFilterState({
    serverScope,
    statusFilter: props.statusFilter,
    setStatusFilter: props.setStatusFilter,
    setSearchQuery: props.setSearchQuery,
  });

  const attentionQueue = useMemo(
    () =>
      buildNeedsAttentionQueue({
        sessions: allSessions,
        agents: props.agents,
        projects: projectShell.projects,
        staleAgentIds: props.staleAgents,
        serverConnected,
        projectScope: filterState.projectScope,
        openAttentionBySession: attention.openAttentionBySession,
        executionBySession: attention.executionBySession,
        acknowledgedRefs: attention.acknowledgedRefs,
      }),
    [allSessions, props.agents, projectShell.projects, props.staleAgents, serverConnected, filterState.projectScope, attention],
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

  const { matching: filteredOrdinary, totalOrdinaryInScope } = useMemo(
    () =>
      filterOrdinarySessions({
        sessions: allSessions,
        agents: props.agents,
        projects: projectShell.projects,
        staleAgentIds: props.staleAgents,
        serverConnected,
        projectScope: filterState.projectScope,
        searchQuery: props.searchQuery,
        filters: filterState.effectiveFilters,
        openAttentionBySession: attention.openAttentionBySession,
        executionBySession: attention.executionBySession,
        deduplicateAttention: attention.attentionSectionActive,
      }),
    [allSessions, props.agents, projectShell.projects, props.staleAgents, serverConnected, filterState.projectScope, props.searchQuery, filterState.effectiveFilters, attention],
  );

  const projectScopeOptions = useMemo(
    () => [{ value: 'all', label: 'All projects' }, ...navigation.projectOptions],
    [navigation.projectOptions],
  );

  return {
    projectShell,
    serverScope,
    allSessions,
    attention,
    navigation,
    filterState,
    attentionQueue,
    projectCounts,
    filteredOrdinary,
    totalOrdinaryInScope,
    projectScopeOptions,
  };
}

function useAppCurrentSession({
  surfaceRootRef,
  listRef,
  selectedId,
  view,
  relationshipMode,
  closedKey,
  results,
  allSessions,
  attentionQueue,
  attentionSectionActive,
  attentionCollapsed,
  setAttentionCollapsed,
  selectedGroup,
  isGroupClosed,
  toggleGroup,
  relations,
  clearAllConditions,
}: {
  surfaceRootRef: RefObject<HTMLDivElement | null>;
  listRef: RefObject<HTMLDivElement | null>;
  selectedId: string | null;
  view: WebSessionView;
  relationshipMode: boolean;
  closedKey: string;
  results: Session[];
  allSessions: readonly Session[];
  attentionQueue: readonly { session: Session }[];
  attentionSectionActive: boolean;
  attentionCollapsed: boolean;
  setAttentionCollapsed: (collapsed: boolean) => void;
  selectedGroup: WebSessionGroup | undefined;
  isGroupClosed: (key: string) => boolean;
  toggleGroup: (key: string) => void;
  relations: ReturnType<typeof useSessionListViewState>;
  clearAllConditions: () => void;
}) {
  const active = allSessions.find((s) => s.session_id === selectedId);
  const activeMetadata = useSessionMetadata(selectedId);
  const activeTitle = active
    ? metadataDisplayTitle(activeMetadata.metadata, active.session_name)
    : null;
  const tracking = useCurrentSessionTracking({
    listRef,
    trackingKey: `${view}:${relationshipMode}:${closedKey}`,
    results,
    selectedId,
    relationshipMode,
    expandedSessionIds: relations.expandedSessionIds,
  });
  const selectedInAttention = attentionQueue.some(
    (item) => item.session.session_id === selectedId,
  );
  const visibleInAttention =
    attentionSectionActive && selectedInAttention && !attentionCollapsed;
  const selectedInResults = results.some((s) => s.session_id === selectedId);
  const groupHidden = Boolean(selectedGroup && isGroupClosed(selectedGroup.key));
  const showCurrentHint = Boolean(
    activeTitle &&
      !visibleInAttention &&
      (!selectedInResults || groupHidden || tracking.outside || tracking.treeRowMissing),
  );
  const locateCurrent = () => {
    if (selectedId && selectedInAttention && attentionSectionActive) {
      focusAttentionRow(surfaceRootRef.current, selectedId, setAttentionCollapsed);
      return;
    }
    tracking.pendingFocus.current = true;
    if (!selectedInResults) {
      clearAllConditions();
    }
    if (selectedGroup && isGroupClosed(selectedGroup.key)) {
      toggleGroup(selectedGroup.key);
    }
    if (tracking.treeRowMissing && selectedId) {
      const ancestors = collectExactAncestorIds(allSessions, selectedId);
      if (ancestors.length > 0) {
        relations.expandSessionIds(ancestors);
      } else {
        relations.setView('flat');
      }
    }
    const row = listRef.current?.querySelector<HTMLButtonElement>('button[aria-current="true"]');
    if (row) {
      row.scrollIntoView?.({ block: 'nearest' });
      row.focus({ preventScroll: true });
      tracking.pendingFocus.current = false;
    }
  };
  return {
    activeAgentId: active?.agent_id ?? null,
    activeTitle,
    showCurrentHint,
    locateCurrent,
  };
}

export function useAppSessionsModel(
  props: AppSessionsSurfaceInput,
  surfaceRootRef: RefObject<HTMLDivElement | null>,
  listRef: RefObject<HTMLDivElement | null>,
) {
  const [view, setView] = useState<WebSessionView>('flat');
  const [sortKey, setSortKey] = useState<AppSessionSortKey>('recent');
  const [filtersOpen, setFiltersOpen] = useState(false);
  const [attentionCollapsed, setAttentionCollapsed] = useState(false);
  const filterTriggerRef = useRef<HTMLButtonElement>(null);

  const relations = useSessionListViewState();
  const data = useAppSessionsFiltering(props);
  const sections = useSidebarSections(data.serverScope);
  const search = useAppSearchDisclosure(props.setSearchQuery);

  const sortOption =
    APP_SESSION_SORT_OPTIONS.find((opt) => opt.value === sortKey) ??
    APP_SESSION_SORT_OPTIONS[0];
  const results = useMemo(
    () =>
      props.sessions
        ? sortSessions(data.filteredOrdinary, sortOption.field, sortOption.direction)
        : data.filteredOrdinary,
    [props.sessions, data.filteredOrdinary, sortOption],
  );
  const hasFacetFilters =
    hasActiveSessionFilters(data.filterState.effectiveFilters) ||
    data.filterState.projectScope !== 'all';
  const activeFilterCount =
    countActiveSessionFilters(data.filterState.effectiveFilters) +
    (data.filterState.projectScope !== 'all' ? 1 : 0);
  const relationshipMode = view === 'flat' && relations.relationshipMode;
  const filtering =
    Boolean(props.searchQuery.trim()) || hasFacetFilters || props.isSearchActive;
  const grouping = useAppGroupCollapseState(view, filtering);
  const historyBuckets = useMemo(() => bucketSessions(results, Date.now()), [results]);
  const groupedRows = useMemo<WebSessionGroup[]>(
    () => (view === 'flat' ? [] : data.navigation.groups(results, view)),
    [view, data.navigation, results],
  );
  const selectedGroup = groupedRows.find((group) =>
    group.sessions.some((s) => s.session_id === props.selectedId),
  );
  const chips = useMemo(
    () =>
      buildAppChips({
        effectiveFilters: data.filterState.effectiveFilters,
        agentOptions: data.navigation.agentOptions,
        projectScope: data.filterState.projectScope,
        projectScopeOptions: data.projectScopeOptions,
        relationshipMode,
        onRemoveFacetChip: data.filterState.handleRemoveFacetChip,
        onDisableRelationships: () => relations.setView('flat'),
      }),
    [data.filterState, data.navigation.agentOptions, data.projectScopeOptions, relationshipMode, relations],
  );
  const current = useAppCurrentSession({
    surfaceRootRef, listRef, selectedId: props.selectedId, view, relationshipMode,
    closedKey: grouping.closedKey, results, allSessions: data.allSessions,
    attentionQueue: data.attentionQueue, attentionSectionActive: data.attention.attentionSectionActive,
    attentionCollapsed, setAttentionCollapsed, selectedGroup,
    isGroupClosed: grouping.isGroupClosed, toggleGroup: grouping.toggleGroup,
    relations, clearAllConditions: data.filterState.handleClearAllConditions,
  });
  const handleClearSheetFilters = () => {
    data.filterState.handleClearFilters();
    relations.setView('flat');
  };
  const effectiveTotalCount = data.attention.attentionSectionActive
    ? data.totalOrdinaryInScope
    : props.totalSessionCount;

  return {
    view, setView, sortKey, setSortKey, filtersOpen, setFiltersOpen, filterTriggerRef,
    attentionCollapsed, setAttentionCollapsed, relations, sections, search, data, results,
    hasFacetFilters, activeFilterCount, relationshipMode, filtering, grouping,
    historyBuckets, groupedRows, ...current, chips, handleClearSheetFilters, effectiveTotalCount,
  };
}
