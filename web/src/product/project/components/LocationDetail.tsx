import { useState } from 'react';
import { ArrowLeft, GitBranch, Pencil, Plus, RefreshCw, Trash2 } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import {
  DetailEmpty,
  DetailFact,
  DetailFacts,
  DetailGroup,
  DetailHeader,
  DetailNote,
  DetailSection,
  DetailSurface,
} from '@/components/ui/resource-detail';
import { detailInteractiveRowClass, detailRowClass } from '@/components/ui/resource-detailStyles';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { agentDisplayName } from '@/shared/lib/format';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type { Agent, Session } from '@/types';
import type { ProjectLocation } from '@/product/project/types';
import {
  availabilityLabel,
  checkoutModeLabel,
  isManagedLocation,
  locationAgentId,
  locationExistingPath,
  rootProtectionLabel,
  worktreeOwnershipLabel,
} from '@/product/project/model/locationHelpers';
import { useLocationDetail } from '@/product/project/hooks/useLocationDetail';

export interface LocationDetailProps {
  projectId: string;
  location: ProjectLocation;
  agents: Agent[];
  sessions: Session[];
  onBack: () => void;
  onEdit: (location: ProjectLocation) => void;
  onOpenSession?: (session: Session) => void;
  onChanged?: () => Promise<void> | void;
  onDeleted?: () => void;
}

function ResourceFacts({
  location,
  agentLabel,
  detail,
}: {
  location: ProjectLocation;
  agentLabel: string;
  detail: ReturnType<typeof useLocationDetail>;
}) {
  const managed = location.kind.type === 'managed' ? location.kind : null;
  const obs = detail.observation;
  const existingPath = locationExistingPath(location);
  const availability = detail.loading
    ? 'Observing…'
    : obs
      ? availabilityLabel(obs.availability)
      : 'Not yet observed';

  return (
    <DetailSection title="Resource">
      <DetailFacts className="gap-[var(--nession-shell-space-1)]">
        <DetailFact label="Location ID" mono inline valueTestId="location-detail-id">
          {location.location_id}
        </DetailFact>
        <DetailFact label="Kind" inline>
          <Badge variant={managed ? 'secondary' : 'outline'}>
            {managed ? 'Managed' : 'Existing'}
          </Badge>
        </DetailFact>
        <DetailFact label="Agent" inline>
          {agentLabel}
        </DetailFact>
        {existingPath ? (
          <DetailFact label="Host path" mono valueTestId="location-detail-path">
            {existingPath}
          </DetailFact>
        ) : managed ? (
          <>
            <DetailFact label="Workspace ID" mono inline valueTestId="location-detail-workspace-id">
              {managed.workspace_id}
            </DetailFact>
            <DetailFact label="Base digest" mono>
              {managed.base_digest ?? 'None'}
            </DetailFact>
            <DetailFact label="Lower digests" mono>
              {managed.lower_digests?.length ? managed.lower_digests.join(', ') : 'None'}
            </DetailFact>
          </>
        ) : null}
        <DetailFact label="Observation" inline valueTestId="location-detail-availability">
          {availability}
        </DetailFact>
      </DetailFacts>
      <DetailNote>
        {managed
          ? 'Managed Location host cache paths remain Agent-internal and are never exposed.'
          : 'Deleting an Existing Location only removes the Server declaration; host files and Git worktrees are never deleted.'}
      </DetailNote>
    </DetailSection>
  );
}

