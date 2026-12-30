import { useMemo, useRef, type ReactNode } from 'react';
import { ChevronRight, Crosshair, Plus, SearchX } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { NeedsAttentionSection } from '@/app/patterns/NeedsAttentionSection';
import { ProjectNavSection } from '@/app/patterns/ProjectsSection';
import { SidebarAgentsEntry } from '@/app/patterns/SidebarAgentsEntry';
import { SidebarFooter } from '@/app/SidebarFooter';
import { shellMotionClass, shellRowControlMinClass } from '@/app/shellStyles';
import type { WebSessionGroup, WebSessionView } from '@/app/webSessionNavigation';
import type { SessionBucket } from '@/product/session/model/sessionHistory';
import { SessionList, type SessionGroup } from '@/product/session/patterns/SessionList';
import type { ConnectionState } from '@/platform/socket';
import { cn } from '@/shared/lib/utils';
import { APP_START_SESSION_COPY } from './AppHome';
import { AppSessionsFilterSheet } from './AppSessionsFilterSheet';
import {
  AppSessionsActiveChips,
  AppSessionsHeader,
  AppSessionsSearchRow,
} from './AppSessionsHeader';
import {
  metadataAppClass,
  secondaryAppClass,
  titleAppClass,
} from './appTypography';
import { HostPullIndicator } from './HostPullIndicator';
import { useHostPullRefresh } from './useHostPullRefresh';
import {
  APP_SESSION_SORT_OPTIONS,
  useAppSessionsModel,
  type AppSessionsSurfaceInput,
} from './useAppSessionsModel';

export type AppSessionsSurfaceProps = AppSessionsSurfaceInput;

/**
 * The Session list host's 30% minimum-height floor (#1057, #4938).
 * App-scoped by construction: the token exists only under `[data-experience="app"]`.
 */
const sessionsListFloorAppClass =
  'min-h-[length:var(--nession-shell-sessions-list-min-height)]';

function buildAppSessionGroups({
  view,
  relationshipMode,
  groupedRows,
  historyBuckets,
  filtering,
  isGroupClosed,
  toggleGroup,
}: {
  view: WebSessionView;
  relationshipMode: boolean;
  groupedRows: readonly WebSessionGroup[];
  historyBuckets: readonly SessionBucket[];
  filtering: boolean;
  isGroupClosed: (key: string) => boolean;
  toggleGroup: (key: string) => void;
}): SessionGroup[] | undefined {
  if (relationshipMode) {
    return undefined;
  }
  if (view !== 'flat') {
    return groupedRows.map((group) => {
      const isOpen = !isGroupClosed(group.key);
      const isDegraded =
        group.status === 'Offline' || group.status === 'Degraded';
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
              shellRowControlMinClass,
              shellMotionClass,
              'flex w-full min-w-0 items-center gap-[var(--nession-shell-space-1)] rounded-[var(--nession-shell-session-row-radius)] px-[var(--nession-shell-space-2)] text-left text-muted-foreground hover:bg-muted hover:text-foreground',
              secondaryAppClass,
            )}
          >
            <ChevronRight
              aria-hidden
              className={cn(
                'size-[length:var(--nession-icon-sm)] shrink-0 transition-transform',
                isOpen && 'rotate-90',
              )}
            />
            <span className="min-w-0 flex-1">
              <span className="block truncate" title={group.name}>
                {group.name}
              </span>
              {group.status ? (
                <span
                  data-group-status={group.status.toLowerCase()}
                  className={cn(
                    'block',
                    metadataAppClass,
                    isDegraded && 'text-warning',
                  )}
                >
                  {group.status}
                </span>
              ) : null}
            </span>
            <span className="shrink-0 tabular-nums">{group.sessions.length}</span>
          </button>
        ),
        sessions: isOpen ? group.sessions : [],
      };
    });
  }
  if (historyBuckets.length <= 1) {
    return undefined;
  }
  return historyBuckets.map((bucket) => ({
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
  }));
}

