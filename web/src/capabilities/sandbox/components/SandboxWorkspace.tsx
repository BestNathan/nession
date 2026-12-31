import { useEffect, useState, type ReactNode } from 'react';
import { RefreshCw } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { WorkspaceBoundedScrollport } from '@/components/ui/workspace-scrollport';
import type {
  WorkspaceContext,
  WorkspaceDepthControl,
  WorkspaceViewProps,
} from '@/app/workspace/workspaceContext';
import type { ImageCacheObservation } from '@/generated/protocol/core/server-session-sandbox-context/v1';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { cn } from '@/shared/lib/utils';
import { agentDisplayName } from '@/shared/lib/format';
import { useSandboxContext, type SandboxContextState } from '../hooks/useSandboxContext';
import { useSandboxDraft, type SandboxDraftState } from '../hooks/useSandboxDraft';
import { useImageCacheObservations } from '../hooks/useImageCacheObservations';
import {
  useSandboxPreflight,
  type SandboxPreflightState,
} from '../hooks/useSandboxPreflight';
import {
  useSandboxTransitions,
  type SandboxTransitionsState,
} from '../hooks/useSandboxTransitions';
import {
  declaredDigests,
  preflightIsValid,
  sandboxDraftSignature,
  type SandboxActionError,
} from '../model';
import { SandboxConfirmView } from './SandboxConfirmView';
import { SandboxOverview, SandboxPolicyPanels } from './SandboxComposer';
import { SandboxImagesPanel } from './SandboxImagesPanel';
import {
  SandboxInsideOverview,
  SandboxInsidePolicyPanels,
} from './SandboxInsideView';
import {
  SandboxSectionNav,
  type SandboxSectionId,
} from './SandboxSectionNav';
import { SandboxUnavailableView } from './SandboxUnavailableView';
import { SandboxWorkspacesPanel } from './SandboxWorkspacesPanel';
import type { SandboxPolicyId } from './SandboxPolicyTabs';

/** Declare the App's one pushed depth while the confirmation is showing. */
function useConfirmDepth(
  depth: WorkspaceDepthControl | undefined,
  confirming: boolean,
  onLeave: () => void,
) {
  useEffect(() => {
    if (!depth) {
      return;
    }
    if (confirming) {
      depth.setPush({
        title: 'Enter Sandbox',
        subtitle: 'Sandbox',
        backLabel: 'Back to Sandbox',
        onLeave,
        ancestors: [{ id: 'sandbox-root', title: 'Sandbox' }],
        // The confirmation is the only pushed depth, and cancelling it is the
        // same guarded action as Back (#3971).
        onJumpToAncestor: () => onLeave(),
      });
    } else {
      depth.setPush(null);
    }
    return () => depth.setPush(null);
  }, [confirming, depth, onLeave]);
}

interface SandboxContentProps {
  ctx: WorkspaceContext;
  sandbox: SandboxContextState;
  draft: SandboxDraftState;
  preflightState: SandboxPreflightState;
  transitions: SandboxTransitionsState;
  actionError: SandboxActionError | null;
  workingDir: string;
  onWorkingDirChange: (value: string) => void;
  sessionId: string | null;
  targetPlatform: string | null;
  observations: Map<string, ImageCacheObservation>;
  activeSection: SandboxSectionId;
  activePolicy: SandboxPolicyId;
  onPolicyChange: (policy: SandboxPolicyId) => void;
  onRetry: () => void;
}

function SandboxContextNotice({
  loading,
  error,
  onRetry,
}: {
  loading: boolean;
  error: string | null;
  onRetry: () => void;
}) {
  if (loading) {
    return (
      <p
        data-testid="sandbox-loading"
        className={cn(chromeSansRole('secondary'), 'text-muted-foreground')}
      >
        Reading the active Pane’s Sandbox context…
      </p>
    );
  }
  return (
    <div data-testid="sandbox-context-error" className="flex flex-col gap-[var(--nession-shell-space-2)]">
      <p className={cn(chromeSansRole('secondary'), 'text-destructive')}>
        {error ?? 'The Sandbox context is unavailable'}
      </p>
      <p className={cn(chromeSansRole('caption'), 'text-muted-foreground')}>
        No Pane is claimed as protected. Retry when the Agent answers.
      </p>
      <div>
        <Button type="button" variant="outline" data-testid="sandbox-retry" onClick={onRetry}>
          <RefreshCw aria-hidden="true" />
          Retry
        </Button>
      </div>
    </div>
  );
}

