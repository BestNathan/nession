import { AlertTriangle, Plus, RefreshCw } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Badge } from '@/components/ui/badge';
import { WorkspaceBoundedScrollport } from '@/components/ui/workspace-scrollport';
import { cn } from '@/shared/lib/utils';
import type {
  McpAdapterInfo,
  McpAdapterPartialError,
  McpConfigError,
  McpGroup,
} from '../../McpConfigPlugin';
import type { McpSourceFilter } from '../../state/aiResourcesAtom';
import { MCP_ADAPTER_IDS, mcpAdapterLabel, mcpTransportLabel } from '../../mcpConfigModel';
import {
  AI_GAP_1,
  AI_GAP_2,
  AI_ICON_SM,
  AI_PAD_PANEL,
  AI_PAD_ROW,
  AI_RADIUS_SURFACE,
  AI_TEXT_CAPTION,
  AI_TEXT_MONO_META,
  AI_TEXT_PRIMARY,
  AI_TEXT_SECONDARY,
} from '../aiStyles';

function McpListStateMessage({
  hasSession,
  online,
  error,
  loading,
  groups,
  selectedId,
  onSelect,
}: {
  hasSession: boolean;
  online: boolean;
  error: McpConfigError | null;
  loading: boolean;
  groups: readonly McpGroup[];
  selectedId: string | null;
  onSelect: (instanceId: string) => void;
}) {
  if (!hasSession) {
    return (
      <p
        data-testid="ai-mcp-no-session"
        className={cn('py-[length:var(--nession-shell-space-5)] text-center text-muted-foreground', AI_TEXT_SECONDARY)}
      >
        No current Session. Select a Session to manage its Agent&apos;s user-level MCP configs.
      </p>
    );
  }
  if (!online) {
    return (
      <p
        data-testid="ai-mcp-offline"
        className={cn('py-[length:var(--nession-shell-space-5)] text-center text-muted-foreground', AI_TEXT_SECONDARY)}
      >
        Owning Agent is offline. User-level MCP configs cannot be read right now.
      </p>
    );
  }
  if (error) {
    return (
      <p
        role="alert"
        data-testid="ai-mcp-error"
        className={cn('py-[length:var(--nession-shell-space-5)] text-center text-destructive', AI_TEXT_SECONDARY)}
      >
        {error.message}
      </p>
    );
  }
  if (loading && groups.length === 0) {
    return (
      <p className={cn('py-[length:var(--nession-shell-space-5)] text-center text-muted-foreground', AI_TEXT_SECONDARY)}>
        Loading MCP configs…
      </p>
    );
  }
  if (groups.length === 0) {
    return (
      <p
        data-testid="ai-mcp-empty"
        className={cn('py-[length:var(--nession-shell-space-5)] text-center text-muted-foreground', AI_TEXT_SECONDARY)}
      >
        No matching user-level MCP servers found.
      </p>
    );
  }
  return (
    <ul className={cn('flex flex-col', AI_GAP_1)} role="list" aria-label="MCP configuration list">
      {groups.map((group) => {
        const primary = group.instances[0];
        if (!primary) {
          return null;
        }
        const isSelected = group.instances.some((i) => i.instance_id === selectedId);
        return (
          <li key={group.group_id}>
            <button
              type="button"
              data-testid={`ai-mcp-row-${group.name}-${primary.adapter}`}
              aria-current={isSelected ? 'true' : undefined}
              onClick={() => onSelect(primary.instance_id)}
              className={cn(
                'flex w-full min-w-0 flex-col text-left transition-colors',
                AI_GAP_1,
                AI_PAD_ROW,
                AI_RADIUS_SURFACE,
                isSelected ? 'bg-accent text-accent-foreground' : 'hover:bg-muted/60',
              )}
            >
              <div className={cn('flex min-w-0 items-center justify-between', AI_GAP_2)}>
                <span className={cn('truncate', AI_TEXT_PRIMARY)}>{group.name}</span>
                <div className={cn('flex shrink-0 items-center', AI_GAP_1)}>
                  {group.name_conflict ? (
                    <Badge variant="destructive" data-testid="ai-mcp-conflict-badge">
                      Conflict
                    </Badge>
                  ) : null}
                  <Badge variant="secondary">{mcpTransportLabel(primary.transport)}</Badge>
                  {group.instances.map((inst) => (
                    <Badge key={inst.instance_id} variant="outline">
                      {inst.adapter === 'global' ? 'Global' : mcpAdapterLabel(inst.adapter)}
                    </Badge>
                  ))}
                </div>
              </div>
              {primary.endpoint_preview ? (
                <span className={cn('truncate text-muted-foreground', AI_TEXT_MONO_META)}>
                  {primary.endpoint_preview}
                </span>
              ) : null}
              <span className={cn('truncate text-muted-foreground', AI_TEXT_MONO_META)}>
                {primary.config_path}
              </span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}

function McpListToolbar({
  adapters,
  sourceFilter,
  searchQuery,
  loading,
  online,
  hasSession,
  onSourceFilterChange,
  onSearchChange,
  onRefresh,
  onAdd,
}: {
  adapters: readonly McpAdapterInfo[];
  sourceFilter: McpSourceFilter;
  searchQuery: string;
  loading: boolean;
  online: boolean;
  hasSession: boolean;
  onSourceFilterChange: (filter: McpSourceFilter) => void;
  onSearchChange: (value: string) => void;
  onRefresh: () => void;
  onAdd: () => void;
}) {
  return (
    <div className={cn('flex min-w-0 flex-col', AI_GAP_2, AI_PAD_PANEL)}>
      <div className={cn('flex min-w-0 items-center', AI_GAP_2)}>
        <Input
          data-testid="ai-mcp-search"
          value={searchQuery}
          onChange={(e) => onSearchChange(e.target.value)}
          placeholder="Search MCP servers"
          aria-label="Search MCP servers"
          className="min-w-0 flex-1"
        />
        <Button
          type="button"
          variant="outline"
          size="icon"
          aria-label="Refresh MCP configs"
          data-testid="ai-mcp-refresh"
          disabled={!hasSession || !online || loading}
          onClick={() => onRefresh()}
        >
          <RefreshCw className={AI_ICON_SM} aria-hidden="true" />
        </Button>
        <Button
          type="button"
          size="sm"
          data-testid="ai-mcp-add"
          disabled={!hasSession || !online}
          onClick={() => onAdd()}
        >
          <Plus className={AI_ICON_SM} aria-hidden="true" />
          Add
        </Button>
      </div>
      <div className={cn('flex flex-wrap', AI_GAP_1)} role="group" aria-label="Filter MCP servers by source">
        <Button
          type="button"
          size="sm"
          variant={sourceFilter === 'all' ? 'secondary' : 'ghost'}
          data-testid="ai-mcp-filter-all"
          onClick={() => onSourceFilterChange('all')}
        >
          All
        </Button>
        {MCP_ADAPTER_IDS.map((id) => {
          const info = adapters.find((a) => a.id === id);
          return (
            <Button
              key={id}
              type="button"
              size="sm"
              variant={sourceFilter === id ? 'secondary' : 'ghost'}
              data-testid={`ai-mcp-filter-${id}`}
              onClick={() => onSourceFilterChange(id)}
            >
              {id === 'global' ? 'Global' : mcpAdapterLabel(id)}
              {info && info.status !== 'available' ? ' !' : ''}
            </Button>
          );
        })}
      </div>
    </div>
  );
}

export function McpConfigMasterList({
  adapters,
  groups,
  partialErrors,
  error,
  selectedId,
  sourceFilter,
  searchQuery,
  loading,
  online,
  hasSession,
  onSourceFilterChange,
  onSearchChange,
  onSelect,
  onRefresh,
  onAdd,
  testId = 'ai-mcp-list',
}: {
  adapters: readonly McpAdapterInfo[];
  groups: readonly McpGroup[];
  partialErrors: readonly McpAdapterPartialError[];
  error: McpConfigError | null;
  selectedId: string | null;
  sourceFilter: McpSourceFilter;
  searchQuery: string;
  loading: boolean;
  online: boolean;
  hasSession: boolean;
  onSourceFilterChange: (filter: McpSourceFilter) => void;
  onSearchChange: (value: string) => void;
  onSelect: (instanceId: string) => void;
  onRefresh: () => void;
  onAdd: () => void;
  testId?: string;
}) {
  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="ai-mcp-panel">
      <McpListToolbar
        adapters={adapters}
        sourceFilter={sourceFilter}
        searchQuery={searchQuery}
        loading={loading}
        online={online}
        hasSession={hasSession}
        onSourceFilterChange={onSourceFilterChange}
        onSearchChange={onSearchChange}
        onRefresh={onRefresh}
        onAdd={onAdd}
      />
      <WorkspaceBoundedScrollport
        className={cn('flex flex-col', AI_GAP_2, 'px-[length:var(--nession-shell-space-3)] pb-[length:var(--nession-shell-space-3)]')}
        data-testid={testId}
      >
        {partialErrors.map((pe) => (
          <div
            key={`${pe.adapter}-${pe.kind}`}
            role="status"
            data-testid={`ai-mcp-partial-${pe.adapter}`}
            className={cn(
              'flex items-start bg-muted/60 text-muted-foreground',
              AI_GAP_2,
              AI_PAD_ROW,
              AI_RADIUS_SURFACE,
              AI_TEXT_CAPTION,
            )}
          >
            <AlertTriangle className={cn(AI_ICON_SM, 'text-amber-500')} aria-hidden="true" />
            <span className="min-w-0">
              {mcpAdapterLabel(pe.adapter)} unavailable: {pe.message}
            </span>
          </div>
        ))}
        <McpListStateMessage
          hasSession={hasSession}
          online={online}
          error={error}
          loading={loading}
          groups={groups}
          selectedId={selectedId}
          onSelect={onSelect}
        />
      </WorkspaceBoundedScrollport>
    </div>
  );
}