function ManagedTelemetrySection({
  telemetry,
}: {
  telemetry: NonNullable<NonNullable<ReturnType<typeof useLocationDetail>['observation']>['managed']>;
}) {
  return (
    <DetailSection title="Managed telemetry">
      <DetailFacts className="gap-[var(--nession-shell-space-1)]">
        <DetailFact label="Status" inline valueTestId="location-managed-status">
          {telemetry.status}
        </DetailFact>
        <DetailFact label="Mounted" inline>
          {telemetry.mounted ? 'Yes' : 'No'}
        </DetailFact>
        <DetailFact label="Leases" inline valueTestId="location-managed-leases">
          {String(telemetry.lease_count)}
        </DetailFact>
        <DetailFact label="Overlay storage" inline>
          {telemetry.overlay_storage ? 'Yes' : 'No'}
        </DetailFact>
        <DetailFact label="Consumers" inline>
          {telemetry.consumers.length > 0 ? telemetry.consumers.join(', ') : 'None'}
        </DetailFact>
      </DetailFacts>
    </DetailSection>
  );
}

function OverviewTab({
  location,
  agentLabel,
  detail,
}: {
  location: ProjectLocation;
  agentLabel: string;
  detail: ReturnType<typeof useLocationDetail>;
}) {
  const managedTelemetry = isManagedLocation(location) ? detail.observation?.managed ?? null : null;
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-4)]" data-testid="location-tab-overview">
      <ResourceFacts location={location} agentLabel={agentLabel} detail={detail} />
      {managedTelemetry ? <ManagedTelemetrySection telemetry={managedTelemetry} /> : null}
      <DetailSection title="Checkout policy">
        <DetailFacts className="gap-[var(--nession-shell-space-1)]">
          <DetailFact label="Default mode" inline>
            {checkoutModeLabel(location.checkout_policy.default_mode)}
          </DetailFact>
          <DetailFact label="Root protection" inline valueTestId="location-detail-root-protection">
            {rootProtectionLabel(location.checkout_policy.root_protection)}
          </DetailFact>
          <DetailFact label="Worktree base dir" mono inline>
            {location.checkout_policy.worktree_base_dir ?? '~/.nession/worktrees'}
          </DetailFact>
          <DetailFact label="Default base ref" mono inline>
            {location.checkout_policy.default_base_ref ?? 'Unset'}
          </DetailFact>
          <DetailFact label="Fetch before worktree" inline>
            {location.checkout_policy.fetch_before_worktree ? 'Yes (fail-closed)' : 'No'}
          </DetailFact>
        </DetailFacts>
      </DetailSection>
    </div>
  );
}

function WorktreesTab({
  location,
  detail,
  branch,
  onBranchChange,
  onCreateWorktree,
}: {
  location: ProjectLocation;
  detail: ReturnType<typeof useLocationDetail>;
  branch: string;
  onBranchChange: (value: string) => void;
  onCreateWorktree: () => void;
}) {
  if (isManagedLocation(location)) {
    return (
      <div data-testid="location-tab-worktrees">
        <DetailEmpty>
          Git worktrees apply only to Existing Git locations. Managed locations use Agent-owned
          overlay storage.
        </DetailEmpty>
      </div>
    );
  }
  return (
    <div className="flex flex-col gap-[var(--nession-shell-space-4)]" data-testid="location-tab-worktrees">
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <Input
          value={branch}
          onChange={(event) => onBranchChange(event.target.value)}
          placeholder="feat/new-branch"
          disabled={detail.busy}
          className="max-w-xs"
          data-testid="location-worktree-branch-input"
        />
        <Button
          type="button"
          size="sm"
          disabled={detail.busy || !branch.trim()}
          onClick={onCreateWorktree}
          data-testid="location-worktree-create"
        >
          <Plus className="size-[var(--nession-shell-space-4)]" aria-hidden />
          New Worktree
        </Button>
      </div>
      {detail.worktrees.length === 0 ? (
        <DetailEmpty>No Git worktrees reported for this Location.</DetailEmpty>
      ) : (
        <DetailGroup>
          {detail.worktrees.map((wt) => (
            <div
              key={wt.path}
              className={cn(detailRowClass, 'flex-wrap justify-between gap-[var(--nession-shell-space-2)]')}
              data-testid="location-worktree-row"
            >
              <GitBranch className="size-[var(--nession-shell-space-4)] shrink-0 text-muted-foreground" aria-hidden />
              <div className="flex min-w-0 flex-1 flex-col gap-[var(--nession-rhythm-field-stack)]">
                <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-1)]">
                  <span className={chromeSansRole('primary')}>
                    {wt.branch ?? (wt.detached ? 'Detached HEAD' : wt.worktree_id)}
                  </span>
                  <Badge variant={wt.ownership === 'nession_managed' ? 'default' : 'outline'}>
                    {worktreeOwnershipLabel(wt.ownership)}
                  </Badge>
                  {wt.dirty ? <Badge variant="destructive">Dirty</Badge> : null}
                  {wt.unpushed ? <Badge variant="secondary">Unpushed</Badge> : null}
                  <Badge variant="outline">
                    {wt.bound_session_ids.length} session
                    {wt.bound_session_ids.length === 1 ? '' : 's'}
                  </Badge>
                </div>
                <span className={cn('break-all text-muted-foreground', chromeMonoRole('metadata'))}>
                  {wt.path}
                </span>
              </div>
              {wt.ownership === 'nession_managed' ? (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  disabled={detail.busy}
                  data-testid="location-worktree-remove"
                  onClick={() => void detail.removeWorktree(wt.path)}
                >
                  <Trash2 className="size-[var(--nession-shell-space-4)]" aria-hidden />
                  Remove
                </Button>
              ) : null}
            </div>
          ))}
        </DetailGroup>
      )}
    </div>
  );
}

