import { AlertTriangle, Plus, RefreshCw } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Badge } from '@/components/ui/badge';
import { WorkspaceBoundedScrollport } from '@/components/ui/workspace-scrollport';
import { cn } from '@/shared/lib/utils';
import type {
  SkillAdapterInfo,
  SkillAdapterPartialError,
  SkillError,
  SkillGroup,
} from '../../SkillsPlugin';
import type { SkillSourceFilter } from '../../state/aiResourcesAtom';
import { SKILL_ADAPTER_IDS, skillAdapterLabel, skillShareModeLabel } from '../../skillsModel';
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

function SkillsListStateMessage({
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
  error: SkillError | null;
  loading: boolean;
  groups: readonly SkillGroup[];
  selectedId: string | null;
  onSelect: (instanceId: string) => void;
}) {
  if (!hasSession) {
    return (
      <p
        data-testid="ai-skills-no-session"
        className={cn('py-[length:var(--nession-shell-space-5)] text-center text-muted-foreground', AI_TEXT_SECONDARY)}
      >
        No current Session. Select a Session to manage its Agent&apos;s user-level Skills.
      </p>
    );
  }
  if (!online) {
    return (
      <p
        data-testid="ai-skills-offline"
        className={cn('py-[length:var(--nession-shell-space-5)] text-center text-muted-foreground', AI_TEXT_SECONDARY)}
      >
        Owning Agent is offline. User-level Skills cannot be read right now.
      </p>
    );
  }
  if (error) {
    return (
      <p
        role="alert"
        data-testid="ai-skills-error"
        className={cn('py-[length:var(--nession-shell-space-5)] text-center text-destructive', AI_TEXT_SECONDARY)}
      >
        {error.message}
      </p>
    );
  }
  if (loading && groups.length === 0) {
    return (
      <p className={cn('py-[length:var(--nession-shell-space-5)] text-center text-muted-foreground', AI_TEXT_SECONDARY)}>
        Loading Skills…
      </p>
    );
  }
  if (groups.length === 0) {
    return (
      <p
        data-testid="ai-skills-empty"
        className={cn('py-[length:var(--nession-shell-space-5)] text-center text-muted-foreground', AI_TEXT_SECONDARY)}
      >
        No matching user-level Skills found.
      </p>
    );
  }
  return (
    <ul className={cn('flex flex-col', AI_GAP_1)} role="list" aria-label="Skills list">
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
              data-testid={`ai-skill-row-${group.name}-${primary.adapter}`}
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
                    <Badge variant="destructive" data-testid="ai-skill-conflict-badge">
                      Conflict
                    </Badge>
                  ) : null}
                  {group.instances.map((inst) => (
                    <Badge key={inst.instance_id} variant="outline">
                      {skillAdapterLabel(inst.adapter)}
                      {inst.mode !== 'original' ? ` · ${skillShareModeLabel(inst.mode)}` : ''}
                    </Badge>
                  ))}
                </div>
              </div>
              {group.description ? (
                <span className={cn('line-clamp-1 text-muted-foreground', AI_TEXT_CAPTION)}>
                  {group.description}
                </span>
              ) : null}
              <span className={cn('truncate text-muted-foreground', AI_TEXT_MONO_META)}>
                {primary.directory_path}
              </span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}

function SkillsListToolbar({
  adapters,
  sourceFilter,
  searchQuery,
  loading,
  online,
  hasSession,
  onSourceFilterChange,
  onSearchChange,
  onRefresh,
  onInstall,
}: {
  adapters: readonly SkillAdapterInfo[];
  sourceFilter: SkillSourceFilter;
  searchQuery: string;
  loading: boolean;
  online: boolean;
  hasSession: boolean;
  onSourceFilterChange: (filter: SkillSourceFilter) => void;
  onSearchChange: (value: string) => void;
  onRefresh: () => void;
  onInstall: () => void;
}) {
  return (
    <div className={cn('flex min-w-0 flex-col', AI_GAP_2, AI_PAD_PANEL)}>
      <div className={cn('flex min-w-0 items-center', AI_GAP_2)}>
        <Input
          data-testid="ai-skills-search"
          value={searchQuery}
          onChange={(e) => onSearchChange(e.target.value)}
          placeholder="Search skills"
          aria-label="Search skills"
          className="min-w-0 flex-1"
        />
        <Button
          type="button"
          variant="outline"
          size="icon"
          aria-label="Refresh skills"
          data-testid="ai-skills-refresh"
          disabled={!hasSession || !online || loading}
          onClick={() => onRefresh()}
        >
          <RefreshCw className={AI_ICON_SM} aria-hidden="true" />
        </Button>
        <Button
          type="button"
          size="sm"
          data-testid="ai-skills-add"
          disabled={!hasSession || !online}
          onClick={() => onInstall()}
        >
          <Plus className={AI_ICON_SM} aria-hidden="true" />
          Install
        </Button>
      </div>
      <div className={cn('flex flex-wrap', AI_GAP_1)} role="group" aria-label="Filter skills by source">
        <Button
          type="button"
          size="sm"
          variant={sourceFilter === 'all' ? 'secondary' : 'ghost'}
          data-testid="ai-skills-filter-all"
          onClick={() => onSourceFilterChange('all')}
        >
          All
        </Button>
        {SKILL_ADAPTER_IDS.map((id) => {
          const info = adapters.find((a) => a.id === id);
          return (
            <Button
              key={id}
              type="button"
              size="sm"
              variant={sourceFilter === id ? 'secondary' : 'ghost'}
              data-testid={`ai-skills-filter-${id}`}
              onClick={() => onSourceFilterChange(id)}
            >
              {skillAdapterLabel(id)}
              {info && info.status !== 'available' ? ' !' : ''}
            </Button>
          );
        })}
      </div>
    </div>
  );
}

export function SkillsMasterList({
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
  onInstall,
  testId = 'ai-skills-list',
}: {
  adapters: readonly SkillAdapterInfo[];
  groups: readonly SkillGroup[];
  partialErrors: readonly SkillAdapterPartialError[];
  error: SkillError | null;
  selectedId: string | null;
  sourceFilter: SkillSourceFilter;
  searchQuery: string;
  loading: boolean;
  online: boolean;
  hasSession: boolean;
  onSourceFilterChange: (filter: SkillSourceFilter) => void;
  onSearchChange: (value: string) => void;
  onSelect: (instanceId: string) => void;
  onRefresh: () => void;
  onInstall: () => void;
  testId?: string;
}) {
  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="ai-skills-panel">
      <SkillsListToolbar
        adapters={adapters}
        sourceFilter={sourceFilter}
        searchQuery={searchQuery}
        loading={loading}
        online={online}
        hasSession={hasSession}
        onSourceFilterChange={onSourceFilterChange}
        onSearchChange={onSearchChange}
        onRefresh={onRefresh}
        onInstall={onInstall}
      />
      <WorkspaceBoundedScrollport
        className={cn('flex flex-col', AI_GAP_2, 'px-[length:var(--nession-shell-space-3)] pb-[length:var(--nession-shell-space-3)]')}
        data-testid={testId}
      >
        {partialErrors.map((pe) => (
          <div
            key={`${pe.adapter}-${pe.kind}`}
            role="status"
            data-testid={`ai-skills-partial-${pe.adapter}`}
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
              {skillAdapterLabel(pe.adapter)} unavailable: {pe.message}
            </span>
          </div>
        ))}
        <SkillsListStateMessage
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
