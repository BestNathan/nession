import { useState } from 'react';
import {
  mcpConfigApi,
  type McpAdapterId,
  type McpConfigDetail,
  type McpDefinitionInput,
  type McpSharePreview,
} from '../McpConfigPlugin';
import type { McpSessionScope } from './useMcpConfigInventory';

type MutationReply = {
  session_id: string;
  instance_id: string;
  ok: boolean;
  message?: string | null;
  error?: { message: string } | null;
  detail?: McpConfigDetail | null;
};

function useMcpDialogState() {
  const [editorOpen, setEditorOpen] = useState(false);
  const [editTarget, setEditTarget] = useState<McpConfigDetail | null>(null);
  const [shareTarget, setShareTarget] = useState<McpConfigDetail | null>(null);
  const [sharePreview, setSharePreview] = useState<McpSharePreview | null>(null);
  const [removeTarget, setRemoveTarget] = useState<McpConfigDetail | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [expired, setExpired] = useState(false);

  const closeAll = () => {
    setEditorOpen(false);
    setEditTarget(null);
    setShareTarget(null);
    setSharePreview(null);
    setRemoveTarget(null);
    setError(null);
    setExpired(false);
  };

  const expireOpen = () => {
    setSharePreview(null);
    if (editorOpen || editTarget || shareTarget || removeTarget) {
      setExpired(true);
    }
  };

  return {
    editorOpen,
    editTarget,
    shareTarget,
    sharePreview,
    removeTarget,
    busy,
    error,
    expired,
    setSharePreview,
    setBusy,
    setError,
    openAdd: () => {
      setExpired(false);
      setError(null);
      setEditTarget(null);
      setEditorOpen(true);
    },
    openEdit: (d: McpConfigDetail) => {
      setExpired(false);
      setError(null);
      setEditTarget(d);
      setEditorOpen(true);
    },
    openShare: (d: McpConfigDetail) => {
      setExpired(false);
      setError(null);
      setSharePreview(null);
      setShareTarget(d);
    },
    openRemove: (d: McpConfigDetail) => {
      setExpired(false);
      setError(null);
      setRemoveTarget(d);
    },
    closeAll,
    expireOpen,
  };
}

function buildMcpMutationFns(args: {
  scope: McpSessionScope | null;
  editTarget: McpConfigDetail | null;
  runMutation: (
    work: () => Promise<MutationReply>,
    fallbackErr: string,
    fallbackMsg: string,
    afterOk?: () => void,
  ) => Promise<void>;
  setDetail: (detail: McpConfigDetail | null) => void;
  setAppDetailOpen: (open: boolean) => void;
}) {
  const { scope, editTarget, runMutation, setDetail, setAppDetailOpen } = args;
  const sid = () => scope?.sessionId ?? '';
  const iid = () => scope?.instanceId ?? '';
  return {
    onSave: (adapter: McpAdapterId, input: McpDefinitionInput, confirmExternal: boolean) =>
      runMutation(
        () =>
          editTarget
            ? mcpConfigApi.updateConfig({
                session_id: sid(),
                expected_instance_id: iid(),
                config_instance_id: editTarget.instance.instance_id,
                expected_revision: editTarget.instance.revision,
                definition: input,
                confirm_external: confirmExternal,
              })
            : mcpConfigApi.createConfig({
                session_id: sid(),
                expected_instance_id: iid(),
                adapter,
                definition: input,
              }),
        'Save failed',
        'MCP config saved',
      ),
    onShareApply: (preview: McpSharePreview) =>
      runMutation(
        () =>
          mcpConfigApi.shareApply({
            session_id: sid(),
            expected_instance_id: iid(),
            preview_token: preview.preview_token,
            idempotency_key: `mcp-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
            explicit_credentials: [],
          }),
        'Copy failed',
        'MCP config copied',
        () => {},
      ),
    onRemove: (target: McpConfigDetail, confirmExternal: boolean) =>
      runMutation(
        () =>
          mcpConfigApi.removeConfig({
            session_id: sid(),
            expected_instance_id: iid(),
            config_instance_id: target.instance.instance_id,
            expected_revision: target.instance.revision,
            confirm_external: confirmExternal,
          }),
        'Remove failed',
        'MCP config removed',
        () => {
          setDetail(null);
          setAppDetailOpen(false);
        },
      ),
  };
}

export function useMcpDialogActions(args: {
  scope: McpSessionScope | null;
  handleMutationOutcome: (reply: MutationReply) => boolean;
  refresh: () => Promise<unknown>;
  setDetail: (detail: McpConfigDetail | null) => void;
  setFeedback: (msg: string | null) => void;
  setAppDetailOpen: (open: boolean) => void;
}) {
  const { scope, handleMutationOutcome, refresh, setDetail, setFeedback, setAppDetailOpen } = args;
  const state = useMcpDialogState();

  const runMutation = async (
    work: () => Promise<MutationReply>,
    fallbackErr: string,
    fallbackMsg: string,
    afterOk?: () => void,
  ) => {
    if (!scope || state.expired) {
      return;
    }
    state.setBusy(true);
    state.setError(null);
    try {
      const reply = await work();
      if (!handleMutationOutcome(reply)) {
        state.closeAll();
        return;
      }
      if (!reply.ok) {
        state.setError(reply.error?.message ?? fallbackErr);
        return;
      }
      setFeedback(reply.message ?? fallbackMsg);
      state.closeAll();
      void refresh();
      if (afterOk) {
        afterOk();
      } else if (reply.detail) {
        setDetail(reply.detail);
      }
    } finally {
      state.setBusy(false);
    }
  };

  const onSharePreview = async (target: McpConfigDetail, targetAdapter: McpAdapterId) => {
    if (!scope || state.expired) {
      return;
    }
    state.setBusy(true);
    state.setError(null);
    try {
      const reply = await mcpConfigApi.sharePreview({
        session_id: scope.sessionId,
        expected_instance_id: scope.instanceId,
        source_instance_id: target.instance.instance_id,
        target_adapter: targetAdapter,
      });
      if (!reply.ok || !reply.preview) {
        state.setError(reply.error?.message ?? 'Conversion preview failed');
        state.setSharePreview(null);
        return;
      }
      state.setSharePreview(reply.preview);
    } finally {
      state.setBusy(false);
    }
  };

  const onResync = async (target: McpConfigDetail) => {
    if (!scope) {
      return;
    }
    const reply = await mcpConfigApi.shareResync({
      session_id: scope.sessionId,
      expected_instance_id: scope.instanceId,
      config_instance_id: target.instance.instance_id,
      expected_revision: target.instance.revision,
    });
    if (!handleMutationOutcome(reply)) {
      return;
    }
    setFeedback(reply.ok ? (reply.message ?? 'Resynced') : (reply.error?.message ?? 'Resync conflict'));
    if (reply.ok && reply.detail) {
      setDetail(reply.detail);
      void refresh();
    }
  };

  const mutations = buildMcpMutationFns({
    scope,
    editTarget: state.editTarget,
    runMutation,
    setDetail,
    setAppDetailOpen,
  });

  return {
    editorOpen: state.editorOpen,
    editTarget: state.editTarget,
    shareTarget: state.shareTarget,
    sharePreview: state.sharePreview,
    removeTarget: state.removeTarget,
    busy: state.busy,
    error: state.error,
    expired: state.expired,
    openAdd: state.openAdd,
    openEdit: state.openEdit,
    openShare: state.openShare,
    openRemove: state.openRemove,
    closeAll: state.closeAll,
    expireOpen: state.expireOpen,
    onSharePreview,
    onResync,
    ...mutations,
  };
}
