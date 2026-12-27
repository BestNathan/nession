import { useCallback, useEffect, useState } from 'react';
import {
  telemetryApi,
  type TelemetryConfigUpdatePayload,
  type TelemetryHistoryResponsePayload,
  type TelemetryPreviewResponsePayload,
  type TelemetrySnapshotResponsePayload,
  type TelemetryStatusResponsePayload,
  type TelemetryTestDestinationResponsePayload,
} from '../TelemetryPlugin';
import type { TelemetryConfigDocDraft } from '../model';

export interface TelemetryState {
  loading: boolean;
  error: string | null;
  status: TelemetryStatusResponsePayload | null;
  config: TelemetryConfigDocDraft | null;
  preview: TelemetryPreviewResponsePayload | null;
  snapshot: TelemetrySnapshotResponsePayload | null;
  history: TelemetryHistoryResponsePayload | null;
  probeResult: TelemetryTestDestinationResponsePayload | null;
  saving: boolean;
  refresh: () => Promise<void>;
  refreshSnapshot: (nodeId?: string) => Promise<void>;
  requestPreview: (doc: TelemetryConfigDocDraft, nodeId?: string, policyId?: string) => Promise<TelemetryPreviewResponsePayload | null>;
  saveConfig: (payload: TelemetryConfigUpdatePayload) => Promise<boolean>;
  testDestination: (destId: string, destination: unknown, authRefId?: string) => Promise<TelemetryTestDestinationResponsePayload | null>;
}

export function useTelemetry(targetNodeId?: string): TelemetryState {
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [status, setStatus] = useState<TelemetryStatusResponsePayload | null>(null);
  const [config, setConfig] = useState<TelemetryConfigDocDraft | null>(null);
  const [preview, setPreview] = useState<TelemetryPreviewResponsePayload | null>(null);
  const [snapshot, setSnapshot] = useState<TelemetrySnapshotResponsePayload | null>(null);
  const [history, setHistory] = useState<TelemetryHistoryResponsePayload | null>(null);
  const [probeResult, setProbeResult] = useState<TelemetryTestDestinationResponsePayload | null>(null);
  const [saving, setSaving] = useState(false);

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [st, cfg, snap, hist] = await Promise.all([
        telemetryApi.status(),
        telemetryApi.getConfig(),
        telemetryApi.snapshot(targetNodeId),
        telemetryApi.history(25),
      ]);
      const parsedDoc = (cfg.document ?? null) as TelemetryConfigDocDraft | null;
      setStatus(st);
      setConfig(parsedDoc);
      setSnapshot(snap);
      setHistory(hist);
      if (parsedDoc) {
        setPreview(await telemetryApi.preview({ document: parsedDoc, node_id: targetNodeId ?? null }));
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to load telemetry state');
    } finally {
      setLoading(false);
    }
  }, [targetNodeId]);

  const refreshSnapshot = useCallback(async (nodeId?: string) => {
    try {
      setSnapshot(await telemetryApi.snapshot(nodeId ?? targetNodeId));
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to refresh live snapshot');
    }
  }, [targetNodeId]);

  const requestPreview = useCallback(async (doc: TelemetryConfigDocDraft, nodeId?: string, policyId?: string) => {
    try {
      const pv = await telemetryApi.preview({ document: doc, node_id: nodeId ?? targetNodeId ?? null, policy_id: policyId ?? null });
      setPreview(pv);
      return pv;
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to compute route preview');
      return null;
    }
  }, [targetNodeId]);

  const saveConfig = useCallback(async (payload: TelemetryConfigUpdatePayload) => {
    setSaving(true);
    setError(null);
    try {
      const res = await telemetryApi.updateConfig(payload);
      if (!res.ok) {
        setError(res.error ?? 'Failed to apply telemetry configuration');
        return false;
      }
      await refresh();
      return true;
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Failed to save telemetry configuration');
      return false;
    } finally {
      setSaving(false);
    }
  }, [refresh]);

  const testDestination = useCallback(async (destId: string, destination: unknown, authRefId?: string) => {
    try {
      const res = await telemetryApi.testDestination({ destination_id: destId, destination, auth_ref_id: authRefId ?? null });
      setProbeResult(res);
      return res;
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Destination probe failed');
      return null;
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  return { loading, error, status, config, preview, snapshot, history, probeResult, saving, refresh, refreshSnapshot, requestPreview, saveConfig, testDestination };
}