function wrapWebScroll(experience: 'web' | 'app', node: ReactNode) {
  return experience === 'web' ? (
    <WorkspaceBoundedScrollport data-testid="sandbox-web-scroll" viewportClassName="min-w-0">
      {node}
    </WorkspaceBoundedScrollport>
  ) : (
    node
  );
}

function SandboxContent({
  ctx,
  sandbox,
  draft,
  preflightState,
  transitions,
  actionError,
  workingDir,
  onWorkingDirChange,
  sessionId,
  targetPlatform,
  observations,
  activeSection,
  activePolicy,
  onPolicyChange,
  onRetry,
}: SandboxContentProps) {
  const context = sandbox.context;
  const signature = sandboxDraftSignature(draft.draft);
  const preflightValid = preflightIsValid(
    preflightState.preflight,
    signature,
    context?.generation ?? '',
    context?.catalog.probe_generation ?? '',
  );

  const wrap = (node: ReactNode) => wrapWebScroll(ctx.experience, node);

  if (sandbox.loading || sandbox.error || !context) {
    return wrap(
      <SandboxContextNotice
        loading={sandbox.loading}
        error={sandbox.error}
        onRetry={onRetry}
      />,
    );
  }
  if (transitions.confirming) {
    return wrap(
      <SandboxConfirmView
        draft={draft.draft}
        busy={transitions.busy}
        preflightValid={preflightValid}
        actionError={transitions.actionError}
        onConfirm={() => {
          if (preflightState.preflight) {
            transitions.confirmEnter(draft.draft, preflightState.preflight);
          }
        }}
        onCancel={transitions.cancelConfirm}
      />,
    );
  }
  if (activeSection === 'images') {
    return <SandboxImagesPanel experience={ctx.experience} sessionId={sessionId} />;
  }
  if (activeSection === 'workspaces') {
    return wrap(
      <SandboxWorkspacesPanel
        sessionId={sessionId}
        agentLabel={ctx.agent ? agentDisplayName(ctx.agent) : 'This Session’s Agent'}
      />,
    );
  }
  if (context.status === 'inside') {
    if (activeSection === 'policies') {
      return (
        <SandboxInsidePolicyPanels
          context={context}
          busy={transitions.busy}
          onReturnToNative={transitions.returnToNative}
          onFocusPane={transitions.focusPane}
          experience={ctx.experience}
          activePolicy={activePolicy}
          onPolicyChange={onPolicyChange}
        />
      );
    }
    return wrap(
      <SandboxInsideOverview
        context={context}
        policy={context.effective_policy}
        busy={transitions.busy}
        onReturnToNative={transitions.returnToNative}
        onFocusPane={transitions.focusPane}
        onPolicyChange={onPolicyChange}
      />,
    );
  }
  if (!context.enterable) {
    return wrap(<SandboxUnavailableView context={context} />);
  }
  const composerProps = {
    context,
    draft,
    preflight: preflightState.preflight,
    preflightBusy: preflightState.preflightBusy,
    busy: transitions.busy,
    actionError,
    workingDir,
    onWorkingDirChange,
    sessionId,
    targetPlatform,
    observations,
    onPreflight: () => preflightState.runPreflight(draft.draft),
    onRequestEnter: transitions.requestEnter,
    onFocusPane: transitions.focusPane,
    experience: ctx.experience,
    activePolicy,
    onPolicyChange,
  };
  if (activeSection === 'policies') {
    return <SandboxPolicyPanels {...composerProps} />;
  }
  return wrap(<SandboxOverview {...composerProps} />);
}

/**
 * The Sandbox capability's Workspace surface (#3124, #3408).
 *
 * Four capability-local sections: Overview, Images, Workspaces and Policies.
 * The Server Images registry and the Agent Workspace inventory keep their
 * existing owners; this view composes them inside the selected Session.
 * Overview owns the preflight/Enter flow, while Policies carries the five
 * native/portable policy editors (or their read-only inside projection).
 */
