import { useCallback, useEffect, useState, type ReactNode } from 'react';
import { RefreshCw, Trash2 } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Badge } from '@/components/ui/badge';
import { cn } from '@/shared/lib/utils';
import { agentDisplayName, formatRelativeTime } from '@/shared/lib/format';
import {
  chromeLabelRole,
  chromeMonoRole,
  chromeSansRole,
} from '@/shared/typography/chromeRoles';
import type { Agent, Session } from '@/types';
import type {
  AgentRemovalBlockerKind,
  AgentRemovePreviewResponse,
  AgentRemoveRequest,
  AgentRemoveResponse,
} from '@/product/agent/types';

export interface AgentLifecycleDetailProps {
  agent: Agent | null;
  agentId: string;
  sessions: Session[];
  staleAgentIds: string[];
  openRemovalPreview: boolean;
  committedRemoval: AgentRemoveResponse | null;
  committedAgentLabel: string | null;
  onViewSessions: (agent: Agent) => void;
  onPreviewRemove: (agentId: string) => Promise<AgentRemovePreviewResponse>;
  onConfirmRemove: (req: AgentRemoveRequest) => Promise<AgentRemoveResponse>;
  onCancelRemove: () => void;
  /** Optional contextual Telemetry section injected by app composition (#4851). */
  telemetrySlot?: ReactNode;
}

function connectivityLabel(agent: Agent, isStale: boolean): string {
  if (agent.status === 'degraded' || isStale) {
    return 'Unknown · stale';
  }
  return agent.status === 'online' ? 'Online' : 'Offline';
}

function removalDisabledReason(agent: Agent, isStale: boolean): string | null {
  if (agent.status === 'online' && !isStale) {
    return 'Online agents cannot be removed. Stop or disconnect the agent first.';
  }
  if (agent.status === 'degraded' || isStale) {
    return 'Connectivity is unknown or stale. Wait for confirmed offline state before removing.';
  }
  return null;
}

function blockerKindLabel(kind: AgentRemovalBlockerKind): string {
  switch (kind) {
    case 'connectivity':
      return 'Connectivity';
    case 'session':
      return 'Session';
    case 'attention':
      return 'Attention';
    case 'project_location':
      return 'Project Location';
    case 'timer':
      return 'Timer';
    case 'pending_dispatch':
      return 'Pending Dispatch';
    case 'other':
      return 'Reference';
  }
}

function buildIdempotencyKey(preview: AgentRemovePreviewResponse): string {
  return `rm-${preview.agent_id}-rev${preview.registry_revision}-gen${preview.connectivity_generation}-${Date.now()}`;
}

function AgentCommittedTombstone({
  committedRemoval,
  label,
}: {
  committedRemoval: AgentRemoveResponse;
  label: string;
}) {
  return (
    <div
      data-testid="agent-lifecycle-detail"
      className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)] p-[var(--nession-shell-space-4)]"
    >
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <Badge variant="outline" className="border-destructive/40 text-destructive">
          Removed · rev {committedRemoval.committed_revision}
        </Badge>
      </div>

      <section
        data-testid="removal-committed-banner"
        className={cn(
          'rounded-[var(--nession-radius-surface)] border border-border bg-muted/50 p-[var(--nession-shell-space-4)] text-foreground',
          chromeSansRole('secondary'),
        )}
      >
        <p className={chromeSansRole('body')}>
          {label} removed from the Server registry (committed revision{' '}
          <span className="tabular-nums">{committedRemoval.committed_revision}</span>, fenced
          through generation{' '}
          <span className="tabular-nums">{committedRemoval.fenced_through_generation}</span>
          {committedRemoval.replayed ? ' · idempotent replay' : ''}).
        </p>
        <p className="mt-[var(--nession-shell-space-2)] text-muted-foreground">
          Remote host processes, files, and credentials were not modified. Historical conversations
          and event records retain their stable identity snapshot.
        </p>
      </section>

      <FactGroup title="Tombstone & Re-enrollment">
        <FactRow label="Agent ID" value={committedRemoval.agent_id} mono />
        <FactRow
          label="Committed revision"
          value={String(committedRemoval.committed_revision)}
          mono
        />
        <FactRow
          label="Fenced generation"
          value={`≤ ${committedRemoval.fenced_through_generation}`}
          mono
        />
        <FactRow label="Re-enrollment" value="Explicit authenticated re-enrollment required" />
      </FactGroup>
    </div>
  );
}