function SessionsTab({
  location,
  sessions,
  onOpenSession,
}: {
  location: ProjectLocation;
  sessions: Session[];
  onOpenSession?: (session: Session) => void;
}) {
  const anyBound = sessions.some((session) => Boolean(session.workspace_binding));
  const visible = anyBound
    ? sessions.filter((session) => session.workspace_binding?.location_id === location.location_id)
    : sessions;

  return (
    <div data-testid="location-tab-sessions">
      {visible.length === 0 ? (
        <DetailEmpty>No active Sessions are bound to this Location.</DetailEmpty>
      ) : (
        <DetailGroup>
          {visible.map((session) => {
            const binding = session.workspace_binding;
            const worktree = binding?.worktree;
            return (
              <button
                key={session.session_id}
                type="button"
                className={cn(detailInteractiveRowClass, 'justify-between gap-[var(--nession-shell-space-2)]')}
                data-testid="location-bound-session"
                onClick={() => onOpenSession?.(session)}
              >
                <span className="flex min-w-0 flex-col gap-[var(--nession-rhythm-field-stack)] text-left">
                  <span className="flex flex-wrap items-center gap-[var(--nession-shell-space-1)]">
                    <span className={cn('truncate', chromeSansRole('primary'))}>
                      {session.session_name}
                    </span>
                    {binding ? (
                      <Badge variant="outline" data-testid="location-session-checkout-mode">
                        {checkoutModeLabel(binding.checkout_mode)}
                      </Badge>
                    ) : null}
                  </span>
                  <span className={cn('truncate text-muted-foreground', chromeMonoRole('metadata'))}>
                    {worktree
                      ? `${worktree.branch ?? worktree.path}${worktree.branch ? ` · ${worktree.path}` : ''}`
                      : session.agent_id}
                  </span>
                </span>
                <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>Open</span>
              </button>
            );
          })}
        </DetailGroup>
      )}
    </div>
  );
}

