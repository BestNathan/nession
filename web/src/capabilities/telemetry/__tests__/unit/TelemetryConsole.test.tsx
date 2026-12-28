// @vitest-environment jsdom
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { telemetryApi } from '../../TelemetryPlugin';
import { TelemetryConsole } from '../../components/TelemetryConsole';
import {
  findDestinationReferences,
  findPolicyReferences,
  formatInterval,
  sanitizeDisplayEndpoint,
  type TelemetryConfigDocDraft,
} from '../../model';
import type { PluginSurface } from '@/platform/socket/types';

const BASE_DOC: TelemetryConfigDocDraft = {
  revision: 2,
  enabled: true,
  policies: {
    'default-runtime': {
      id: 'default-runtime',
      name: 'Default Runtime',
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
      name: 'Default Business',
      revision: 1,
      enabled: false,
      local_snapshot: false,
      interval: { secs: 60, nanos: 0 },
      delivery: 'best_effort',
      temporality: 'cumulative',
      signals: { metrics: false, logs: true, traces: false },
      destinations: [],
    },
    unused: {
      id: 'unused',
      name: 'Unused Policy',
      revision: 1,
      enabled: false,
      local_snapshot: false,
      interval: { secs: 60, nanos: 0 },
      delivery: 'best_effort',
      temporality: 'cumulative',
      signals: { metrics: true, logs: false, traces: false },
      destinations: [],
    },
  },
  destinations: {
    'alloy-main': {
      id: 'alloy-main',
      display_name: 'Alloy Main',
      kind: {
        kind: 'otlp_http',
        endpoint: 'https://user:pass@collector.example.com:4318/otlp?token=secret',
        allow_insecure_loopback: false,
        auth_ref: { ref_id: 'ref-1', scheme: 'bearer', configured: true },
        signals: { metrics: true, logs: true, traces: false },
        temporality: 'cumulative',
        durable_spool: false,
      },
    },
  },
  global_bindings: {
    runtime: 'default-runtime',
    business: 'default-business',
  },
  node_overrides: {
    'agent-b': {
      bindings: {
        runtime: { mode: 'override', policy_id: 'unused' },
      },
      destination_overrides: {},
    },
  },
};

describe('telemetry model helpers', () => {
  it('formats intervals and redacts endpoint credentials/queries', () => {
    expect(formatInterval({ secs: 30, nanos: 0 })).toBe('30s');
    expect(formatInterval({ secs: 0, nanos: 250_000_000 })).toBe('250ms');
    expect(
      sanitizeDisplayEndpoint('https://user:secret@collector.example.com:4318/otlp/?token=abc#x'),
    ).toBe('https://collector.example.com:4318/otlp');
  });

  it('finds policy and destination references for deletion guards', () => {
    expect(findPolicyReferences(BASE_DOC, 'default-runtime')).toEqual(['global:runtime']);
    expect(findPolicyReferences(BASE_DOC, 'unused')).toEqual(['node:agent-b:runtime']);
    expect(findDestinationReferences(BASE_DOC, 'alloy-main')).toEqual(['policy:default-runtime']);
  });
});

describe('TelemetryConsole', () => {
  let uninstall: (() => void) | undefined;

  beforeEach(() => {
    const surface: PluginSurface = {
      request: vi.fn(async (wire: string) => {
        if (wire === 'server.telemetry.status') {
          return {
            enabled: true,
            desired_revision: 2,
            applied_revision: 2,
            snapshot_quality: 'available',
            history_available: true,
            ingest_mode: 'store_only',
            classes: [
              { id: 'runtime', display_name: 'Runtime', description: 'Runtime signals' },
              { id: 'business', display_name: 'Business', description: 'Business signals' },
            ],
            destinations: [],
            nodes: [
              { node_id: 'server', desired_revision: 2, applied_revision: 2, sync_state: 'applied' },
              { node_id: 'agent-a', desired_revision: 2, applied_revision: 1, sync_state: 'pending' },
            ],
            retention: {
              ledger_count: 10,
              quarantine_count: 0,
              outbox_pending_count: 0,
              metric_snapshot_count: 5,
              gap_count: 0,
            },
          };
        }
        if (wire === 'server.telemetry.config.get') {
          return { revision: 2, document: BASE_DOC, classes: [] };
        }
        if (wire === 'server.telemetry.snapshot') {
          return {
            node_id: 'server',
            quality: 'available',
            generation: 1,
            age_ms: 10,
            truncated: false,
            metrics: [
              {
                scope: 'nession.ws.runtime',
                name: 'ws_connection_active',
                unit: '',
                data: { type: 'gauge', points: [{ attributes: [], value: 0 }] },
              },
            ],
          };
        }
        if (wire === 'server.telemetry.preview') {
          return {
            valid: false,
            conflicts: ['incompatible scope_filter targeting alloy-main'],
            preview: { generation: 1, enabled: true, bindings: [], destinations: [] },
          };
        }
        if (wire === 'server.telemetry.test-destination') {
          return {
            ok: true,
            sanitized_endpoint: 'https://collector.example.com:4318/v1/metrics',
            status_code: 200,
            latency_ms: 14,
            message: 'reachable',
          };
        }
        return {
          history_available: true,
          events: [],
          usage_summary: {},
          retention: {
            ledger_count: 10,
            quarantine_count: 0,
            outbox_pending_count: 0,
            metric_snapshot_count: 5,
            gap_count: 0,
          },
        };
      }) as PluginSurface['request'],
      connectionState: 'connected',
      send: () => {},
      subscribe: () => () => {},
      onBinary: () => () => {},
      waitForConnection: async () => {},
      onConnectionStateChange: () => () => {},
      protocols: { resolve: () => undefined, versionsOf: () => [], has: () => false, all: () => [] } as unknown as PluginSurface['protocols'],
    };
    uninstall = telemetryApi.install(surface);
  });

  afterEach(() => {
    uninstall?.();
  });

  it('renders conflict alert, node sync badges, deletion guard, and redacted auth', async () => {
    const user = userEvent.setup();
    render(<TelemetryConsole />);

    await waitFor(() => {
      expect(screen.getByTestId('telemetry-conflict-item').textContent).toContain(
        'incompatible scope_filter targeting alloy-main',
      );
    });
    expect(screen.getByTestId('telemetry-node-server').textContent).toContain('Applied');
    expect(screen.getByTestId('telemetry-node-agent-a').textContent).toContain('Pending');

    await user.click(screen.getByTestId('telemetry-tab-policies'));
    await user.click(screen.getByTestId('telemetry-delete-policy-default-runtime'));
    expect(screen.getByTestId('telemetry-error-banner').textContent).toContain(
      'Cannot delete policy "default-runtime"',
    );

    await user.click(screen.getByTestId('telemetry-tab-destinations'));
    expect(screen.getByTestId('telemetry-dest-alloy-main').textContent).toContain('[REDACTED]');
    expect(screen.getByTestId('telemetry-dest-alloy-main').textContent).not.toContain('token=secret');
    await user.click(screen.getByTestId('telemetry-test-dest-alloy-main'));
    await waitFor(() => {
      expect(screen.getByTestId('telemetry-probe-result').textContent).toContain('HTTP 200');
      expect(screen.getByTestId('telemetry-probe-result').textContent).toContain('14ms');
    });

    await user.click(screen.getByTestId('telemetry-tab-live'));
    expect(screen.getByTestId('telemetry-live-metrics').textContent).toContain('ws_connection_active');
  });
});
