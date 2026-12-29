import { AlertCircle, ExternalLink, RefreshCw } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { WorkSessionBinding } from '../WorkPlugin';
import { formatWorkRef, type WorkRef } from '../model/workRef';
import type {
  WorkGithubStateFilter,
  WorkItemSummary,
  WorkRepositoryContext,
  WorkSourceError,
} from '../model/types';
import { repoErrorLabel } from '../adapters/githubIssueWorkAdapter';
import {
  WORK_CARD_CLASS,
  WORK_EMPTY_CLASS,
  WORK_ERROR_BOX_CLASS,
  WORK_EXTERNAL_LINK_CLASS,
  WORK_ICON_SM,
  WORK_PANEL_CLASS,
  WORK_SELECT_TRIGGER_CLASS,
} from './workStyles';

export interface WorkGithubListProps {
  items: readonly WorkItemSummary[];
  bindings: readonly WorkSessionBinding[];
  repository: WorkRepositoryContext | null;
  stateFilter: WorkGithubStateFilter;
  remoteName?: string;
  loading: boolean;
  error: WorkSourceError | null;
  onStateFilterChange: (next: WorkGithubStateFilter) => void;
  onRemoteChange: (remoteName: string | undefined) => void;
  onRefresh: () => void;
  onSelect: (ref: WorkRef) => void;
}

const STATE_FILTERS: readonly { value: WorkGithubStateFilter; label: string }[] = [
  { value: 'open', label: 'Open' },
  { value: 'closed', label: 'Closed' },
  { value: 'all', label: 'All' },
];

function GithubRepoHeader({
  repository,
  remoteName,
  onRemoteChange,
  onRefresh,
}: Pick<WorkGithubListProps, 'repository' | 'remoteName' | 'onRemoteChange' | 'onRefresh'>) {
  return (
    <div className={cn(WORK_PANEL_CLASS, 'flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]')}>
      <div className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeSansRole('primary'))}>
            {repository ? `${repository.host}/${repository.owner}/${repository.repo}` : 'GitHub Issues'}
          </span>
          <Badge variant="outline">Read-only reference</Badge>
        </div>
        <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
          {repository
            ? `Derived from live Git remote "${repository.remoteName}"${repository.branch ? ` · ${repository.branch}` : ''}. External content is never persisted in Server DB.`
            : 'Repository is derived strictly from the active Session live Git remote.'}
        </p>
      </div>
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        {repository && repository.choices.length > 1 ? (
          <Select
            value={remoteName ?? repository.remoteName}
            onValueChange={(value) => onRemoteChange(value ?? undefined)}
          >
            <SelectTrigger className={WORK_SELECT_TRIGGER_CLASS} aria-label="Git remote" data-testid="work-github-remote">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {repository.choices.map((choice) => (
                <SelectItem key={choice.remoteName} value={choice.remoteName}>
                  {choice.remoteName}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        ) : null}
        {repository?.sourceUrl ? (
          <a
            href={repository.sourceUrl}
            target="_blank"
            rel="noreferrer noopener"
            className={cn(WORK_EXTERNAL_LINK_CLASS, chromeSansRole('caption'))}
          >
            <ExternalLink className={WORK_ICON_SM} aria-hidden />
            Repo
          </a>
        ) : null}
        <Button type="button" variant="outline" size="sm" onClick={() => onRefresh()}>
          <RefreshCw className={WORK_ICON_SM} aria-hidden />
          Refresh
        </Button>
      </div>
    </div>
  );
}

function GithubIssueRow({
  item,
  bindings,
  onSelect,
}: {
  item: WorkItemSummary;
  bindings: readonly WorkSessionBinding[];
  onSelect: (ref: WorkRef) => void;
}) {
  const refKey = formatWorkRef(item.ref);
  const itemBindings = bindings.filter(
    (b) => b.work_ref_kind === item.ref.work_ref_kind && b.work_ref_key === item.ref.work_ref_key,
  );
  return (
    <div data-work-ref={refKey} className={cn(WORK_CARD_CLASS, 'transition-colors hover:bg-accent/50')}>
      <div className="flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-2)]">
        <button
          type="button"
          onClick={() => onSelect(item.ref)}
          className="flex min-w-0 flex-1 flex-col gap-[var(--nession-shell-space-1)] text-left"
        >
          <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
            <span className={cn('text-foreground', chromeSansRole('primary'))}>{item.title}</span>
            <Badge variant="outline">{item.status}</Badge>
            {item.labels?.map((label) => (
              <Badge key={label} variant="secondary">{label}</Badge>
            ))}
          </div>
          <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
            {item.ref.work_ref_key}
            {item.author ? ` · ${item.author}` : ''}
            {item.updatedAt ? ` · ${item.updatedAt}` : ''}
          </p>
        </button>
        <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-1)]">
          {itemBindings.map((binding) => (
            <Badge key={binding.binding_id} variant="secondary">
              {binding.session_id.split(':').pop() ?? binding.session_id} · {binding.relation_state}
            </Badge>
          ))}
          {item.externalUrl ? (
            <a
              href={item.externalUrl}
              target="_blank"
              rel="noreferrer noopener"
              aria-label={`Open ${item.ref.work_ref_key} on GitHub`}
              className={WORK_EXTERNAL_LINK_CLASS}
            >
              <ExternalLink className={WORK_ICON_SM} aria-hidden />
            </a>
          ) : null}
        </div>
      </div>
    </div>
  );
}