function AgentRemovalPreviewBody({
  loadingPreview,
  preview,
}: {
  loadingPreview: boolean;
  preview: AgentRemovePreviewResponse | null;
}) {
  if (loadingPreview && !preview) {
    return (
      <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
        Checking live references and removal eligibility…
      </p>
    );
  }
  if (preview?.permitted) {
    return (
      <ul
        className={cn(
          'flex list-disc flex-col gap-[var(--nession-shell-space-1)] pl-[var(--nession-shell-space-4)] text-muted-foreground',
          chromeSansRole('secondary'),
        )}
      >
        <li>
          <strong className={cn('text-foreground', chromeSansRole('body'))}>
            Server registry only:
          </strong>{' '}
          {preview.scope_summary}
        </li>
        <li>
          <strong className={cn('text-foreground', chromeSansRole('body'))}>
            Durable tombstone:
          </strong>{' '}
          fences connectivity generation ≤ {preview.connectivity_generation}; explicit authenticated
          re-enrollment is required before this ID can register again.
        </li>
      </ul>
    );
  }
  if (preview && preview.blockers.length > 0) {
    return (
      <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
        <p className={chromeSansRole('secondary')}>
          <strong>{preview.blockers.length}</strong> blocker(s) prevent removal (no force or cascade
          delete in P0):
        </p>
        <ul
          data-testid="removal-blocker-list"
          className="flex flex-col gap-[var(--nession-shell-space-2)]"
        >
          {preview.blockers.map((blocker, idx) => (
            <li
              key={`${blocker.kind}-${blocker.ref_id ?? idx}`}
              className="rounded-[var(--nession-radius-control)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]"
            >
              <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
                <span className={cn('text-foreground', chromeSansRole('body'))}>
                  {blocker.display_name}
                </span>
                <Badge variant="outline">{blockerKindLabel(blocker.kind)}</Badge>
              </div>
              <p
                className={cn(
                  'mt-[var(--nession-shell-space-1)] text-muted-foreground',
                  chromeSansRole('caption'),
                )}
              >
                {blocker.remediation}
              </p>
            </li>
          ))}
        </ul>
      </div>
    );
  }
  return null;
}

function AgentRemovalPanel({
  name,
  preview,
  loadingPreview,
  submitting,
  error,
  onRefresh,
  onCancel,
  onConfirm,
}: {
  name: string;
  preview: AgentRemovePreviewResponse | null;
  loadingPreview: boolean;
  submitting: boolean;
  error: string | null;
  onRefresh: () => void;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <section
      data-testid="agent-removal-panel"
      aria-label="Registry removal preview"
      className={cn(
        'flex min-w-0 flex-col gap-[var(--nession-shell-space-3)] rounded-[var(--nession-radius-surface)] border p-[var(--nession-shell-space-4)]',
        preview?.permitted ? 'border-destructive/40' : 'border-warning/40',
      )}
    >
      <div className="flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-2)]">
        <div className="min-w-0">
          <h3 className={chromeSansRole('secondary')}>
            {preview?.permitted
              ? `Confirm registry removal: ${name}`
              : `Removal preview: ${name}`}
          </h3>
          {preview ? (
            <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>
              agent_id={preview.agent_id} · rev={preview.registry_revision} · conn_gen=
              {preview.connectivity_generation}
            </p>
          ) : null}
        </div>
        <Button
          type="button"
          variant="outline"
          size="sm"
          disabled={loadingPreview || submitting}
          onClick={onRefresh}
        >
          <RefreshCw aria-hidden />
          Refresh preview
        </Button>
      </div>

      {error ? (
        <div
          role="alert"
          data-testid="removal-error-alert"
          className={cn(
            'rounded-[var(--nession-radius-control)] border border-destructive/40 bg-destructive/10 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)] text-destructive',
            chromeSansRole('secondary'),
          )}
        >
          {error}
        </div>
      ) : null}

      <AgentRemovalPreviewBody loadingPreview={loadingPreview} preview={preview} />

      <div className="flex flex-wrap items-center justify-end gap-[var(--nession-shell-space-2)]">
        <Button type="button" variant="outline" size="sm" disabled={submitting} onClick={onCancel}>
          Cancel
        </Button>
        <Button
          type="button"
          variant="destructive"
          size="sm"
          data-testid="btn-confirm-remove"
          disabled={!preview || !preview.permitted || loadingPreview || submitting}
          onClick={onConfirm}
        >
          {submitting ? 'Removing…' : `Remove ${name} from registry`}
        </Button>
      </div>
    </section>
  );
}

