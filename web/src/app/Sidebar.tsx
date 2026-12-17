import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from 'react';
import { ChevronRight, FolderKanban, List, Server } from 'lucide-react';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { SessionList, type SessionGroup } from '@/product/session/patterns/SessionList';
import { useSessionListViewState } from '@/product/session/hooks/useSessionListViewState';
import { useSessionMetadata } from '@/product/session/hooks/useSessionMetadata';
import { metadataDisplayTitle } from '@/product/session/model/sessionMetadata';
import { bucketSessions } from '@/product/session/model/sessionHistory';
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { SidebarAgentsEntry } from '@/app/patterns/SidebarAgentsEntry';
import { SidebarServerStatus } from '@/app/patterns/SidebarServerStatus';
import { SidebarTopActions } from '@/app/patterns/SidebarTopActions';
import { SessionListHeader } from '@/app/patterns/SessionListHeader';
import { ProjectNavSection } from '@/app/patterns/ProjectsSection';
import { useSidebarSections } from '@/app/useSidebarSections';
import { emptyProjectShell, type ProjectShellProps } from '@/product/project/types';
import { sortSessions } from '@/product/session/model/sortSessions';
import type { SortDirection, SortField, StatusFilter } from '@/product/session/types';
import { agentStatusLabels, emptyWebSessionFilters, webSessionNavigation, webSessionViews, type WebSessionGroup, type WebSessionView } from '@/app/webSessionNavigation';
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
  onConfigure: (session: Session) => void;
  onKill: (session: Session) => void;
  onViewDetails?: (session: Session) => void;
  onEditDetails?: (session: Session) => void;
  onAssociateProject?: (session: Session) => void;
  /** Projects are a first-class sibling destination, not a Session parent (#3025). */
  projectShell?: ProjectShellProps;
  /** The canonical search input, focused when the rail's Search shortcut expands. */
  searchInputRef?: RefObject<HTMLInputElement | null>;
  searchDisclosure?: { open: boolean; onOpenChange: (open: boolean) => void };
  /** Focus target after the rail expands the column (#3075). */
  collapseButtonRef?: RefObject<HTMLButtonElement | null>;
}

const sortOptions = [
  { value: 'recent', label: 'Last active ↓', field: 'activity', direction: 'desc' },
  { value: 'oldest', label: 'Last active ↑', field: 'activity', direction: 'asc' },
  { value: 'name', label: 'Name A–Z', field: 'name', direction: 'asc' },
  { value: 'reverse', label: 'Name Z–A', field: 'name', direction: 'desc' },
] satisfies { value: string; label: string; field: SortField; direction: SortDirection }[];

function WebSearchMiss({ query, hasFilters, onClear }: { query: string; hasFilters: boolean; onClear: () => void }) {
  const searching = query.trim().length > 0;
  return (
    <div
      data-testid="session-search-miss"
      className="flex flex-col items-center gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-4)] text-center text-muted-foreground"
    >
      <p className={chromeSansRole('secondary')}>
        {searching ? `No sessions match “${query}”` : 'No sessions match these filters.'}
      </p>
      <Button type="button" variant="ghost" onClick={onClear}
        data-testid={searching ? 'session-search-clear' : 'session-filter-clear'}
        className={chromeSansRole('body')}
      >
        {searching && hasFilters ? 'Clear search and filters' : searching ? 'Clear search' : 'Clear filters'}
      </Button>
    </div>
  );
}

function useCurrentSessionRow({
  containerRef, visibleRows, results, selectedId, relationshipMode, expandedSessionIds,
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
    const row = container?.querySelector<HTMLElement>('[data-selected="true"]') ?? null;
    const viewport = row?.closest('[data-slot="scroll-area-viewport"]');
    if (pendingFocus.current && row) {
      pendingFocus.current = false;
      row.scrollIntoView({ block: 'nearest' });
      row.querySelector<HTMLButtonElement>('button[aria-current="true"]')?.focus({ preventScroll: true });
    }
    if (!row || !viewport || typeof IntersectionObserver === 'undefined') {return;}
    const observer = new IntersectionObserver(([entry]) => setOutside(!entry.isIntersecting), { root: viewport });
    observer.observe(row);
    return () => observer.disconnect();
  }, [containerRef, visibleRows, results, selectedId, relationshipMode, expandedSessionIds]);

  return { outside, pendingFocus };
}