export function WorkGithubList(props: WorkGithubListProps) {
  const { items, bindings, repository, stateFilter, remoteName, loading, error, onStateFilterChange, onRemoteChange, onRefresh, onSelect } = props;
  return (
    <div data-testid="github-work-list" className="flex flex-col gap-[var(--nession-shell-space-3)]">
      <GithubRepoHeader repository={repository} remoteName={remoteName} onRemoteChange={onRemoteChange} onRefresh={onRefresh} />
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-1)]" role="group" aria-label="Filter GitHub Issues">
        {STATE_FILTERS.map((filter) => (
          <Button
            key={filter.value}
            type="button"
            size="sm"
            variant={stateFilter === filter.value ? 'default' : 'outline'}
            onClick={() => onStateFilterChange(filter.value)}
          >
            {filter.label}
          </Button>
        ))}
      </div>
      {error ? (
        <div role="alert" data-testid="github-work-error" className={cn(WORK_ERROR_BOX_CLASS, 'flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]')}>
          <div className="flex items-start gap-[var(--nession-shell-space-2)]">
            <AlertCircle className={cn(WORK_ICON_SM, 'text-destructive')} aria-hidden />
            <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
              <p className={cn('text-destructive', chromeSansRole('primary'))}>{repoErrorLabel(error.code)}</p>
              <p className={cn('text-destructive', chromeSansRole('caption'))}>{error.message}</p>
              <p className={cn('text-muted-foreground', chromeSansRole('metadata'))}>Nession Works remain fully usable.</p>
            </div>
          </div>
          <Button type="button" variant="outline" size="sm" onClick={() => onRefresh()}>Retry</Button>
        </div>
      ) : loading && items.length === 0 ? (
        <p className={cn('py-[var(--nession-shell-space-4)] text-center text-muted-foreground', chromeSansRole('caption'))}>
          Reading GitHub Issues via nession-github…
        </p>
      ) : items.length === 0 ? (
        <div className={WORK_EMPTY_CLASS}>
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>No GitHub Issues found for this filter.</p>
        </div>
      ) : (
        <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
          {items.map((item) => (
            <GithubIssueRow key={formatWorkRef(item.ref)} item={item} bindings={bindings} onSelect={onSelect} />
          ))}
        </div>
      )}
    </div>
  );
}
