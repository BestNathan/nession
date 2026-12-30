import { AlertTriangle } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { ChoiceItemContent } from '@/components/ui/choice-item';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import type { ObservedWorktree } from '@/generated/protocol/core/server-project-location-worktree-list/v1';
import {
  isExistingLocation,
  isManagedLocation,
  locationAgentId,
  locationExistingPath,
  worktreeOwnershipLabel,
  worktreePreviewPath,
} from '@/product/project/model/locationHelpers';
import type { ProjectLocation } from '@/product/project/types';
import type { SessionCheckoutChoice } from '@/product/session/model/createSessionValidation';
import { agentDisplayName } from '@/shared/lib/format';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { Agent } from '@/types';

/** The Agent/path (or Managed workspace_id)/status lines shared by Web and App (#3089, #5787). */
export function ProjectLocationDetails({
  location,
  agent,
  showStatus = false,
}: {
  location: ProjectLocation;
  agent: Agent | undefined;
  showStatus?: boolean;
}) {
  const ownerAgentId = locationAgentId(location);
  const offline = showStatus && agent?.status !== 'online';
  const existingPath = locationExistingPath(location);
  const managed = isManagedLocation(location);
  const title = location.name
    ? `${location.name}${managed ? ' · Managed' : ''}`
    : agent
      ? agentDisplayName(agent)
      : ownerAgentId;
  const detail = existingPath
    ? existingPath
    : location.kind.type === 'managed'
      ? `Managed Workspace · ${location.kind.workspace_id}`
      : undefined;

  return (
    <ChoiceItemContent
      title={title}
      meta={agent ? agentDisplayName(agent) : ownerAgentId}
      detail={detail}
      detailTestId="project-location-path"
      status={showStatus ? (offline ? 'Agent offline' : 'Agent online') : undefined}
      statusTone={offline ? 'unavailable' : 'neutral'}
      statusTestId={
        showStatus
          ? offline
            ? 'project-location-status-offline'
            : 'project-location-status-online'
          : undefined
      }
    />
  );
}

function NewWorktreeFields({
  location,
  worktreeBranch,
  onWorktreeBranchChange,
  worktreeBaseRef,
  onWorktreeBaseRefChange,
  worktreeSlug,
  onWorktreeSlugChange,
  disabled,
}: {
  location: ProjectLocation;
  worktreeBranch: string;
  onWorktreeBranchChange: (value: string) => void;
  worktreeBaseRef: string;
  onWorktreeBaseRefChange: (value: string) => void;
  worktreeSlug: string;
  onWorktreeSlugChange: (value: string) => void;
  disabled: boolean;
}) {
  return (
    <div
      className="flex flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]"
      data-testid="checkout-new-worktree-fields"
    >
      <div className="grid grid-cols-1 gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="checkout-wt-branch">Branch</Label>
          <Input
            id="checkout-wt-branch"
            data-testid="checkout-wt-branch"
            value={worktreeBranch}
            onChange={(event) => onWorktreeBranchChange(event.target.value)}
            placeholder="feat/my-task"
            disabled={disabled}
          />
        </div>
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          <Label htmlFor="checkout-wt-base">Base ref (optional)</Label>
          <Input
            id="checkout-wt-base"
            data-testid="checkout-wt-base"
            value={worktreeBaseRef}
            onChange={(event) => onWorktreeBaseRefChange(event.target.value)}
            placeholder={location.checkout_policy.default_base_ref ?? 'origin/main'}
            disabled={disabled}
          />
        </div>
      </div>
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="checkout-wt-slug">Slug (optional)</Label>
        <Input
          id="checkout-wt-slug"
          data-testid="checkout-wt-slug"
          value={worktreeSlug}
          onChange={(event) => onWorktreeSlugChange(event.target.value)}
          placeholder="my-task"
          disabled={disabled}
        />
      </div>
      <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
        Path preview:{' '}
        <span className={chromeMonoRole('metadata')} data-testid="checkout-wt-preview">
          {worktreePreviewPath(location, worktreeSlug || worktreeBranch)}
        </span>
      </p>
    </div>
  );
}

function AttachWorktreeFields({
  availableWorktrees,
  attachWorktreePath,
  onAttachWorktreePathChange,
  disabled,
}: {
  availableWorktrees: ObservedWorktree[];
  attachWorktreePath: string;
  onAttachWorktreePathChange: (value: string) => void;
  disabled: boolean;
}) {
  return (
    <div
      className="flex flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]"
      data-testid="checkout-attach-worktree-fields"
    >
      {availableWorktrees.length > 0 ? (
        <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
          {availableWorktrees.map((wt) => {
            const selected = attachWorktreePath === wt.path;
            return (
              <button
                key={wt.path}
                type="button"
                data-testid="checkout-attach-option"
                aria-pressed={selected}
                disabled={disabled}
                onClick={() => onAttachWorktreePathChange(wt.path)}
                className={cn(
                  'flex flex-col items-start gap-[var(--nession-rhythm-field-stack)] rounded-[var(--nession-radius-surface)] border px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-left',
                  selected ? 'border-primary bg-primary/10' : 'border-input',
                )}
              >
                <span className={chromeSansRole('secondary')}>
                  {wt.branch ?? wt.worktree_id} · {worktreeOwnershipLabel(wt.ownership)} ·{' '}
                  {wt.bound_session_ids.length} bound
                </span>
                <span className={cn('break-all text-muted-foreground', chromeMonoRole('metadata'))}>
                  {wt.path}
                </span>
              </button>
            );
          })}
        </div>
      ) : null}
      <div className="flex flex-col gap-[var(--nession-shell-space-1)]">
        <Label htmlFor="checkout-attach-path">Worktree path</Label>
        <Input
          id="checkout-attach-path"
          data-testid="checkout-attach-path"
          value={attachWorktreePath}
          onChange={(event) => onAttachWorktreePathChange(event.target.value)}
          placeholder="/path/to/existing/worktree"
          disabled={disabled}
        />
      </div>
    </div>
  );
}