function AgentLifecycleFacts({
  agent,
  isStale,
  staleFlag,
  activeCount,
  unconfirmedCount,
}: {
  agent: Agent;
  isStale: boolean;
  staleFlag: boolean;
  activeCount: number;
  unconfirmedCount: number;
}) {
  const protocolNames =
    agent.protocols && agent.protocols !== null ? Object.keys(agent.protocols.protocols) : null;

  return (
    <div className="grid min-w-0 gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
      <FactGroup title="Identity & Connectivity">
        <FactRow label="Agent ID" value={agent.agent_id} mono />
        <FactRow label="Hostname" value={agent.hostname} />
        <FactRow label="Connectivity" value={connectivityLabel(agent, staleFlag)} />
        <FactRow
          label="Last heartbeat"
          value={`${formatRelativeTime(agent.last_heartbeat)}${isStale ? ' · last known' : ''}`}
        />
        <FactRow label="Endpoint" value={`${agent.ip_address}:${agent.port}`} mono />
      </FactGroup>

      <FactGroup title="Platform & Runtime">
        <FactRow label="Operating system" value={agent.metadata?.os_version || 'Unavailable'} />
        <FactRow label="Architecture" value={agent.metadata?.architecture || 'Unavailable'} mono />
        <FactRow
          label="Nession version"
          value={agent.metadata?.nession_version || 'Unavailable'}
          mono
        />
        <FactRow label="tmux version" value={agent.metadata?.tmux_version || 'Unavailable'} mono />
        <FactRow
          label="Sessions summary"
          value={`${activeCount} active · ${unconfirmedCount} unconfirmed`}
        />
      </FactGroup>

      <FactGroup title="Observed Resource Metrics">
        <FactRow label="CPU / Memory / Load" value="Unavailable" testId="metrics-status" muted />
        <FactRow label="Observed at" value="Unavailable" muted />
        <FactRow
          label="Note"
          value="Telemetry pipeline (#4851) not reported for this node."
          muted
        />
      </FactGroup>

      <FactGroup title="Supported Capabilities">
        {protocolNames && protocolNames.length > 0 ? (
          <div className="flex flex-wrap gap-[var(--nession-shell-space-1)]">
            {protocolNames.map((proto) => (
              <Badge key={proto} variant="outline" className={chromeMonoRole('metadata')}>
                {proto}
              </Badge>
            ))}
          </div>
        ) : (
          <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            Unavailable — live protocol manifest is not advertised while offline or unreported.
          </p>
        )}
      </FactGroup>
    </div>
  );
}