function CurrentSessionLocator({
  title,
  onLocate,
}: {
  title: string;
  onLocate: () => void;
}) {
  return (
    <button
      type="button"
      data-testid="app-current-session-hint"
      onClick={() => onLocate()}
      className={cn(
        shellRowControlMinClass,
        shellMotionClass,
        'mx-[var(--nession-shell-space-2)] mb-[var(--nession-shell-space-1)] flex shrink-0 items-center justify-between gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border bg-muted px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-left',
      )}
    >
      <span className="min-w-0 flex-1">
        <span className={cn('block text-muted-foreground', metadataAppClass)}>
          Current session
        </span>
        <span className={cn('block wrap-anywhere text-foreground', secondaryAppClass)}>
          {title}
        </span>
      </span>
      <Crosshair
        className="size-[length:var(--nession-icon-sm)] shrink-0 text-muted-foreground"
        aria-hidden
      />
    </button>
  );
}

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
        <h2 className={titleAppClass}>{APP_START_SESSION_COPY.heading}</h2>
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
        {searching
          ? `No sessions match "${searchQuery}"`
          : 'No sessions match these filters'}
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
 * Healthy infrastructure is invisible; degraded infrastructure renders a
 * compact bottom strip with contextual retry (#1083 §8).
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
  if (connectionStatus === 'connected') {
    return null;
  }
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
      <Button
        type="button"
        variant="ghost"
        size="sm"
        aria-label="Refresh sessions"
        disabled={loading}
        onClick={() => onRefresh()}
        className="min-h-[length:var(--nession-control-md)]"
      >
        Retry
      </Button>
    </div>
  );
}

function SessionsPullRegion({
  connectionStatus,
  refreshing,
  onRefresh,
  currentHint,
  children,
}: {
  connectionStatus: ConnectionState;
  refreshing: boolean;
  onRefresh: () => void;
  currentHint: ReactNode;
  children: ReactNode;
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
      className={cn('flex flex-1 flex-col', sessionsListFloorAppClass)}
    >
      <HostPullIndicator distance={pull.distance} phase={pull.phase} />
      {currentHint}
      {children}
    </div>
  );
}

function AppSessionsFooterResources({
  props,
  vm,
  onlineCount,
}: {
  props: AppSessionsSurfaceProps;
  vm: ReturnType<typeof useAppSessionsModel>;
  onlineCount: number;
}) {
  return (
    <div
      data-testid="app-sessions-footer-resources"
      className="mt-[var(--nession-shell-space-1)] flex shrink-0 flex-col border-t pb-[var(--nession-shell-space-3)]"
    >
      <ProjectNavSection
        shell={vm.data.projectShell}
        variant="app"
        disclosure={{
          open: vm.sections.projects,
          onToggle: () => vm.sections.toggle('projects'),
          toggleId: 'app-projects-disclosure',
          actionsTestId: 'app-projects-actions',
          countTestId: 'app-projects-count',
          showSummary: true,
        }}
        attentionCounts={vm.data.projectCounts}
      />
      <SidebarAgentsEntry
        variant="app"
        agents={props.agents}
        activeAgentId={vm.activeAgentId}
        onlineCount={onlineCount}
        staleAgentIds={props.staleAgents}
        agentShell={props.agentShell}
        onRefresh={props.onRefreshAgents}
        refreshing={props.refreshingAgents ?? false}
        open={vm.sections.agents}
        onToggle={() => vm.sections.toggle('agents')}
        toggleId="app-agents-disclosure"
        actionsTestId="app-agents-actions"
        countTestId="app-agents-count"
        showSummary
      />
    </div>
  );
}

/**
 * The App Experience Sessions spatial layer (#5670).
 *
 * Single icon-first header (`Search`, `View`, `Filters`, `New Session`),
 * on-demand 16px search row, removable 44px active chips, Bottom Sheet filter
 * & sort panel, `Current session` locator, and symmetric collapsible `Projects`
 * and `Agents` sections inside the list scrollport footer.
 */
