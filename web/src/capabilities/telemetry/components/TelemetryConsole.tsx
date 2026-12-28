import { useState } from 'react';
import { RefreshCw, ShieldAlert, CheckCircle2, Trash2, Plus, Plug } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { cn } from '@/shared/lib/utils';
import { chromeLabelRole, chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import { useTelemetry, type TelemetryState } from '../hooks/useTelemetry';
import {
  findDestinationReferences,
  findPolicyReferences,
  formatInterval,
  sanitizeDisplayEndpoint,
  syncStateLabel,
  type TelemetryConfigDocDraft,
  type TelemetryDestinationDraft,
  type TelemetryPolicyDraft,
  type TelemetryPreviewData,
  type TelemetrySnapshotMetric,
} from '../model';

export interface TelemetryConsoleProps {
  /** When set, scopes bindings preview and live snapshot to this Agent node. */
  targetNodeId?: string;
  title?: string;
}

/**
 * Contextual Telemetry Capability console (#4851).
 */
export function TelemetryConsole({ targetNodeId, title }: TelemetryConsoleProps) {
  const tel = useTelemetry(targetNodeId);
  const [guardError, setGuardError] = useState<string | null>(null);
  const doc = tel.config;
  const status = tel.status;
  const preview = (tel.preview?.preview ?? null) as TelemetryPreviewData | null;
  const conflicts = tel.preview?.conflicts ?? [];

  const handleToggleEnabled = () => {
    if (doc) {
      void tel.saveConfig({ expected_revision: doc.revision, document: { ...doc, enabled: !doc.enabled }, secrets: [] });
    }
  };

  return (
    <div data-testid="telemetry-console" className="flex min-w-0 flex-col gap-[var(--nession-shell-space-4)]">
      <TelemetryHeader
        title={title ?? (targetNodeId ? `Telemetry · ${targetNodeId}` : 'Server Telemetry')}
        tel={tel}
        onToggleEnabled={handleToggleEnabled}
      />
      <TelemetryAlertBanner guardError={guardError} error={tel.error} conflicts={conflicts} />
      <Tabs defaultValue="overview" className="min-w-0">
        <TabsList className="flex w-full flex-wrap justify-start">
          <TabsTrigger value="overview" data-testid="telemetry-tab-overview">Overview</TabsTrigger>
          <TabsTrigger value="live" data-testid="telemetry-tab-live">Live</TabsTrigger>
          <TabsTrigger value="bindings" data-testid="telemetry-tab-bindings">Classes</TabsTrigger>
          <TabsTrigger value="policies" data-testid="telemetry-tab-policies">Policies</TabsTrigger>
          <TabsTrigger value="destinations" data-testid="telemetry-tab-destinations">Destinations</TabsTrigger>
        </TabsList>
        <TabsContent value="overview" className="flex flex-col gap-[var(--nession-shell-space-3)] pt-[var(--nession-shell-space-3)]">
          <OverviewTab status={status} />
        </TabsContent>
        <TabsContent value="live" className="flex flex-col gap-[var(--nession-shell-space-3)] pt-[var(--nession-shell-space-3)]">
          <LiveTab tel={tel} targetNodeId={targetNodeId} />
        </TabsContent>
        <TabsContent value="bindings" className="flex flex-col gap-[var(--nession-shell-space-3)] pt-[var(--nession-shell-space-3)]">
          <BindingsTab tel={tel} doc={doc} preview={preview} targetNodeId={targetNodeId} onError={setGuardError} />
        </TabsContent>
        <TabsContent value="policies" className="flex flex-col gap-[var(--nession-shell-space-3)] pt-[var(--nession-shell-space-3)]">
          <PoliciesTab tel={tel} doc={doc} onError={setGuardError} />
        </TabsContent>
        <TabsContent value="destinations" className="flex flex-col gap-[var(--nession-shell-space-3)] pt-[var(--nession-shell-space-3)]">
          <DestinationsTab tel={tel} doc={doc} onError={setGuardError} />
        </TabsContent>
      </Tabs>
    </div>
  );
}

function TelemetryHeader({
  title,
  tel,
  onToggleEnabled,
}: {
  title: string;
  tel: TelemetryState;
  onToggleEnabled: () => void;
}) {
  const { status, config: doc, saving, loading, refresh } = tel;
  return (
    <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
      <div className="min-w-0">
        <h2 className={cn('text-foreground', chromeSansRole('body'))}>{title}</h2>
        {status ? (
          <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>
            desired rev {status.desired_revision} · applied rev {status.applied_revision} · ingest {status.ingest_mode}
          </p>
        ) : null}
      </div>
      <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
        {status ? (
          <Badge data-testid="telemetry-enabled-badge" variant={status.enabled ? 'default' : 'outline'}>
            {status.enabled ? 'Enabled' : 'Disabled'}
          </Badge>
        ) : null}
        {doc ? (
          <Button type="button" size="sm" variant="outline" disabled={saving} data-testid="telemetry-toggle-enabled" onClick={onToggleEnabled}>
            {doc.enabled ? 'Disable' : 'Enable'}
          </Button>
        ) : null}
        <Button type="button" size="sm" variant="outline" disabled={loading} data-testid="telemetry-refresh" onClick={() => { void refresh(); }}>
          <RefreshCw aria-hidden />
          Refresh
        </Button>
      </div>
    </div>
  );
}

function TelemetryAlertBanner({
  guardError,
  error,
  conflicts,
}: {
  guardError: string | null;
  error: string | null;
  conflicts: string[];
}) {
  if (!guardError && !error && conflicts.length === 0) {
    return null;
  }
  return (
    <div
      role="alert"
      data-testid="telemetry-error-banner"
      className={cn(
        'flex items-start gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-destructive/40 bg-destructive/10 p-[var(--nession-shell-space-3)] text-destructive',
        chromeSansRole('secondary'),
      )}
    >
      <ShieldAlert aria-hidden className="size-[length:var(--nession-icon-sm)] shrink-0" />
      <div className="min-w-0">
        {guardError ? <p>{guardError}</p> : null}
        {error ? <p>{error}</p> : null}
        {conflicts.map((c) => (
          <p key={c} data-testid="telemetry-conflict-item">{c}</p>
        ))}
      </div>
    </div>
  );
}

function OverviewTab({ status }: { status: TelemetryState['status'] }) {
  return (
    <>
      <section className="grid min-w-0 gap-[var(--nession-shell-space-3)] sm:grid-cols-2">
        <div className="rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
          <h3 className={cn('text-muted-foreground', chromeLabelRole('metadata'))}>Node Reconciliation</h3>
          <ul data-testid="telemetry-nodes-list" className="mt-[var(--nession-shell-space-2)] flex flex-col gap-[var(--nession-shell-space-2)]">
            {(status?.nodes ?? []).map((node) => (
              <li key={node.node_id} data-testid={`telemetry-node-${node.node_id}`} className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
                <span className={chromeMonoRole('metadata')}>{node.node_id} · rev {node.applied_revision}/{node.desired_revision}</span>
                <Badge variant={node.sync_state === 'applied' ? 'default' : 'outline'}>{syncStateLabel(node.sync_state)}</Badge>
                {node.last_error ? <p className={cn('w-full text-destructive', chromeSansRole('caption'))}>{node.last_error}</p> : null}
              </li>
            ))}
            {(status?.nodes ?? []).length === 0 ? <li className={cn('text-muted-foreground', chromeSansRole('caption'))}>No nodes reconciled yet.</li> : null}
          </ul>
        </div>
        <div className="rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
          <h3 className={cn('text-muted-foreground', chromeLabelRole('metadata'))}>History &amp; Retention</h3>
          <dl className="mt-[var(--nession-shell-space-2)] flex flex-col gap-[var(--nession-shell-space-1)]">
            <div className="flex justify-between gap-[var(--nession-shell-space-2)]"><dt className={cn('text-muted-foreground', chromeSansRole('caption'))}>History store</dt><dd className={chromeSansRole('caption')}>{status?.history_available ? 'Available' : 'Unavailable'}</dd></div>
            <div className="flex justify-between gap-[var(--nession-shell-space-2)]"><dt className={cn('text-muted-foreground', chromeSansRole('caption'))}>Ledger events</dt><dd className={chromeMonoRole('metadata')}>{status?.retention.ledger_count ?? 0}</dd></div>
            <div className="flex justify-between gap-[var(--nession-shell-space-2)]"><dt className={cn('text-muted-foreground', chromeSansRole('caption'))}>Quarantined conflicts</dt><dd className={chromeMonoRole('metadata')}>{status?.retention.quarantine_count ?? 0}</dd></div>
            <div className="flex justify-between gap-[var(--nession-shell-space-2)]"><dt className={cn('text-muted-foreground', chromeSansRole('caption'))}>Pending forward outbox</dt><dd className={chromeMonoRole('metadata')}>{status?.retention.outbox_pending_count ?? 0}</dd></div>
          </dl>
        </div>
      </section>
      <section className="rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
        <h3 className={cn('text-muted-foreground', chromeLabelRole('metadata'))}>Active Sink Health</h3>
        <ul className="mt-[var(--nession-shell-space-2)] flex flex-col gap-[var(--nession-shell-space-2)]">
          {(status?.destinations ?? []).map((d) => (
            <li key={d.id} className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
              <span className={chromeMonoRole('metadata')}>{d.id} ({d.kind}){d.sanitized_endpoint ? ` · ${d.sanitized_endpoint}` : ''}</span>
              <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>
                q={d.queue_depth} · exp={d.exported_items} · drop={d.dropped_items}{d.last_failure_class ? ` · err=${d.last_failure_class}` : ''}
              </span>
            </li>
          ))}
          {(status?.destinations ?? []).length === 0 ? <li className={cn('text-muted-foreground', chromeSansRole('caption'))}>No external sinks configured (safe backend-free mode).</li> : null}
        </ul>
      </section>
    </>
  );
}

function LiveTab({ tel, targetNodeId }: { tel: TelemetryState; targetNodeId?: string }) {
  const metrics = (Array.isArray(tel.snapshot?.metrics) ? tel.snapshot.metrics : []) as TelemetrySnapshotMetric[];
  return (
    <>
      <div className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)]">
        <div className="flex items-center gap-[var(--nession-shell-space-2)]">
          <Badge data-testid="telemetry-snapshot-quality" variant="outline">{tel.snapshot?.quality ?? 'unknown'}</Badge>
          <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>node={tel.snapshot?.node_id ?? 'server'} · gen={tel.snapshot?.generation ?? 0}</span>
        </div>
        <Button type="button" size="sm" variant="outline" data-testid="telemetry-refresh-snapshot" onClick={() => { void tel.refreshSnapshot(targetNodeId); }}>
          <RefreshCw aria-hidden />
          Sample snapshot
        </Button>
      </div>
      {tel.snapshot?.error ? <p className={cn('text-destructive', chromeSansRole('caption'))}>{tel.snapshot.error}</p> : null}
      <div className="rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
        {metrics.length === 0 ? (
          <p data-testid="telemetry-live-empty" className={cn('text-muted-foreground', chromeSansRole('caption'))}>
            No samples available (state: {tel.snapshot?.quality ?? 'unknown'}). Missing is distinct from measured 0.
          </p>
        ) : (
          <ul data-testid="telemetry-live-metrics" className="flex flex-col gap-[var(--nession-shell-space-2)]">
            {metrics.map((m) => (
              <li key={`${m.scope}:${m.name}`} className="flex flex-wrap items-baseline justify-between gap-[var(--nession-shell-space-2)]">
                <span className={chromeMonoRole('metadata')}>{m.name} ({m.scope})</span>
                <span className={chromeMonoRole('metadata')}>
                  {m.data.points.map((p) => (p.value !== undefined ? String(p.value) : `count=${p.count ?? 0}`)).join(', ')} {m.unit}
                </span>
              </li>
            ))}
          </ul>
        )}
      </div>
    </>
  );
}