function LocationHeaderActions({
  detail,
  location,
  onEdit,
}: {
  detail: ReturnType<typeof useLocationDetail>;
  location: ProjectLocation;
  onEdit: (location: ProjectLocation) => void;
}) {
  return (
    <div className="flex items-center gap-[var(--nession-shell-space-1)]">
      <Button
        type="button"
        variant="ghost"
        size="icon"
        aria-label="Refresh location"
        title="Refresh location"
        disabled={detail.loading || detail.busy}
        onClick={() => void detail.refresh()}
        data-testid="location-detail-refresh"
      >
        <RefreshCw className="size-[var(--nession-shell-space-4)]" aria-hidden />
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="icon"
        aria-label="Edit location"
        title="Edit location"
        disabled={detail.busy}
        onClick={() => onEdit(location)}
        data-testid="location-detail-edit"
      >
        <Pencil className="size-[var(--nession-shell-space-4)]" aria-hidden />
      </Button>
      <Button
        type="button"
        variant="ghost"
        size="icon"
        aria-label="Delete location"
        title="Delete location"
        disabled={detail.busy}
        onClick={() => void detail.deleteLocation()}
        data-testid="location-detail-delete"
      >
        <Trash2 className="size-[var(--nession-shell-space-4)]" aria-hidden />
      </Button>
    </div>
  );
}

/**
 * Drill-in Location Detail (`Overview | Worktrees | Sessions`, #5787 SC-08).
 */
export function LocationDetail({
  projectId,
  location,
  agents,
  sessions,
  onBack,
  onEdit,
  onOpenSession,
  onChanged,
  onDeleted,
}: LocationDetailProps) {
  const detail = useLocationDetail(projectId, location, onChanged, onDeleted);
  const [branch, setBranch] = useState('');
  const agent = agents.find((candidate) => candidate.agent_id === locationAgentId(location));
  const agentLabel = agent ? agentDisplayName(agent) : locationAgentId(location);

  const handleCreateWorktree = async () => {
    const ok = await detail.createWorktree({ branch });
    if (ok) {
      setBranch('');
    }
  };

  return (
    <DetailSurface
      data-testid="location-detail"
      className="mx-auto max-w-3xl px-[var(--nession-shell-space-4)] py-[var(--nession-shell-space-4)]"
    >
      <div className="mb-[var(--nession-shell-space-2)]">
        <Button type="button" variant="ghost" size="sm" onClick={onBack} data-testid="location-detail-back">
          <ArrowLeft className="size-[var(--nession-shell-space-4)]" aria-hidden />
          Back to Project
        </Button>
      </div>
      <DetailHeader
        eyebrow={isManagedLocation(location) ? 'Managed Location' : 'Existing Location'}
        title={location.name}
        titleTestId="location-detail-title"
        level="h2"
        actions={<LocationHeaderActions detail={detail} location={location} onEdit={onEdit} />}
      />
      {detail.error ? (
        <p className={cn('text-destructive', chromeSansRole('secondary'))} data-testid="location-detail-error">
          {detail.error}
        </p>
      ) : null}
      {detail.notice ? (
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))} data-testid="location-detail-notice">
          {detail.notice}
        </p>
      ) : null}
      <Tabs defaultValue="overview" className="mt-[var(--nession-shell-space-2)]">
        <TabsList>
          <TabsTrigger value="overview" data-testid="location-tab-trigger-overview">Overview</TabsTrigger>
          <TabsTrigger value="worktrees" data-testid="location-tab-trigger-worktrees">Worktrees</TabsTrigger>
          <TabsTrigger value="sessions" data-testid="location-tab-trigger-sessions">Sessions</TabsTrigger>
        </TabsList>
        <TabsContent value="overview" className="pt-[var(--nession-shell-space-3)]">
          <OverviewTab location={location} agentLabel={agentLabel} detail={detail} />
        </TabsContent>
        <TabsContent value="worktrees" className="pt-[var(--nession-shell-space-3)]">
          <WorktreesTab
            location={location}
            detail={detail}
            branch={branch}
            onBranchChange={setBranch}
            onCreateWorktree={() => void handleCreateWorktree()}
          />
        </TabsContent>
        <TabsContent value="sessions" className="pt-[var(--nession-shell-space-3)]">
          <SessionsTab location={location} sessions={sessions} onOpenSession={onOpenSession} />
        </TabsContent>
      </Tabs>
    </DetailSurface>
  );
}
