import { useEffect, useRef } from 'react';
import {
  BindingDraftView,
  editorTargetKey,
  EnvironmentGuardDialog,
  EnvironmentNavigator,
  EnvImportDialog,
  EnvProfileDetail,
  EnvProfileEditor,
  refKey,
  SessionEnvironmentView,
  bindingStatus,
  useEnvironmentWorkspace,
  type EnvironmentWorkspace,
} from '@/capabilities/env';
import type { WorkspaceContext } from '@/app/workspace/workspaceContext';
import { WorkspaceMasterDetail } from '@/app/workspace/layout/workspaceLayout';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';


/**
 * Apply the Terminal Peek's destination once (#826, #4711).
 *
 * The Session itself is already the shell's focused Session; this hook only
 * selects the Environment depth the Peek named. A handled focus is remembered
 * so the parent's asynchronous clear cannot replay a mutation.
 */
function useEnvironmentWorkspaceFocus(
  focus: WorkspaceContext['focus'],
  onFocusConsumed: WorkspaceContext['onFocusConsumed'],
  env: EnvironmentWorkspace,
  sessionId: string | null,
) {
  const handled = useRef<string | null>(null);
  useEffect(() => {
    if (focus?.capabilityId !== 'env' || !focus.resourceId) {
      handled.current = null;
      return;
    }
    const key = `${focus.capabilityId}:${focus.resourceId}`;
    if (handled.current === key) {
      return;
    }
    handled.current = key;
    if (sessionId !== null) {
      if (focus.resourceId === 'binding') {
        env.startBindingDraft();
      } else {
        // `effective` (the full variable list) and `session` both land on the
        // Session Environment screen, which owns the applied-variable section.
        env.showSession();
      }
    }
    onFocusConsumed?.();
  }, [env, focus, onFocusConsumed, sessionId]);
}

/**
 * Web layout (#1202, Session-first in #2654): a bounded Profile navigator and
 * a flexible main surface. With a Session, the main surface opens on the
 * Session Environment overview; the read-first Profile Detail and the ordered
 * binding draft replace it without adding a third pane.
 */
export function EnvWebLayout({ ctx }: { ctx: WorkspaceContext }) {
  const env = useEnvironmentWorkspace(ctx.session?.session_id ?? null);
  const { profiles, screen, selectedProfile, binding } = env;
  const sessionId = ctx.session?.session_id ?? null;
  const sessionName = ctx.session?.session_name ?? null;
  const status = bindingStatus(binding.binding, binding.error);

  useEnvironmentWorkspaceFocus(ctx.focus, ctx.onFocusConsumed, env, sessionId);

  const main = () => {
    if (screen.editor) {
      return (
        <EnvProfileEditor
          key={editorTargetKey(screen.editor, screen.selectedKey)}
          target={screen.editor}
          profile={selectedProfile}
          agents={ctx.agents}
          onDirtyChange={screen.setDirty}
          onCancel={screen.cancelEdit}
          onSave={env.save}
        />
      );
    }
    if (screen.view === 'draft' && screen.draft) {
      return (
        <BindingDraftView
          baseline={screen.draftBaseline ?? []}
          draft={screen.draft}
          profiles={profiles.profiles}
          agents={ctx.agents}
          dirty={screen.dirty}
          pending={binding.pending}
          conflict={binding.conflict}
          error={binding.error}
          onChange={screen.setDraftRefs}
          onCancel={screen.cancelBindingDraft}
          onApply={env.applyBinding}
        />
      );
    }
    if (selectedProfile) {
      return (
        <EnvProfileDetail
          profile={selectedProfile}
          agents={ctx.agents}
          includedInBinding={env.includedKeys.has(refKey(selectedProfile))}
          sessionLabel={sessionId ? status.title : null}
          onShowSession={env.showSession}
          onEdit={screen.startEdit}
          onDuplicate={() => screen.startDuplicate(selectedProfile)}
          onDelete={() => env.deleteProfile(selectedProfile)}
        />
      );
    }
    if (sessionId) {
      return (
        <SessionEnvironmentView
          sessionId={sessionId}
          sessionName={sessionName}
          binding={binding}
          effective={binding.effective}
          effectiveError={binding.effectiveError}
          profiles={profiles.profiles}
          agents={ctx.agents}
          pending={binding.pending}
          canMutate={binding.canMutate}
          onManage={env.startBindingDraft}
          onReapply={env.reapplyBinding}
          onRetry={() => void binding.refresh()}
        />
      );
    }
    return (
      <div
        data-testid="env-detail-empty"
        className={cn('flex h-full items-center justify-center px-[var(--nession-shell-space-5)] text-center text-muted-foreground', chromeSansRole('secondary'))}
      >
        Select an environment to inspect its variables.
      </div>
    );
  };

  return (
    <div data-testid="env-workspace" className="h-full min-h-0 overflow-hidden">
      <WorkspaceMasterDetail
        data-testid="env-web-layout"
        navigation={
          <EnvironmentNavigator
            profiles={profiles.profiles}
            agents={ctx.agents}
            includedKeys={env.includedKeys}
            loading={profiles.loading}
            error={profiles.error}
            selectedKey={screen.selectedKey}
            onSelect={screen.selectProfile}
            onNew={screen.startNew}
            onImport={env.openImport}
            onRetry={() => void profiles.refresh()}
            onRefresh={() => void profiles.refresh()}
            refreshing={profiles.refreshing}
          />
        }
      >
        {main()}
      </WorkspaceMasterDetail>

      <EnvironmentGuardDialog
        open={screen.guardOpen}
        onConfirm={screen.confirmGuard}
        onCancel={screen.cancelGuard}
      />
      <EnvImportDialog
        isOpen={env.importOpen}
        onClose={env.closeImport}
        agents={ctx.agents}
        onImported={env.onImported}
      />
    </div>
  );
}