export function SandboxWorkspace({
  ctx,
  depth,
}: {
  ctx: WorkspaceContext;
  depth?: WorkspaceDepthControl;
}) {
  const sessionId = ctx.session?.session_id ?? null;
  const targetPlatform =
    ctx.agent?.metadata?.os && ctx.agent.metadata.architecture
      ? `${ctx.agent.metadata.os}/${ctx.agent.metadata.architecture}`
      : null;
  const [activeSection, setActiveSection] = useState<SandboxSectionId>('overview');
  const [activePolicy, setActivePolicy] = useState<SandboxPolicyId>('filesystem');
  const sandbox = useSandboxContext(sessionId);
  const draft = useSandboxDraft(sandbox.context);
  const observations = useImageCacheObservations(sessionId, declaredDigests(draft.draft));
  const [workingDir, setWorkingDir] = useState('');
  const preflightState = useSandboxPreflight({
    sessionId,
    context: sandbox.context,
    workingDir,
  });
  const transitions = useSandboxTransitions({
    sessionId,
    workingDir,
    applyContext: sandbox.applyContext,
  });
  useConfirmDepth(depth, transitions.confirming, transitions.cancelConfirm);
  const actionError: SandboxActionError | null =
    transitions.actionError ??
    (preflightState.preflightError
      ? { kind: 'unavailable', message: preflightState.preflightError }
      : null);
  const selectPolicy = (policy: SandboxPolicyId) => {
    setActivePolicy(policy);
    setActiveSection('policies');
  };
  // The editable policy form is the App page's secondary region (#3971): a
  // single named surface inside the primary Sandbox page, not a card per field.
  const appSecondary = ctx.experience === 'app' && activeSection === 'policies';

  return (
    <div
      data-testid="sandbox-workspace"
      /* The App's Configuration content sits on one primary surface (#3971);
         its fields/groups are the secondary regions the recipe already owns.
         Web keeps its existing pane treatment. */
      data-workspace-surface={ctx.experience === 'app' ? 'primary' : undefined}
      className={cn(
        'flex min-w-0 flex-col gap-[var(--nession-shell-space-3)]',
        ctx.experience === 'app' ? 'bg-card p-[var(--nession-shell-space-3)]' : 'h-full min-h-0 p-[var(--nession-shell-space-4)]',
      )}
    >
      <div
        className={cn(
          'flex min-w-0 gap-[var(--nession-shell-space-2)]',
          ctx.experience === 'web' ? 'items-center justify-between' : 'flex-col',
        )}
      >
        <div className="flex min-w-0 items-center gap-[var(--nession-shell-space-2)]">
          <span
            data-testid="sandbox-session-name"
            className={cn(chromeSansRole('caption'), 'min-w-0 truncate text-muted-foreground')}
          >
            {ctx.session?.session_name ?? 'No Session'}
          </span>
          <Button
            type="button"
            size="icon"
            variant="ghost"
            data-testid="sandbox-refresh"
            aria-label="Refresh Sandbox context"
            onClick={sandbox.refresh}
          >
            <RefreshCw aria-hidden="true" />
          </Button>
        </div>
        <SandboxSectionNav
          experience={ctx.experience}
          value={activeSection}
          onValueChange={setActiveSection}
        />
      </div>
      {actionError ? (
        <p
          data-testid="sandbox-action-error"
          className={cn(chromeSansRole('secondary'), 'text-destructive')}
        >
          {actionError.message}
        </p>
      ) : null}
      <div
        data-workspace-section={ctx.experience === 'app' ? '' : undefined}
        data-workspace-surface={appSecondary ? 'secondary' : undefined}
        className={cn(
          'flex min-w-0 flex-col',
          ctx.experience === 'web' && 'min-h-0 flex-1',
          appSecondary && 'rounded-[var(--nession-radius-surface)] bg-muted/40 p-[var(--nession-shell-space-3)]',
        )}
      >
        <SandboxContent
          ctx={ctx}
          sandbox={sandbox}
          draft={draft}
          preflightState={preflightState}
          transitions={transitions}
          actionError={actionError}
          workingDir={workingDir}
          onWorkingDirChange={setWorkingDir}
          sessionId={sessionId}
          targetPlatform={targetPlatform}
          observations={observations.observations}
          activeSection={activeSection}
          activePolicy={activePolicy}
          onPolicyChange={selectPolicy}
          onRetry={() => {
            transitions.reset();
            preflightState.clearPreflight();
            sandbox.refresh();
          }}
        />
      </div>
    </div>
  );
}

/** The Web layout entry: the workspace fills its pane; no chrome of its own. */
export function SandboxWebLayout({ ctx }: WorkspaceViewProps) {
  return <SandboxWorkspace ctx={ctx} />;
}