export function AppSessionsSurface(props: AppSessionsSurfaceProps) {
  const surfaceRootRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const onlineCount = props.agents.filter((a) => a.status === 'online').length;
  const vm = useAppSessionsModel(props, surfaceRootRef, listRef);

  const groups = useMemo(
    () =>
      buildAppSessionGroups({
        view: vm.view, relationshipMode: vm.relationshipMode,
        groupedRows: vm.groupedRows, historyBuckets: vm.historyBuckets,
        filtering: vm.filtering, isGroupClosed: vm.grouping.isGroupClosed,
        toggleGroup: vm.grouping.toggleGroup,
      }),
    [vm.view, vm.relationshipMode, vm.groupedRows, vm.historyBuckets, vm.filtering, vm.grouping.isGroupClosed, vm.grouping.toggleGroup],
  );
  const showRowRecency = !vm.relationshipMode && (vm.view !== 'flat' || vm.historyBuckets.length <= 1);
  const createDisabled = onlineCount === 0;

  return (
    <div ref={surfaceRootRef} data-testid="app-sessions-surface" className="bg-sidebar flex h-full min-h-0 w-full flex-col">
      <AppSessionsHeader
        matchingCount={vm.results.length} totalCount={vm.effectiveTotalCount} filtering={vm.filtering}
        searchOpen={vm.search.searchOpen} searchToggleRef={vm.search.searchToggleRef} onToggleSearch={vm.search.toggleSearch}
        view={vm.view} onViewChange={vm.setView}
        filtersOpen={vm.filtersOpen} filterTriggerRef={vm.filterTriggerRef}
        activeFilterCount={vm.activeFilterCount} relationshipMode={vm.relationshipMode}
        onOpenFilters={() => vm.setFiltersOpen(true)} createDisabled={createDisabled} onCreate={props.onCreate}
      />
      <AppSessionsSearchRow
        open={vm.search.searchOpen} searchQuery={props.searchQuery}
        setSearchQuery={props.setSearchQuery} inputRef={vm.search.searchInputRef} onClose={vm.search.closeSearch}
      />
      <AppSessionsActiveChips chips={vm.chips} />
      <NeedsAttentionSection
        visible={vm.data.attention.attentionSectionActive} items={vm.data.attentionQueue}
        selectedId={props.selectedId} collapsed={vm.attentionCollapsed}
        onToggleCollapsed={() => vm.setAttentionCollapsed((prev) => !prev)}
        stale={vm.data.attention.streamStale || props.connectionStatus !== 'connected'}
        experience="app" onSelect={props.onSelect} onSelectAttention={props.onSelectAttention}
      />
      <SessionsPullRegion
        connectionStatus={props.connectionStatus} refreshing={props.refreshingSessions ?? false}
        onRefresh={props.onRefresh}
        currentHint={vm.showCurrentHint && vm.activeTitle ? <CurrentSessionLocator title={vm.activeTitle} onLocate={vm.locateCurrent} /> : null}
      >
        <div ref={listRef} data-testid="app-sessions-list" className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <SessionList
            sessions={vm.results} agents={props.agents} staleAgentIds={props.staleAgents}
            selectedId={props.selectedId} clientSessionId={props.clientSessionId}
            loading={props.loadingSessions} isSearchActive={vm.filtering}
            serverConnected={props.connectionStatus === 'connected'}
            onSelect={props.onSelect} onConfigure={props.onConfigure} onKill={props.onKill}
            onViewDetails={props.onViewDetails} onEditDetails={props.onEditDetails}
            onAssociateProject={props.onAssociateProject}
            groups={groups} showRowRecency={showRowRecency}
            relationshipMode={vm.relationshipMode} expandedSessionIds={vm.relations.expandedSessionIds}
            onToggleSessionExpanded={vm.relations.toggleSessionExpanded}
            emptyState={<SessionsEmptyState createDisabled={createDisabled} onCreate={props.onCreate} />}
            searchMissState={<SessionsSearchMiss searchQuery={props.searchQuery} hasFilters={vm.hasFacetFilters} onClear={vm.data.filterState.handleClearAllConditions} />}
            footer={<AppSessionsFooterResources props={props} vm={vm} onlineCount={onlineCount} />}
          />
        </div>
      </SessionsPullRegion>
      <SessionsProblemStrip
        connectionStatus={props.connectionStatus} domain={props.domain}
        nodeCount={props.agents.length} onRefresh={props.onRefresh} loading={props.loadingSessions}
      />
      <AppSessionsFilterSheet
        open={vm.filtersOpen} onOpenChange={vm.setFiltersOpen} triggerRef={vm.filterTriggerRef}
        view={vm.view} projectScope={vm.data.filterState.projectScope}
        projectScopeOptions={vm.data.projectScopeOptions} onProjectScopeChange={vm.data.filterState.handleProjectScopeChange}
        filters={vm.data.filterState.effectiveFilters} onFiltersChange={vm.data.filterState.handleMultiFiltersChange}
        agentOptions={vm.data.navigation.agentOptions} sortKey={vm.sortKey} sortOptions={APP_SESSION_SORT_OPTIONS}
        onSortChange={vm.setSortKey} relationshipMode={vm.relationshipMode}
        onRelationshipModeChange={(enabled) => vm.relations.setView(enabled ? 'relationship' : 'flat')}
        matchingCount={vm.results.length} hasAnyActive={vm.activeFilterCount > 0 || vm.relationshipMode}
        onClearAll={vm.handleClearSheetFilters} onRefresh={props.onRefresh} refreshing={props.refreshingSessions ?? false}
      />
    </div>
  );
}