function sidebarGroups({
  groupedRows, history, view, relationshipMode, filtering, isGroupClosed, toggleGroup,
}: {
  groupedRows: WebSessionGroup[];
  history: ReturnType<typeof bucketSessions>;
  view: WebSessionView;
  relationshipMode: boolean;
  filtering: boolean;
  isGroupClosed: (key: string) => boolean;
  toggleGroup: (key: string) => void;
}): SessionGroup[] | undefined {
  return relationshipMode ? undefined : view !== 'flat'
    ? groupedRows.map((group) => {
        const isOpen = !isGroupClosed(group.key);
        return {
          key: group.key,
          header: (
            <button type="button" data-testid="sidebar-session-group" data-group-key={group.key}
              aria-expanded={isOpen} disabled={filtering}
              onClick={() => toggleGroup(group.key)}
              className={cn('flex min-h-[length:var(--nession-control-sm)] min-w-0 items-center gap-[var(--nession-shell-space-1)] px-[var(--nession-shell-space-2)] text-left text-muted-foreground', chromeSansRole('secondary'))}
            >
              <ChevronRight aria-hidden className={cn('size-[length:var(--nession-icon-sm)] shrink-0', isOpen && 'rotate-90')} />
              <span className="min-w-0 flex-1 truncate" title={group.name}>
                {group.name}{group.status && <span className={cn('block', chromeSansRole('metadata'))}>{group.status}</span>}
              </span>
              <span className="tabular-nums">{group.sessions.length}</span>
            </button>
          ),
          sessions: isOpen ? group.sessions : [],
        };
      })
    : history.length <= 1 ? undefined : history.map((bucket) => ({
        key: bucket.key,
        header: <h2 data-testid="session-group-label" className={cn('px-[var(--nession-shell-space-2)] pt-[var(--nession-shell-space-2)] pb-[var(--nession-shell-space-1)] text-muted-foreground', chromeSansRole('secondary'))}>{bucket.label}</h2>,
        sessions: bucket.sessions,
      }));
}

function sidebarFilterFields(navigation: ReturnType<typeof webSessionNavigation>) {
  return [
    { key: 'project', label: 'Project', options: [{ value: '', label: 'All projects' }, ...navigation.projectOptions] },
    { key: 'agent', label: 'Agent', options: [{ value: '', label: 'All agents' }, ...navigation.agentOptions] },
    { key: 'status', label: 'Agent status', options: [
      { value: '', label: 'All statuses' },
      ...Object.entries(agentStatusLabels).map(([value, label]) => ({ value, label })),
    ] },
  ] as const;

}

const viewIcons = { flat: List, project: FolderKanban, agent: Server };

function SidebarViewActions({
  count, total, filtering, view, setView,
}: {
  count: number; total: number; filtering: boolean; view: WebSessionView; setView: (view: WebSessionView) => void;
}) {
  const Icon = viewIcons[view];
  const label = webSessionViews.find((option) => option.value === view)?.label;
  return (
    <>
      <output data-testid="sidebar-session-count" className={filtering
        ? cn('tabular-nums text-muted-foreground', chromeSansRole('caption'))
        : 'sr-only'}>
        {filtering ? `${count} of ${total}` : count}
      </output>
      <DropdownMenu>
        <DropdownMenuTrigger render={(
          <Button type="button" size="icon-sm" variant="ghost" aria-label="Session view"
            aria-description={label} title={`Session view · ${label}`} data-view={view}
            className="text-muted-foreground hover:text-foreground max-lg:size-[length:var(--nession-projects-actions-touch-size)]"
          />
        )}>
          <Icon className="size-[length:var(--nession-icon-sm)]" aria-hidden />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-max whitespace-nowrap">
          <DropdownMenuRadioGroup value={view} onValueChange={(value) => {
            const next = webSessionViews.find((option) => option.value === value);
            if (next) {setView(next.value);}
          }}>
            {webSessionViews.map(({ value, label }) => {
              const ViewIcon = viewIcons[value];
              return <DropdownMenuRadioItem key={value} value={value} closeOnClick><ViewIcon aria-hidden />{label}</DropdownMenuRadioItem>;
            })}
          </DropdownMenuRadioGroup>
        </DropdownMenuContent>
      </DropdownMenu>
    </>
  );
}

