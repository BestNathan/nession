export interface TelemetryPolicyDraft {
  id: string;
  name: string;
  revision: number;
  enabled: boolean;
  local_snapshot: boolean;
  interval: { secs: number; nanos: number };
  delivery: 'best_effort' | 'durable';
  temporality: 'cumulative' | 'delta';
  signals: { metrics: boolean; logs: boolean; traces: boolean };
  destinations: string[];
  scope_filter?: string[] | null;
}

export interface TelemetryAuthRefDraft {
  ref_id: string;
  scheme: string;
  header_name?: string | null;
  configured: boolean;
}

export interface TelemetryDestinationDraft {
  id: string;
  display_name: string;
  kind:
    | { kind: 'memory'; max_entries: number }
    | {
        kind: 'otlp_http';
        endpoint: string;
        allow_insecure_loopback: boolean;
        auth_ref?: TelemetryAuthRefDraft | null;
        signals: { metrics: boolean; logs: boolean; traces: boolean };
        temporality: 'cumulative' | 'delta';
        durable_spool: boolean;
      }
    | {
        kind: 'sqlite';
        signals: { metrics: boolean; logs: boolean; traces: boolean };
        retention_secs: number;
        max_bytes: number;
        max_metric_snapshots: number;
        enable_metric_snapshots: boolean;
      };
}

export interface TelemetryBindingOverrideDraft {
  mode: 'inherit' | 'override';
  policy_id?: string;
}

export interface TelemetryConfigDocDraft {
  revision: number;
  enabled: boolean;
  policies: Record<string, TelemetryPolicyDraft>;
  destinations: Record<string, TelemetryDestinationDraft>;
  global_bindings: Record<string, string>;
  node_overrides: Record<
    string,
    {
      bindings: Record<string, TelemetryBindingOverrideDraft>;
      destination_overrides: Record<string, string>;
    }
  >;
}

export interface TelemetryPreviewData {
  generation: number;
  enabled: boolean;
  bindings?: Array<{
    class_id: string;
    policy_id: string;
    policy_name: string;
    source: string;
    enabled: boolean;
    delivery: string;
    interval_ms: number;
    destinations: string[];
  }>;
  destinations?: Array<{
    destination_id: string;
    kind: string;
    sanitized_endpoint?: string | null;
    effective_interval: { secs: number; nanos: number };
    effective_delivery: string;
    scopes: string[];
    classes: string[];
    reason: string;
  }>;
}

export interface TelemetrySnapshotMetric {
  scope: string;
  name: string;
  unit: string;
  data: {
    type: 'sum' | 'gauge' | 'histogram';
    points: Array<{
      attributes: Array<[string, string]>;
      value?: number;
      count?: number;
      sum?: number;
    }>;
  };
}

export function formatInterval(interval: { secs: number; nanos: number }): string {
  const ms = interval.secs * 1000 + Math.round(interval.nanos / 1_000_000);
  if (ms >= 1000 && ms % 1000 === 0) {
    return `${ms / 1000}s`;
  }
  return `${ms}ms`;
}

export function sanitizeDisplayEndpoint(endpoint: string): string {
  try {
    const parsed = new URL(endpoint);
    const path = parsed.pathname === '/' ? '' : parsed.pathname.replace(/\/+$/, '');
    return `${parsed.protocol}//${parsed.host}${path}`;
  } catch {
    return '[invalid endpoint]';
  }
}

export function findPolicyReferences(doc: TelemetryConfigDocDraft, policyId: string): string[] {
  const refs: string[] = [];
  for (const [cls, pid] of Object.entries(doc.global_bindings)) {
    if (pid === policyId) {
      refs.push(`global:${cls}`);
    }
  }
  for (const [nodeId, ov] of Object.entries(doc.node_overrides)) {
    for (const [cls, binding] of Object.entries(ov.bindings)) {
      if (binding.mode === 'override' && binding.policy_id === policyId) {
        refs.push(`node:${nodeId}:${cls}`);
      }
    }
  }
  return refs;
}

export function findDestinationReferences(doc: TelemetryConfigDocDraft, destId: string): string[] {
  const refs: string[] = [];
  for (const [pid, policy] of Object.entries(doc.policies)) {
    if (policy.destinations.includes(destId)) {
      refs.push(`policy:${pid}`);
    }
  }
  for (const [nodeId, ov] of Object.entries(doc.node_overrides)) {
    for (const [fromId, toId] of Object.entries(ov.destination_overrides)) {
      if (fromId === destId || toId === destId) {
        refs.push(`node:${nodeId}`);
      }
    }
  }
  return refs;
}

export function syncStateLabel(state: string): string {
  switch (state) {
    case 'applied':
      return 'Applied';
    case 'pending':
      return 'Pending';
    case 'offline':
      return 'Offline';
    case 'error':
      return 'Error';
    case 'unsupported':
      return 'Unsupported';
    default:
      return state;
  }
}