function BindingsTab({
  tel,
  doc,
  preview,
  targetNodeId,
  onError,
}: {
  tel: TelemetryState;
  doc: TelemetryConfigDocDraft | null;
  preview: TelemetryPreviewData | null;
  targetNodeId?: string;
  onError: (msg: string | null) => void;
}) {
  const bindClass = async (classId: string, policyId: string) => {
    if (!doc) { return; }
    onError(null);
    const next: TelemetryConfigDocDraft = targetNodeId
      ? {
          ...doc,
          node_overrides: {
            ...doc.node_overrides,
            [targetNodeId]: {
              bindings: { ...(doc.node_overrides[targetNodeId]?.bindings ?? {}), [classId]: { mode: 'override', policy_id: policyId } },
              destination_overrides: doc.node_overrides[targetNodeId]?.destination_overrides ?? {},
            },
          },
        }
      : { ...doc, global_bindings: { ...doc.global_bindings, [classId]: policyId } };
    const pv = await tel.requestPreview(next, targetNodeId, policyId);
    if (pv?.valid) {
      await tel.saveConfig({ expected_revision: doc.revision, document: next, secrets: [] });
    }
  };

  const resetInherit = async (classId: string) => {
    if (!doc || !targetNodeId) { return; }
    const existing = doc.node_overrides[targetNodeId];
    if (!existing) { return; }
    onError(null);
    const nextBindings = { ...existing.bindings };
    delete nextBindings[classId];
    await tel.saveConfig({
      expected_revision: doc.revision,
      document: { ...doc, node_overrides: { ...doc.node_overrides, [targetNodeId]: { bindings: nextBindings, destination_overrides: existing.destination_overrides } } },
      secrets: [],
    });
  };

  return (
    <>
      <div className="flex flex-col gap-[var(--nession-shell-space-2)]">
        {(tel.status?.classes ?? []).map((cls) => {
          const isOverride = preview?.bindings?.find((b) => b.class_id === cls.id)?.source === 'overridden';
          const ov = targetNodeId ? doc?.node_overrides[targetNodeId]?.bindings[cls.id] : undefined;
          const activePolicyId = (ov?.mode === 'override' ? ov.policy_id : undefined) ?? doc?.global_bindings[cls.id] ?? '';
          return (
            <div key={cls.id} data-testid={`telemetry-class-row-${cls.id}`} className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
              <div className="min-w-0">
                <div className="flex items-center gap-[var(--nession-shell-space-2)]">
                  <span className={chromeSansRole('body')}>{cls.display_name}</span>
                  <Badge variant="outline" data-testid={`telemetry-class-source-${cls.id}`}>{isOverride ? 'Overridden' : 'Inherited'}</Badge>
                </div>
                <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>{cls.description}</p>
              </div>
              <div className="flex flex-wrap items-center gap-[var(--nession-shell-space-2)]">
                <select
                  aria-label={`Policy for ${cls.id}`}
                  data-testid={`telemetry-bind-select-${cls.id}`}
                  className="rounded-[var(--nession-radius-control)] border border-border bg-background px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-foreground"
                  value={activePolicyId}
                  onChange={(e) => { void bindClass(cls.id, e.target.value); }}
                >
                  {Object.values(doc?.policies ?? {}).map((p) => (
                    <option key={p.id} value={p.id}>{p.name} ({p.id})</option>
                  ))}
                </select>
                {targetNodeId && isOverride ? (
                  <Button type="button" size="sm" variant="outline" data-testid={`telemetry-reset-inherit-${cls.id}`} onClick={() => { void resetInherit(cls.id); }}>Reset</Button>
                ) : null}
              </div>
            </div>
          );
        })}
      </div>
      <section data-testid="telemetry-route-preview" className="rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
        <h3 className={cn('text-muted-foreground', chromeLabelRole('metadata'))}>Compiled Route Preview</h3>
        {(preview?.destinations ?? []).length === 0 ? (
          <p className={cn('mt-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('caption'))}>No active destination routes compiled.</p>
        ) : (
          <ul className="mt-[var(--nession-shell-space-2)] flex flex-col gap-[var(--nession-shell-space-2)]">
            {(preview?.destinations ?? []).map((route) => (
              <li key={route.destination_id} className="flex flex-col gap-[var(--nession-shell-space-1)]">
                <span className={chromeMonoRole('metadata')}>{route.destination_id} · {formatInterval(route.effective_interval)} · {route.effective_delivery}{route.sanitized_endpoint ? ` · ${route.sanitized_endpoint}` : ''}</span>
                <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>{route.reason}</span>
              </li>
            ))}
          </ul>
        )}
      </section>
    </>
  );
}

function PoliciesTab({ tel, doc, onError }: { tel: TelemetryState; doc: TelemetryConfigDocDraft | null; onError: (msg: string | null) => void }) {
  const [newId, setNewId] = useState('');
  const [newName, setNewName] = useState('');

  const addPolicy = async () => {
    if (!doc) { return; }
    const id = newId.trim().toLowerCase();
    const name = newName.trim();
    if (!id || !name) { onError('Policy ID and display name are required.'); return; }
    onError(null);
    const policy: TelemetryPolicyDraft = {
      id, name, revision: 1, enabled: true, local_snapshot: true,
      interval: { secs: 30, nanos: 0 }, delivery: 'best_effort', temporality: 'cumulative',
      signals: { metrics: true, logs: true, traces: false }, destinations: [],
    };
    if (await tel.saveConfig({ expected_revision: doc.revision, document: { ...doc, policies: { ...doc.policies, [id]: policy } }, secrets: [] })) {
      setNewId('');
      setNewName('');
    }
  };

  const deletePolicy = async (policyId: string) => {
    if (!doc) { return; }
    const refs = findPolicyReferences(doc, policyId);
    if (refs.length > 0) { onError(`Cannot delete policy "${policyId}": referenced by ${refs.join(', ')}`); return; }
    onError(null);
    const nextPolicies = { ...doc.policies };
    delete nextPolicies[policyId];
    await tel.saveConfig({ expected_revision: doc.revision, document: { ...doc, policies: nextPolicies }, secrets: [] });
  };

  return (
    <>
      <div className="flex flex-wrap gap-[var(--nession-shell-space-2)]">
        <Input placeholder="policy-id" aria-label="New policy ID" data-testid="telemetry-new-policy-id" value={newId} onChange={(e) => { setNewId(e.target.value); }} className="flex-1" />
        <Input placeholder="Policy name" aria-label="New policy name" data-testid="telemetry-new-policy-name" value={newName} onChange={(e) => { setNewName(e.target.value); }} className="flex-1" />
        <Button type="button" size="sm" data-testid="telemetry-add-policy" onClick={() => { void addPolicy(); }}>
          <Plus aria-hidden />Add policy
        </Button>
      </div>
      <ul data-testid="telemetry-policies-list" className="flex flex-col gap-[var(--nession-shell-space-2)]">
        {Object.values(doc?.policies ?? {}).map((policy) => {
          const refs = doc ? findPolicyReferences(doc, policy.id) : [];
          return (
            <li key={policy.id} data-testid={`telemetry-policy-${policy.id}`} className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
              <div className="min-w-0">
                <p className={chromeSansRole('body')}>{policy.name} <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>({policy.id})</span></p>
                <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>{policy.enabled ? 'Enabled' : 'Disabled'} · {formatInterval(policy.interval)} · {policy.delivery}{refs.length > 0 ? ` · used by ${refs.join(', ')}` : ' · unused'}</p>
              </div>
              <Button type="button" size="sm" variant="outline" data-testid={`telemetry-delete-policy-${policy.id}`} onClick={() => { void deletePolicy(policy.id); }}>
                <Trash2 aria-hidden />Delete
              </Button>
            </li>
          );
        })}
      </ul>
    </>
  );
}

function DestinationsTab({ tel, doc, onError }: { tel: TelemetryState; doc: TelemetryConfigDocDraft | null; onError: (msg: string | null) => void }) {
  const [newId, setNewId] = useState('');
  const [newName, setNewName] = useState('');
  const [newEndpoint, setNewEndpoint] = useState('https://collector.example.com:4318');
  const [newSecret, setNewSecret] = useState('');

  const addDest = async () => {
    if (!doc) { return; }
    const id = newId.trim().toLowerCase();
    const name = newName.trim();
    if (!id || !name) { onError('Destination ID and display name are required.'); return; }
    onError(null);
    const ep = newEndpoint.trim();
    const secretVal = newSecret.trim();
    const refId = secretVal ? `dest-${id}-auth` : null;
    const dest: TelemetryDestinationDraft = {
      id, display_name: name,
      kind: {
        kind: 'otlp_http', endpoint: ep,
        allow_insecure_loopback: ep.startsWith('http://127.0.0.1') || ep.startsWith('http://localhost'),
        auth_ref: refId ? { ref_id: refId, scheme: 'bearer', configured: true } : null,
        signals: { metrics: true, logs: true, traces: false }, temporality: 'cumulative', durable_spool: false,
      },
    };
    if (await tel.saveConfig({ expected_revision: doc.revision, document: { ...doc, destinations: { ...doc.destinations, [id]: dest } }, secrets: refId ? [{ ref_id: refId, scheme: 'bearer', value: secretVal }] : [] })) {
      setNewId('');
      setNewName('');
      setNewSecret('');
    }
  };

  const deleteDest = async (destId: string) => {
    if (!doc) { return; }
    const refs = findDestinationReferences(doc, destId);
    if (refs.length > 0) { onError(`Cannot delete destination "${destId}": referenced by ${refs.join(', ')}`); return; }
    onError(null);
    const nextDests = { ...doc.destinations };
    delete nextDests[destId];
    await tel.saveConfig({ expected_revision: doc.revision, document: { ...doc, destinations: nextDests }, secrets: [] });
  };

  return (
    <>
      <div className="grid min-w-0 gap-[var(--nession-shell-space-2)] sm:grid-cols-2">
        <Input placeholder="dest-id" aria-label="New destination ID" data-testid="telemetry-new-dest-id" value={newId} onChange={(e) => { setNewId(e.target.value); }} />
        <Input placeholder="Destination name" aria-label="New destination name" data-testid="telemetry-new-dest-name" value={newName} onChange={(e) => { setNewName(e.target.value); }} />
        <Input placeholder="https://collector.example.com:4318" aria-label="OTLP endpoint" data-testid="telemetry-new-dest-endpoint" value={newEndpoint} onChange={(e) => { setNewEndpoint(e.target.value); }} />
        <Input type="password" placeholder="Bearer token (write-only, redacted)" aria-label="Bearer token" data-testid="telemetry-new-dest-secret" value={newSecret} onChange={(e) => { setNewSecret(e.target.value); }} />
      </div>
      <div>
        <Button type="button" size="sm" data-testid="telemetry-add-dest" onClick={() => { void addDest(); }}>
          <Plus aria-hidden />Add OTLP destination
        </Button>
      </div>
      {tel.probeResult ? (
        <div data-testid="telemetry-probe-result" className={cn('flex items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-border bg-muted/40 p-[var(--nession-shell-space-2)]', chromeSansRole('caption'))}>
          <CheckCircle2 aria-hidden className="size-[length:var(--nession-icon-sm)] shrink-0" />
          <span>{tel.probeResult.sanitized_endpoint}{typeof tel.probeResult.status_code === 'number' ? ` · HTTP ${tel.probeResult.status_code}` : ''}: {tel.probeResult.message} ({tel.probeResult.latency_ms}ms)</span>
        </div>
      ) : null}
      <ul data-testid="telemetry-destinations-list" className="flex flex-col gap-[var(--nession-shell-space-2)]">
        {Object.values(doc?.destinations ?? {}).map((dest) => {
          const endpoint = dest.kind.kind === 'otlp_http' ? sanitizeDisplayEndpoint(dest.kind.endpoint) : null;
          const authConfigured = dest.kind.kind === 'otlp_http' && Boolean(dest.kind.auth_ref?.configured);
          return (
            <li key={dest.id} data-testid={`telemetry-dest-${dest.id}`} className="flex flex-wrap items-center justify-between gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-surface)] border border-border bg-muted/40 p-[var(--nession-shell-space-3)]">
              <div className="min-w-0">
                <p className={chromeSansRole('body')}>{dest.display_name} <span className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>({dest.id})</span></p>
                <p className={cn('text-muted-foreground', chromeMonoRole('metadata'))}>{dest.kind.kind}{endpoint ? ` · ${endpoint}` : ''}{authConfigured ? ' · auth [REDACTED]' : ''}</p>
              </div>
              <div className="flex items-center gap-[var(--nession-shell-space-2)]">
                {dest.kind.kind === 'otlp_http' ? (
                  <Button type="button" size="sm" variant="outline" data-testid={`telemetry-test-dest-${dest.id}`} onClick={() => { if (dest.kind.kind === 'otlp_http') { void tel.testDestination(dest.id, dest.kind, dest.kind.auth_ref?.ref_id); } }}>
                    <Plug aria-hidden />Test
                  </Button>
                ) : null}
                <Button type="button" size="sm" variant="outline" data-testid={`telemetry-delete-dest-${dest.id}`} onClick={() => { void deleteDest(dest.id); }}>
                  <Trash2 aria-hidden />Delete
                </Button>
              </div>
            </li>
          );
        })}
      </ul>
    </>
  );
}
