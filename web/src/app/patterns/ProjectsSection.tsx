import type { ReactNode } from 'react';
import { FolderKanban, MoreHorizontal, Pencil, Plus, RefreshCw, Settings, Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { RefreshButton } from '@/components/ui/RefreshButton';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { SidebarSectionHead } from './SidebarSectionHead';
import { SidebarResourceHead, SidebarResourceMenu } from './SidebarResourceHead';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { Project, ProjectShellProps } from '@/product/project/types';

/**
 * Projects in the Web Sidebar and App Sessions layer (#3025, #5658).
 */
export interface ProjectAttentionSummary {
  totalDistinctSessions: number;
  byProjectId: ReadonlyMap<string, number>;
}

export interface ProjectDisclosureProps {
  open: boolean;
  onToggle: () => void;
  toggleId?: string;
  actionsTestId?: string;
  countTestId?: string;
  showSummary?: boolean;
}

function ProjectSectionActions({
  shell,
  disclosure,
  totalBadge,
}: {
  shell: ProjectShellProps;
  disclosure?: ProjectDisclosureProps;
  totalBadge: ReactNode;
}) {
  if (disclosure) {
    return (
      <SidebarResourceMenu
        label="Projects actions"
        testId={disclosure.actionsTestId ?? 'sidebar-projects-actions'}
      >
        <DropdownMenuItem
          data-testid="project-create"
          aria-label="Create Project"
          onClick={() => shell.onCreate()}
        >
          <Plus aria-hidden />
          Create
        </DropdownMenuItem>
        {shell.onRefresh ? (
          <DropdownMenuItem
            aria-label={shell.refreshing ? 'Refreshing projects' : 'Refresh projects'}
            onClick={shell.onRefresh}
            disabled={shell.refreshing}
          >
            <RefreshCw aria-hidden />
            {shell.refreshing ? 'Refreshing…' : 'Refresh'}
          </DropdownMenuItem>
        ) : null}
      </SidebarResourceMenu>
    );
  }

  return (
    <span className="flex items-center">
      {totalBadge}
      {shell.onRefresh ? (
        <RefreshButton
          onClick={() => shell.onRefresh?.()}
          loading={shell.refreshing ?? false}
          variant="ghost"
          ariaLabel="Refresh projects"
        />
      ) : null}
      <Button
        type="button"
        variant="ghost"
        size="icon"
        data-testid="project-create"
        aria-label="Create Project"
        title="Create Project"
        onClick={() => shell.onCreate()}
        className="size-[length:var(--nession-projects-create-button-size)] text-muted-foreground hover:text-foreground"
      >
        <Plus className="size-[length:var(--nession-projects-row-icon-size)]" aria-hidden />
      </Button>
    </span>
  );
}

function ProjectSectionBody({
  shell,
  variant,
  attentionCounts,
}: {
  shell: ProjectShellProps;
  variant: 'web' | 'app';
  attentionCounts?: ProjectAttentionSummary;
}) {
  if (shell.error) {
    return (
      <div
        className={cn(
          'flex items-center justify-between gap-[var(--nession-shell-space-2)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-destructive',
          chromeSansRole('secondary'),
        )}
      >
        <span className="min-w-0 truncate" data-testid="projects-error">
          {shell.error}
        </span>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          onClick={() => shell.onRetry()}
          data-testid="projects-retry"
        >
          Retry
        </Button>
      </div>
    );
  }
  if (shell.loading && shell.projects.length === 0) {
    return (
      <p
        className={cn(
          'px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-muted-foreground',
          chromeSansRole('secondary'),
        )}
      >
        Loading Projects…
      </p>
    );
  }
  if (shell.projects.length === 0) {
    return (
      <p
        data-testid="projects-empty"
        className={cn(
          'px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-muted-foreground',
          chromeSansRole('secondary'),
        )}
      >
        No Projects yet
      </p>
    );
  }
  return (
    <>
      {shell.projects.map((project) => (
        <ProjectRow
          key={project.project_id}
          project={project}
          shell={shell}
          variant={variant}
          attentionCount={attentionCounts?.byProjectId.get(project.project_id) ?? 0}
        />
      ))}
    </>
  );
}

export function ProjectNavSection({
  shell,
  variant = 'web',
  disclosure,
  attentionCounts,
}: {
  shell: ProjectShellProps;
  variant?: 'web' | 'app';
  disclosure?: ProjectDisclosureProps;
  attentionCounts?: ProjectAttentionSummary;
}) {
  const isApp = variant === 'app';
  const totalAttention = attentionCounts?.totalDistinctSessions ?? 0;
  const totalBadge =
    totalAttention > 0 ? (
      <span
        data-testid="projects-attention-total"
        className={cn(
          'ml-[var(--nession-shell-space-1)] shrink-0 tabular-nums text-warning',
          chromeSansRole('caption'),
        )}
      >
        ! {totalAttention}
      </span>
    ) : null;
  const actions = (
    <ProjectSectionActions
      shell={shell}
      disclosure={disclosure}
      totalBadge={totalBadge}
    />
  );
  const summary = disclosure?.showSummary ? (
    <>
      <span aria-hidden>·</span>
      <span
        data-testid={disclosure.countTestId}
        className="shrink-0 tabular-nums"
      >
        {shell.projects.length}
      </span>
    </>
  ) : null;
  const toggleId = disclosure?.toggleId ?? 'sidebar-projects-toggle';
  const panelId = isApp ? 'app-projects-panel' : 'sidebar-projects-panel';

  return (
    <section
      data-testid="projects-section"
      data-navigation-section="projects"
      data-variant={variant}
      aria-label="Projects"
      className={cn(
        'flex shrink-0 flex-col',
        disclosure && !isApp && 'border-t',
        !disclosure &&
          shell.projects.length === 0 &&
          'pb-[var(--nession-projects-section-inset-y)]',
      )}
    >
      {disclosure ? (
        <SidebarResourceHead
          icon={FolderKanban}
          label="Projects"
          count={shell.projects.length}
          summary={summary}
          badge={totalBadge}
          actions={actions}
          toggleId={toggleId}
          panelId={panelId}
          open={disclosure.open}
          onToggle={disclosure.onToggle}
        />
      ) : (
        <SidebarSectionHead label="Projects" action={actions} />
      )}
      <div
        id={disclosure ? panelId : undefined}
        hidden={disclosure ? !disclosure.open : undefined}
        className={cn(
          'flex min-h-0 flex-col pb-[var(--nession-projects-section-inset-y)]',
          !isApp && 'overflow-y-auto',
          disclosure && !isApp && 'max-h-[var(--nession-shell-agents-panel-max-height)]',
          disclosure && !disclosure.open && 'hidden',
        )}
      >
        <ProjectSectionBody shell={shell} variant={variant} attentionCounts={attentionCounts} />
      </div>
    </section>
  );
}

function ProjectRow({
  project,
  shell,
  variant,
  attentionCount = 0,
}: {
  project: Project;
  shell: ProjectShellProps;
  variant: 'web' | 'app';
  attentionCount?: number;
}) {
  const selected = project.project_id === shell.selectedProjectId;
  const isApp = variant === 'app';
  return (
    <div className="group relative flex items-center">
      <Button
        type="button"
        variant="ghost"
        data-testid="project-item-row"
        data-project-id={project.project_id}
        data-selected={selected ? 'true' : undefined}
        aria-current={selected ? 'page' : undefined}
        onClick={() => shell.onSelect(project)}
        className={cn(
          'h-auto min-w-0 flex-1 justify-start gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] px-[var(--nession-shell-space-2)] py-[var(--nession-projects-row-inset-y)] text-left',
          isApp && 'min-h-[length:var(--nession-control-md)]',
          selected && 'bg-accent text-accent-foreground',
        )}
      >
        <FolderKanban
          className="size-[length:var(--nession-projects-row-icon-size)] shrink-0 text-muted-foreground"
          aria-hidden
        />
        <span className="flex min-w-0 flex-1 flex-col">
          <span data-testid="project-item-title" className="truncate">
            {project.name}
          </span>
          <span className={cn('truncate text-muted-foreground', chromeSansRole('caption'))}>
            {project.source ? 'Git Source' : 'No Source'}
          </span>
        </span>
        {attentionCount > 0 ? (
          <span
            data-testid={`project-attention-count-${project.project_id}`}
            className={cn('shrink-0 tabular-nums text-warning', chromeSansRole('caption'))}
          >
            ! {attentionCount}
          </span>
        ) : null}
      </Button>
      <DropdownMenu>
        <DropdownMenuTrigger
          render={
            <Button
              type="button"
              size="icon"
              variant="ghost"
              data-testid={`project-actions-${project.project_id}`}
              aria-label={`Manage ${project.name}`}
              className={cn(
                'mt-[var(--nession-projects-actions-offset-y)] shrink-0 text-muted-foreground hover:text-foreground max-lg:size-[length:var(--nession-projects-actions-touch-size)]',
                isApp && 'size-[length:var(--nession-control-md)]',
              )}
            />
          }
        >
          <MoreHorizontal className="size-[length:var(--nession-projects-row-icon-size)]" />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-[var(--nession-projects-menu-width)]">
          <DropdownMenuItem
            data-testid={`project-actions-rename-${project.project_id}`}
            onClick={() => shell.onRename(project)}
          >
            <Pencil />
            Rename
          </DropdownMenuItem>
          <DropdownMenuItem
            data-testid={`project-actions-settings-${project.project_id}`}
            onClick={() => shell.onSettings(project)}
          >
            <Settings />
            Settings
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem
            variant="destructive"
            data-testid={`project-actions-delete-${project.project_id}`}
            onClick={() => shell.onDelete(project)}
          >
            <Trash2 />
            Delete Project
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}
