import { useEffect, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import {
  telemetryApi,
  TelemetryConsole,
  type TelemetryConfigDocDraft,
} from '@/capabilities/telemetry';
import type { PluginSurface } from '@/platform/socket/types';

const CLASSES = [
  { id: 'runtime', display_name: 'Runtime', description: 'Platform operational state and performance signals.' },
  { id: 'business', display_name: 'Business', description: 'Durable workload and engineering efficiency facts.' },
];

const INITIAL_DOC: TelemetryConfigDocDraft = {
  revision: 3,
  enabled: true,
  policies: {
    'default-runtime': {
      id: 'default-runtime',
      name: 'Default Runtime (Local + Alloy)',
      revision: 1,
      enabled: true,
      local_snapshot: true,
      interval: { secs: 30, nanos: 0 },
      delivery: 'best_effort',
      temporality: 'cumulative',
      signals: { metrics: true, logs: true, traces: false },
      destinations: ['alloy-main'],
    },
    'default-business': {
      id: 'default-business',
      name: 'Default Business (Durable)',
      revision: 1,
      enabled: true,
      local_snapshot: false,
      interval: { secs: 60, nanos: 0 },
      delivery: 'durable',
      temporality: 'cumulative',
      signals: { metrics: false, logs: true, traces: false },
      destinations: ['server-sqlite'],
    },
    'agent-override': {
      id: 'agent-override',
      name: 'Agent B Fast Override',
      revision: 2,
      enabled: true,
      local_snapshot: true,
      interval: { secs: 10, nanos: 0 },
      delivery: 'best_effort',
      temporality: 'cumulative',
      signals: { metrics: true, logs: true, traces: false },
      destinations: ['alloy-main'],
    },
  },
  destinations: {
    'alloy-main': {
      id: 'alloy-main',
      display_name: 'Alloy Main Collector',
      kind: {
        kind: 'otlp_http',
        endpoint: 'https://collector.example.com:4318',
        allow_insecure_loopback: false,
        auth_ref: { ref_id: 'dest-alloy-main-auth', scheme: 'bearer', configured: true },
        signals: { metrics: true, logs: true, traces: false },
        temporality: 'cumulative',
        durable_spool: false,
      },
    },
    'server-sqlite': {
      id: 'server-sqlite',
      display_name: 'Server SQLite Ledger',
      kind: {
        kind: 'sqlite',
        signals: { metrics: false, logs: true, traces: false },
        retention_secs: 604800,
        max_bytes: 268435456,
        max_metric_snapshots: 5000,
        enable_metric_snapshots: false,
      },
    },
  },
  global_bindings: {
    runtime: 'default-runtime',
    business: 'default-business',
  },
  node_overrides: {
    'agent-b': {
      bindings: { runtime: { mode: 'override', policy_id: 'agent-override' } },
      destination_overrides: {},
    },
  },
};

function buildStatus(doc: TelemetryConfigDocDraft) {
  return {
    enabled: doc.enabled,
    desired_revision: doc.revision,
    applied_revision: doc.revision,
    snapshot_quality: 'available',
    history_available: true,
    ingest_mode: 'store_and_forward',
    classes: CLASSES,
    destinations: [
      {
        id: 'alloy-main',
        kind: 'otlp_http',
        sanitized_endpoint: 'https://collector.example.com:4318',
        queue_depth: 2,
        queue_high_water: 8,
        exported_batches: 14,
        exported_items: 120,
        dropped_items: 0,
        retry_count: 0,
        timeout_count: 0,
      },
    ],
    nodes: [
      { node_id: 'server', desired_revision: doc.revision, applied_revision: doc.revision, sync_state: 'applied' },
      { node_id: 'agent-a', desired_revision: doc.revision, applied_revision: doc.revision, sync_state: 'pending' },
      { node_id: 'agent-b', desired_revision: doc.revision, applied_revision: doc.revision - 1, sync_state: 'error', last_error: 'last update rejected; retained rev 2' },
    ],
    retention: { ledger_count: 42, quarantine_count: 1, outbox_pending_count: 3, metric_snapshot_count: 18, gap_count: 0 },
  };
}

function buildPreview(doc: TelemetryConfigDocDraft, nodeId: string) {
  const bindings = ['runtime', 'business'].map((cls) => {
    const ov = doc.node_overrides[nodeId]?.bindings[cls];
    const pid = ov?.mode === 'override' && ov.policy_id ? ov.policy_id : doc.global_bindings[cls];
    const pol = doc.policies[pid];
    return {
      class_id: cls,
      policy_id: pid,
      policy_name: pol?.name ?? pid,
      source: ov?.mode === 'override' ? 'overridden' : 'inherited',
      enabled: doc.enabled && Boolean(pol?.enabled),
      delivery: pol?.delivery ?? 'best_effort',
      interval_ms: (pol?.interval.secs ?? 30) * 1000,
      destinations: pol?.destinations ?? [],
    };
  });
  const conflict = nodeId === 'conflict-node';
  return {
    valid: !conflict,
    conflicts: conflict ? ['incompatible scope_filter targeting destination alloy-main'] : [],
    preview: {
      generation: 7,
      enabled: doc.enabled,
      bindings,
      destinations: [
        {
          destination_id: 'alloy-main',
          kind: 'otlp_http',
          sanitized_endpoint: 'https://collector.example.com:4318',
          effective_interval: { secs: nodeId === 'agent-b' ? 10 : 30, nanos: 0 },
          effective_delivery: 'best_effort',
          scopes: ['nession.ws.runtime'],
          classes: ['runtime'],
          reason: `compiled for ${nodeId} with shortest compatible interval`,
        },
      ],
    },
  };
}

function makeFixtureSurface(): PluginSurface {
  let currentDoc = JSON.parse(JSON.stringify(INITIAL_DOC)) as TelemetryConfigDocDraft;
  return {
    async request<T>(msgType: string, payload: unknown): Promise<T> {
      const p = (payload ?? {}) as Record<string, unknown>;
      switch (msgType) {
        case 'server.telemetry.status':
          return buildStatus(currentDoc) as T;
        case 'server.telemetry.config.get':
          return { revision: currentDoc.revision, document: currentDoc, classes: CLASSES } as T;
        case 'server.telemetry.config.update':
          currentDoc = { ...(p.document as TelemetryConfigDocDraft), revision: currentDoc.revision + 1 };
          return { ok: true, revision: currentDoc.revision, applied_revision: currentDoc.revision, nodes: [] } as T;
        case 'server.telemetry.preview':
          return buildPreview(
            (p.document as TelemetryConfigDocDraft | undefined) ?? currentDoc,
            typeof p.node_id === 'string' ? p.node_id : 'server',
          ) as T;
        case 'server.telemetry.test-destination':
          return { ok: true, sanitized_endpoint: 'https://collector.example.com:4318/v1/metrics', status_code: 200, latency_ms: 14, message: 'reachable and accepted empty OTLP probe' } as T;
        case 'server.telemetry.snapshot':
          return {
            node_id: typeof p.agent_id === 'string' ? p.agent_id : 'server',
            quality: 'available',
            generation: 4,
            age_ms: 120,
            collected_at_ms: Date.now(),
            truncated: false,
            metrics: [
              { scope: 'nession.ws.runtime', name: 'ws_connection_active', unit: '', data: { type: 'gauge', points: [{ attributes: [], value: 0 }] } },
              { scope: 'nession.ws.runtime', name: 'ws_connection_attempts', unit: '1', data: { type: 'sum', points: [{ attributes: [], value: 12 }] } },
            ],
          } as T;
        default:
          return {
            history_available: true,
            events: [],
            usage_summary: { claude_code: [1200, 350, 4] },
            retention: { ledger_count: 42, quarantine_count: 1, outbox_pending_count: 3, metric_snapshot_count: 18, gap_count: 0 },
          } as T;
      }
    },
    connectionState: 'connected',
    send: () => {},
    subscribe: () => () => {},
    onBinary: () => () => {},
    waitForConnection: async () => {},
    onConnectionStateChange: () => () => {},
    protocols: { resolve: () => undefined, versionsOf: () => [], has: () => false, all: () => [] } as unknown as PluginSurface['protocols'],
  };
}

export function FixtureTelemetry() {
  const [searchParams] = useSearchParams();
  const nodeId = searchParams.get('node') ?? undefined;
  const [ready, setReady] = useState(false);
  useEffect(() => {
    const uninstall = telemetryApi.install(makeFixtureSurface());
    setReady(true);
    return () => {
      uninstall();
    };
  }, []);
  return (
    <div className="mx-auto flex w-full max-w-4xl flex-col p-[var(--nession-shell-space-4)]">
      {ready ? (
        <TelemetryConsole
          key={nodeId ?? 'server'}
          targetNodeId={nodeId}
          title={nodeId ? `Telemetry · ${nodeId}` : 'Server Telemetry'}
        />
      ) : null}
    </div>
  );
}