function useRemovalPreviewController({
  agentId,
  openRemovalPreview,
  committedRemoval,
  onPreviewRemove,
  onConfirmRemove,
  onCancelRemove,
}: Pick<
  AgentLifecycleDetailProps,
  | 'agentId'
  | 'openRemovalPreview'
  | 'committedRemoval'
  | 'onPreviewRemove'
  | 'onConfirmRemove'
  | 'onCancelRemove'
>) {
  const [previewOpen, setPreviewOpen] = useState(openRemovalPreview);
  const [preview, setPreview] = useState<AgentRemovePreviewResponse | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [idempotencyKey, setIdempotencyKey] = useState<string | null>(null);

  const loadPreview = useCallback(
    async (options?: { preserveError?: boolean }) => {
      setLoadingPreview(true);
      try {
        const next = await onPreviewRemove(agentId);
        setPreview(next);
        setIdempotencyKey(buildIdempotencyKey(next));
        if (!options?.preserveError) {
          setError(null);
        }
      } catch (err) {
        setPreview(null);
        setError(err instanceof Error ? err.message : 'Failed to load removal preview');
      } finally {
        setLoadingPreview(false);
      }
    },
    [agentId, onPreviewRemove],
  );

  useEffect(() => {
    setPreviewOpen(openRemovalPreview);
    if (openRemovalPreview && !committedRemoval) {
      setError(null);
      void loadPreview();
    }
  }, [agentId, openRemovalPreview, committedRemoval, loadPreview]);

  const handleOpenPreview = () => {
    setPreviewOpen(true);
    setError(null);
    void loadPreview();
  };

  const handleCancel = () => {
    setPreviewOpen(false);
    setPreview(null);
    setError(null);
    onCancelRemove();
  };

  const handleConfirm = async () => {
    if (!preview || !preview.permitted || submitting) {
      return;
    }
    const key = idempotencyKey ?? buildIdempotencyKey(preview);
    setSubmitting(true);
    setError(null);
    try {
      await onConfirmRemove({
        agent_id: preview.agent_id,
        expected_revision: preview.registry_revision,
        expected_connectivity_generation: preview.connectivity_generation,
        idempotency_key: key,
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Agent removal failed');
      await loadPreview({ preserveError: true });
    } finally {
      setSubmitting(false);
    }
  };

  return {
    previewOpen,
    preview,
    loadingPreview,
    submitting,
    error,
    loadPreview,
    handleOpenPreview,
    handleCancel,
    handleConfirm,
  };
}

function AgentDetailHeaderBar({
  agent,
  staleFlag,
  isStale,
  disabledReason,
  sessionCount,
  onViewSessions,
  onOpenPreview,
}: {
  agent: Agent;
  staleFlag: boolean;
  isStale: boolean;
  disabledReason: string | null;
  sessionCount: number;
  onViewSessions: (agent: Agent) => void;
  onOpenPreview: () => void;
}) {
  const hasRevision =
    typeof agent.registry_revision === 'number' &&
    typeof agent.connectivity_generation === 'number';
  return (
    <div className="flex flex-wrap items-start justify-between gap-[var(--nession-shell-space-3)]">
      <div className="flex min-w-0 flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <Badge
          variant="outline"
          data-testid="agent-detail-status"
          className={cn(isStale && 'border-warning/40 text-warning')}
        >
          {connectivityLabel(agent, staleFlag)}
        </Badge>
        {hasRevision ? (
          <span className={cn('text-muted-foreground tabular-nums', chromeMonoRole('metadata'))}>
            rev {agent.registry_revision} · gen {agent.connectivity_generation}
          </span>
        ) : null}
      </div>

      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        <Button
          type="button"
          variant="outline"
          size="sm"
          data-testid="agent-detail-view-sessions"
          onClick={() => onViewSessions(agent)}
        >
          View sessions ({sessionCount})
        </Button>
        <Button
          type="button"
          variant="outline"
          size="sm"
          data-testid="agent-detail-remove"
          disabled={disabledReason !== null}
          title={disabledReason ?? 'Preview registry removal'}
          className="text-destructive"
          onClick={onOpenPreview}
        >
          <Trash2 aria-hidden />
          Remove agent
        </Button>
      </div>
    </div>
  );
}

/**
 * Standalone Agent lifecycle details and server-fenced removal surface (#5660).
 *
 * Uses existing Nession semantic tokens and typography roles. Leaves host
 * geometry, scrollports, and single-header Back ownership to its Experience host.
 */
export function AgentLifecycleDetail(props: AgentLifecycleDetailProps) {
  const { agent, agentId, sessions, staleAgentIds, committedRemoval, committedAgentLabel } = props;
  const ctrl = useRemovalPreviewController(props);

  if (committedRemoval && committedRemoval.agent_id === agentId) {
    return (
      <AgentCommittedTombstone
        committedRemoval={committedRemoval}
        label={committedAgentLabel ?? agentId}
      />
    );
  }

  if (!agent) {
    return (
      <div
        data-testid="agent-lifecycle-detail"
        className="flex min-w-0 flex-col gap-[var(--nession-shell-space-3)] p-[var(--nession-shell-space-4)]"
      >
        <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
          Agent <span className={chromeMonoRole('metadata')}>{agentId}</span> is no longer present
          in the active registry.
        </p>
      </div>
    );
  }

  const name = agentDisplayName(agent);
  const staleFlag = staleAgentIds.includes(agent.agent_id);
  const isStale = agent.status !== 'online' || staleFlag;
  const disabledReason = removalDisabledReason(agent, staleFlag);
  const agentSessions = sessions.filter((s) => s.agent_id === agent.agent_id);
  const activeCount = agentSessions.filter((s) => s.status === 'active').length;

  return (
    <div
      data-testid="agent-lifecycle-detail"
      className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)] p-[var(--nession-shell-space-4)]"
    >
      <AgentDetailHeaderBar
        agent={agent}
        staleFlag={staleFlag}
        isStale={isStale}
        disabledReason={disabledReason}
        sessionCount={agentSessions.length}
        onViewSessions={props.onViewSessions}
        onOpenPreview={() => ctrl.handleOpenPreview()}
      />

      {isStale ? (
        <div
          data-testid="stale-snapshot-notice"
          className={cn(
            'rounded-[var(--nession-radius-control)] border border-warning/30 bg-muted/60 px-[var(--nession-shell-space-3)] py-[var(--nession-shell-space-2)]',
            chromeSansRole('secondary'),
          )}
        >
          <strong className={cn('text-warning', chromeSansRole('body'))}>
            Last-known snapshot (stale):
          </strong>{' '}
          {name} is currently {connectivityLabel(agent, staleFlag)}. Last heartbeat{' '}
          {formatRelativeTime(agent.last_heartbeat)}. Registry removal does not prove remote
          processes stopped.
        </div>
      ) : null}

      {disabledReason ? (
        <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>{disabledReason}</p>
      ) : null}

      {ctrl.previewOpen ? (
        <AgentRemovalPanel
          name={name}
          preview={ctrl.preview}
          loadingPreview={ctrl.loadingPreview}
          submitting={ctrl.submitting}
          error={ctrl.error}
          onRefresh={() => {
            void ctrl.loadPreview();
          }}
          onCancel={ctrl.handleCancel}
          onConfirm={() => {
            void ctrl.handleConfirm();
          }}
        />
      ) : null}

      <AgentLifecycleFacts
        agent={agent}
        isStale={isStale}
        staleFlag={staleFlag}
        activeCount={activeCount}
        unconfirmedCount={agentSessions.length - activeCount}
      />

      {props.telemetrySlot}
    </div>
  );
}

function FactGroup({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="flex min-w-0 flex-col gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] bg-muted/50 p-[var(--nession-shell-space-3)]">
      <h3 className={cn('text-muted-foreground', chromeLabelRole('metadata'))}>{title}</h3>
      <dl className="flex min-w-0 flex-col gap-[var(--nession-shell-space-1)]">{children}</dl>
    </section>
  );
}

function FactRow({
  label,
  value,
  mono = false,
  muted = false,
  testId,
}: {
  label: string;
  value: string;
  mono?: boolean;
  muted?: boolean;
  testId?: string;
}) {
  return (
    <div className="flex min-w-0 items-baseline justify-between gap-[var(--nession-shell-space-3)]">
      <dt className={cn('shrink-0 text-muted-foreground', chromeLabelRole('metadata'))}>{label}</dt>
      <dd
        data-testid={testId}
        className={cn(
          'min-w-0 break-words text-right',
          mono ? chromeMonoRole('metadata') : chromeSansRole('caption'),
          (muted || value === 'Unavailable') && 'text-muted-foreground',
        )}
      >
        {value}
      </dd>
    </div>
  );
}
