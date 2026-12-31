import type { WorkspaceContext, WorkspaceDepthControl } from '@/app/workspace/workspaceContext';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type { WorkSourceTab } from '../model/types';
import { useWorkWorkspace } from '../hooks/useWorkWorkspace';
import { WorkNativeList } from './WorkNativeList';
import { WorkGithubList } from './WorkGithubList';
import { WorkCurrentSessionList } from './WorkCurrentSessionList';
import { WorkDetailView } from './WorkDetailView';
import { WorkNativeForm } from './WorkNativeForm';

export interface WorkWorkspaceProps {
  ctx: WorkspaceContext;
  depth?: WorkspaceDepthControl;
}

const SOURCE_TABS: readonly { value: WorkSourceTab; label: string }[] = [
  { value: 'nession', label: 'Nession' },
  { value: 'github', label: 'GitHub' },
  { value: 'session', label: 'Current Session' },
];

export function WorkWorkspace({ ctx, depth }: WorkWorkspaceProps) {
  const vm = useWorkWorkspace(ctx, depth);

  return (
    <div
      data-testid="work-workspace"
      className="flex flex-col gap-[var(--nession-shell-space-4)] p-[var(--nession-shell-space-4)]"
    >
      {!vm.formMode && !vm.selectedRef ? (
        <>
          <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
            <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-1)]" role="tablist" aria-label="Work sources">
              {SOURCE_TABS.map((tab) => (
                <button
                  key={tab.value}
                  type="button"
                  role="tab"
                  aria-selected={vm.sourceTab === tab.value}
                  data-testid={`work-source-tab-${tab.value}`}
                  onClick={() => vm.setSourceTab(tab.value)}
                  className={cn(
                    'rounded-[var(--nession-radius-control)] border px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-1)] transition-colors',
                    chromeSansRole('caption'),
                    vm.sourceTab === tab.value
                      ? 'border-primary bg-primary text-primary-foreground'
                      : 'border-border bg-background text-muted-foreground hover:bg-accent hover:text-accent-foreground',
                  )}
                >
                  {tab.label}
                </button>
              ))}
            </div>
            <span className={cn('text-muted-foreground', chromeSansRole('metadata'))}>
              Source-isolated · pure reference
            </span>
          </div>

          {vm.sourceTab === 'nession' ? (
            <WorkNativeList
              items={vm.nativeItems}
              bindings={vm.allBindings}
              projects={ctx.projects}
              statusFilter={vm.nativeStatusFilter}
              loading={vm.nativeLoading || vm.bindingsLoading}
              error={vm.nativeError}
              onStatusFilterChange={vm.setNativeStatusFilter}
              onRefresh={() => { void Promise.all([vm.loadNative(), vm.loadBindings()]); }}
              onCreate={() => { vm.setFormError(null); vm.setFormMode('create'); }}
              onSelect={(ref) => { vm.setPanelMode(null); vm.setSelectedRef(ref); }}
            />
          ) : null}

          {vm.sourceTab === 'github' ? (
            <WorkGithubList
              items={vm.githubItems}
              bindings={vm.allBindings}
              repository={vm.githubRepo}
              stateFilter={vm.githubStateFilter}
              remoteName={vm.githubRemote}
              loading={vm.githubLoading || vm.bindingsLoading}
              error={vm.githubError}
              onStateFilterChange={vm.setGithubStateFilter}
              onRemoteChange={vm.setGithubRemote}
              onRefresh={() => { void Promise.all([vm.loadGithub(true), vm.loadBindings()]); }}
              onSelect={(ref) => { vm.setPanelMode(null); vm.setSelectedRef(ref); }}
            />
          ) : null}

          {vm.sourceTab === 'session' ? (
            <WorkCurrentSessionList
              session={ctx.session}
              bindings={vm.currentSessionBindings}
              resolvedByRef={vm.resolvedSessionRefs}
              loading={vm.sessionResolveLoading || vm.bindingsLoading}
              onRefresh={() => { void Promise.all([vm.loadBindings(), vm.resolveCurrentSessionRefs()]); }}
              onSelect={(ref) => { vm.setPanelMode(null); vm.setSelectedRef(ref); }}
              onUpdateRelationState={vm.handleUpdateRelationState}
              onUnbind={vm.handleUnbind}
            />
          ) : null}
        </>
      ) : null}

      {vm.formMode ? (
        <WorkNativeForm
          mode={vm.formMode}
          initial={vm.initialEditDraft}
          projects={ctx.projects}
          projectsLoading={ctx.projectsLoading}
          submitting={vm.mutating}
          error={vm.formError}
          onSubmit={vm.handleSaveNative}
          onCancel={vm.leave}
        />
      ) : null}

      {!vm.formMode && vm.selectedRef ? (
        <WorkDetailView
          workRef={vm.selectedRef}
          capabilities={vm.selectedCapabilities}
          detail={vm.detail}
          loading={vm.detailLoading}
          bindings={vm.selectedBindings}
          sessions={vm.sessions}
          agents={ctx.agents}
          projects={ctx.projects}
          activeSession={ctx.session}
          runtime={vm.runtime}
          isApp={vm.isApp}
          panelMode={vm.panelMode}
          onPanelModeChange={vm.setPanelMode}
          onBack={vm.leave}
          onRefresh={() => { void Promise.all([vm.loadDetail(vm.selectedRef!, true), vm.loadBindings()]); }}
          onEdit={() => { vm.setFormError(null); vm.setFormMode('edit'); }}
          onDeleteConfirm={vm.handleDeleteNative}
          onBindExisting={vm.handleBindExisting}
          onCreateAndBindSession={vm.handleCreateAndBindSession}
          onDispatchComplete={vm.handleDispatchComplete}
          onUpdateRelationState={vm.handleUpdateRelationState}
          onUnbind={vm.handleUnbind}
          onOpenSession={vm.runtime?.onOpenSession}
        />
      ) : null}
    </div>
  );
}