function CurrentSessionHint({ title, onLocate }: { title: string; onLocate: () => void }) {
  return (
          <button type="button" data-testid="sidebar-current-session" onClick={onLocate}
            className={cn('mx-[var(--nession-shell-space-2)] shrink-0 rounded-[var(--nession-radius-control)] bg-muted px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-left', chromeSansRole('secondary'))}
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
    if (searchOpen) {setSearchQuery('');}
    else {focusSearchOnOpen.current = true;}
    setSearchOpen(!searchOpen);
  }
  return { searchRef, searchOpen, toggleSearch };
}

export function Sidebar(props: SidebarProps) {
  const {
    className, agents, filteredSessions, sessions = filteredSessions, serverScope = 'fixture',
    totalSessionCount, staleAgents, selectedId, clientSessionId, loadingSessions,
    searchQuery, setSearchQuery, connectionStatus, collapsible = true, collapsed,
    onCollapsedChange, onCloseDrawer, onCreate, onRefresh, onRefreshAgents,
    refreshingSessions, refreshingAgents, onSelect, onConfigure, onKill, onViewDetails,
    onEditDetails, onAssociateProject, projectShell = emptyProjectShell(), searchInputRef, searchDisclosure, collapseButtonRef,
  } = props;
  const sections = useSidebarSections(serverScope);
  const [view, setView] = useState<WebSessionView>('flat');
  const [filters, setFilters] = useState(emptyWebSessionFilters);
  const [sort, setSort] = useState('recent');
  const [closedGroups, setClosedGroups] = useState<Set<string>>(() => new Set());
  const relations = useSessionListViewState();
  const navigation = useMemo(
    () => webSessionNavigation({ sessions, agents, projects: projectShell.projects, projectLoading: projectShell.loading, staleAgentIds: staleAgents }),
    [sessions, agents, projectShell.projects, projectShell.loading, staleAgents],
  );
  const sortOption = sortOptions.find((option) => option.value === sort) ?? sortOptions[0];
  const results = useMemo(
    () => sortSessions(navigation.filter(searchQuery, filters), sortOption.field, sortOption.direction),
    [navigation, searchQuery, filters, sortOption],
  );
  const hasFilters = Object.values(filters).some(Boolean);
  const filtering = Boolean(searchQuery.trim()) || hasFilters;
  const relationshipMode = view === 'flat' && relations.relationshipMode;
  const history = useMemo(() => bucketSessions(results, Date.now()), [results]);
  const active = sessions.find((session) => session.session_id === selectedId);
  const metadata = useSessionMetadata(selectedId);
  const activeTitle = active ? metadataDisplayTitle(metadata.metadata, active.session_name) : null;
  const listRef = useRef<HTMLDivElement>(null);
  const { searchRef, searchOpen, toggleSearch } = useSidebarSearch(searchInputRef, searchDisclosure, setSearchQuery);
  const onlineCount = agents.filter((agent) => agent.status === 'online').length;
  const groupedRows = useMemo(() => view === 'flat' ? [] : navigation.groups(results, view), [view, navigation, results]);
  const selectedGroup = groupedRows.find((group) => group.sessions.some((session) => session.session_id === selectedId));
  const isGroupClosed = useCallback((key: string) => !filtering && closedGroups.has(`${view}:${key}`), [filtering, closedGroups, view]);

  const toggleGroup = useCallback((key: string) => {
    const groupKey = `${view}:${key}`;
    setClosedGroups((previous) => {
      const next = new Set(previous);
      if (next.has(groupKey)) {next.delete(groupKey);}
      else {next.add(groupKey);}
      return next;
    });
  }, [view]);

  const groups = useMemo(() => sidebarGroups({
    groupedRows, history, view, relationshipMode, filtering, isGroupClosed, toggleGroup,
  }), [groupedRows, history, view, relationshipMode, filtering, isGroupClosed, toggleGroup]);
  const { outside, pendingFocus } = useCurrentSessionRow({ containerRef: listRef, visibleRows: groups, results, selectedId, relationshipMode, expandedSessionIds: relations.expandedSessionIds });
  const selectedInResults = results.some((session) => session.session_id === selectedId);
  const [treeRowMissing, setTreeRowMissing] = useState(false);
  useEffect(() => {
    setTreeRowMissing(relationshipMode && !listRef.current?.querySelector('[data-selected="true"]'));
  }, [relationshipMode, results, selectedId, relations.expandedSessionIds]);
  const showCurrent = activeTitle && (
    !selectedInResults || (selectedGroup && isGroupClosed(selectedGroup.key)) || outside || treeRowMissing
  );

  function clearConditions() {
    setSearchQuery('');
    setFilters(emptyWebSessionFilters);
  }

  function locateCurrent() {
    pendingFocus.current = true;
    if (!selectedInResults) {clearConditions();}
    if (selectedGroup && isGroupClosed(selectedGroup.key)) {toggleGroup(selectedGroup.key);}
    if (treeRowMissing) {relations.setView('flat');}
    const row = listRef.current?.querySelector<HTMLButtonElement>('button[aria-current="true"]');
    if (row) {
      row.scrollIntoView({ block: 'nearest' });
      row.focus({ preventScroll: true });
      pendingFocus.current = false;
    }
  }


  return (
    <aside data-testid="sidebar" data-collapsed={collapsed ? 'true' : undefined} aria-label="Session navigation"
      className={cn('bg-sidebar flex h-full w-full shrink-0 flex-col overflow-hidden', className)}
    >
      <SidebarTopActions
        collapsible={collapsible} onCollapse={() => onCollapsedChange?.(true)} onCloseDrawer={onCloseDrawer}
        onCreate={onCreate} createDisabled={onlineCount === 0} collapseButtonRef={collapseButtonRef}
        searchOpen={searchOpen} onToggleSearch={toggleSearch}
      />
      <SessionListHeader
        searchOpen={searchOpen}
        viewActions={<SidebarViewActions count={results.length} total={totalSessionCount} filtering={filtering} view={view} setView={setView} />}
        searchQuery={searchQuery} setSearchQuery={setSearchQuery} searchInputRef={searchRef}
        onRefresh={onRefresh} loadingSessions={refreshingSessions ?? loadingSessions}
        filters={sidebarFilterFields(navigation).map(({ key, label, options }) => ({
          label, value: filters[key], options: [...options],
          onChange: (value) => setFilters((previous) => ({ ...previous, [key]: value })),
        }))}
        sort={{ label: 'Sort by', value: sort, options: sortOptions, onChange: setSort }}
        relationshipControl={view === 'flat' && (
          <label className={cn('flex items-center gap-[var(--nession-shell-space-1)] text-muted-foreground', chromeSansRole('metadata'))}>
            <Checkbox checked={relations.relationshipMode} onCheckedChange={(checked) => relations.setView(checked ? 'relationship' : 'flat')} />
            Show session relationships
          </label>
        )}
      />
      <div ref={listRef} className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {showCurrent && <CurrentSessionHint title={activeTitle} onLocate={locateCurrent} />}
        <SessionList
          sessions={results} agents={agents} staleAgentIds={staleAgents} selectedId={selectedId}
          clientSessionId={clientSessionId} loading={loadingSessions} isSearchActive={filtering}
          groups={groups} compactRows showRowRecency={view !== 'flat' || history.length <= 1}
          relationshipMode={relationshipMode} expandedSessionIds={relations.expandedSessionIds}
          onToggleSessionExpanded={relations.toggleSessionExpanded}
          onSelect={onSelect} onConfigure={onConfigure} onKill={onKill}
          onViewDetails={onViewDetails} onEditDetails={onEditDetails} onAssociateProject={onAssociateProject}
          searchMissState={<WebSearchMiss query={searchQuery} hasFilters={hasFilters} onClear={clearConditions} />}
        />
      </div>
      <ProjectNavSection shell={projectShell} disclosure={{ open: sections.projects, onToggle: () => sections.toggle('projects') }} />
      <SidebarAgentsEntry agents={agents} activeAgentId={active?.agent_id ?? null} onlineCount={onlineCount}
        onRefresh={onRefreshAgents} refreshing={refreshingAgents} open={sections.agents} onToggle={() => sections.toggle('agents')} />
      <SidebarServerStatus connectionStatus={connectionStatus} />
    </aside>
  );
}