function CheckoutProtectionNotice({
  directForbidden,
  showWarnBanner,
}: {
  directForbidden: boolean;
  showWarnBanner: boolean;
}) {
  if (directForbidden) {
    return (
      <p
        data-testid="checkout-forbid-direct-notice"
        className={cn(
          'flex items-start gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-muted-foreground',
          chromeSansRole('caption'),
        )}
      >
        <AlertTriangle className="size-[var(--nession-shell-space-4)] shrink-0" aria-hidden />
        <span>
          This Location enforces <code>forbid_direct</code>. Sessions must use a Git worktree.
        </span>
      </p>
    );
  }
  if (!showWarnBanner) {
    return null;
  }
  return (
    <p
      data-testid="checkout-warn-direct-banner"
      className={cn(
        'flex items-start gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-destructive/40 bg-destructive/10 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-destructive',
        chromeSansRole('caption'),
      )}
    >
      <AlertTriangle className="size-[var(--nession-shell-space-4)] shrink-0" aria-hidden />
      <span>
        Warning: running directly in the repository root can conflict with concurrent Sessions.
        Consider using New Worktree.
      </span>
    </p>
  );
}

/**
 * Shared checkout mode selector (`Direct | New Worktree | Attach Worktree`)
 * honoring `root_protection` (`none | warn | forbid_direct`, #5787 SC-03..SC-05, SC-08).
 */
export function ProjectCheckoutModeSection({
  location,
  checkoutMode,
  onCheckoutModeChange,
  worktreeBranch,
  onWorktreeBranchChange,
  worktreeBaseRef,
  onWorktreeBaseRefChange,
  worktreeSlug,
  onWorktreeSlugChange,
  attachWorktreePath,
  onAttachWorktreePathChange,
  availableWorktrees,
  disabled,
}: {
  location: ProjectLocation;
  checkoutMode: SessionCheckoutChoice;
  onCheckoutModeChange: (mode: SessionCheckoutChoice) => void;
  worktreeBranch: string;
  onWorktreeBranchChange: (value: string) => void;
  worktreeBaseRef: string;
  onWorktreeBaseRefChange: (value: string) => void;
  worktreeSlug: string;
  onWorktreeSlugChange: (value: string) => void;
  attachWorktreePath: string;
  onAttachWorktreePathChange: (value: string) => void;
  availableWorktrees: ObservedWorktree[];
  disabled: boolean;
}) {
  if (!isExistingLocation(location)) {
    return null;
  }
  const protection = location.checkout_policy.root_protection;
  const directForbidden = protection === 'forbid_direct';
  const showWarnBanner = protection === 'warn' && checkoutMode === 'direct';

  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-3)]" data-testid="checkout-mode-section">
      <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <Label>Checkout Mode</Label>
        <div
          className="grid grid-cols-1 gap-[var(--nession-shell-space-2)] sm:grid-cols-3"
          role="radiogroup"
          aria-label="Checkout mode"
        >
          <Button
            type="button"
            variant={checkoutMode === 'direct' ? 'default' : 'outline'}
            size="sm"
            disabled={disabled || directForbidden}
            data-testid="checkout-mode-direct"
            onClick={() => onCheckoutModeChange('direct')}
          >
            Direct
          </Button>
          <Button
            type="button"
            variant={checkoutMode === 'new_worktree' ? 'default' : 'outline'}
            size="sm"
            disabled={disabled}
            data-testid="checkout-mode-new-worktree"
            onClick={() => onCheckoutModeChange('new_worktree')}
          >
            New Worktree
          </Button>
          <Button
            type="button"
            variant={checkoutMode === 'attach_worktree' ? 'default' : 'outline'}
            size="sm"
            disabled={disabled}
            data-testid="checkout-mode-attach-worktree"
            onClick={() => onCheckoutModeChange('attach_worktree')}
          >
            Attach Worktree
          </Button>
        </div>
      </div>
      <CheckoutProtectionNotice directForbidden={directForbidden} showWarnBanner={showWarnBanner} />
      {checkoutMode === 'new_worktree' ? (
        <NewWorktreeFields
          location={location}
          worktreeBranch={worktreeBranch}
          onWorktreeBranchChange={onWorktreeBranchChange}
          worktreeBaseRef={worktreeBaseRef}
          onWorktreeBaseRefChange={onWorktreeBaseRefChange}
          worktreeSlug={worktreeSlug}
          onWorktreeSlugChange={onWorktreeSlugChange}
          disabled={disabled}
        />
      ) : null}
      {checkoutMode === 'attach_worktree' ? (
        <AttachWorktreeFields
          availableWorktrees={availableWorktrees}
          attachWorktreePath={attachWorktreePath}
          onAttachWorktreePathChange={onAttachWorktreePathChange}
          disabled={disabled}
        />
      ) : null}
    </div>
  );
}
