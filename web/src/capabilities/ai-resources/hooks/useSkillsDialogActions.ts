import { useState } from 'react';
import {
  skillsApi,
  type SkillAdapterId,
  type SkillDetail,
  type SkillInstallSource,
  type SkillRequestedShareMode,
  type SkillSharePreview,
} from '../SkillsPlugin';
import type { SkillsSessionScope } from './useSkillsInventory';

type MutationReply = {
  session_id: string;
  instance_id: string;
  ok: boolean;
  message?: string | null;
  error?: { message: string } | null;
  detail?: SkillDetail | null;
};

function useSkillsDialogState() {
  const [installOpen, setInstallOpen] = useState(false);
  const [editTarget, setEditTarget] = useState<SkillDetail | null>(null);
  const [shareTarget, setShareTarget] = useState<SkillDetail | null>(null);
  const [sharePreview, setSharePreview] = useState<SkillSharePreview | null>(null);
  const [removeTarget, setRemoveTarget] = useState<SkillDetail | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [expired, setExpired] = useState(false);

  const closeAll = () => {
    setInstallOpen(false);
    setEditTarget(null);
    setShareTarget(null);
    setSharePreview(null);
    setRemoveTarget(null);
    setError(null);
    setExpired(false);
  };

  const expireOpen = () => {
    setSharePreview(null);
    if (installOpen || editTarget || shareTarget || removeTarget) {
      setExpired(true);
    }
  };

  return {
    installOpen,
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
    openInstall: () => {
      setExpired(false);
      setError(null);
      setInstallOpen(true);
    },
    openEdit: (d: SkillDetail) => {
      setExpired(false);
      setError(null);
      setEditTarget(d);
    },
    openShare: (d: SkillDetail) => {
      setExpired(false);
      setError(null);
      setSharePreview(null);
      setShareTarget(d);
    },
    openRemove: (d: SkillDetail) => {
      setExpired(false);
      setError(null);
      setRemoveTarget(d);
    },
    closeAll,
    expireOpen,
  };
}

function buildSkillMutationFns(args: {
  scope: SkillsSessionScope | null;
  runMutation: (
    work: () => Promise<MutationReply>,
    fallbackErr: string,
    fallbackMsg: string,
    afterOk?: () => void,
  ) => Promise<void>;
  setDetail: (detail: SkillDetail | null) => void;
  setAppDetailOpen: (open: boolean) => void;
}) {
  const { scope, runMutation, setDetail, setAppDetailOpen } = args;
  const sid = () => scope?.sessionId ?? '';
  const iid = () => scope?.instanceId ?? '';
  return {
    onInstall: (adapter: SkillAdapterId, source: SkillInstallSource) =>
      runMutation(
        () => skillsApi.installSkill({ session_id: sid(), expected_instance_id: iid(), adapter, source }),
        'Install failed',
        'Skill installed',
      ),
    onEdit: (target: SkillDetail, skillMd: string, confirmExternal: boolean) =>
      runMutation(
        () =>
          skillsApi.updateSkill({
            session_id: sid(),
            expected_instance_id: iid(),
            skill_instance_id: target.instance.instance_id,
            expected_revision: target.instance.revision,
            skill_md: skillMd,
            confirm_external: confirmExternal,
          }),
        'Update failed',
        'Skill updated',
      ),
    onShareApply: (preview: SkillSharePreview) =>
      runMutation(
        () =>
          skillsApi.shareApply({
            session_id: sid(),
            expected_instance_id: iid(),
            preview_token: preview.preview_token,
            idempotency_key: `sk-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`,
          }),
        'Share apply failed',
        'Skill shared',
        () => {},
      ),
    onRemove: (target: SkillDetail, confirmExternal: boolean) =>
      runMutation(
        () =>
          target.instance.is_symlink
            ? skillsApi.shareRemove({
                session_id: sid(),
                expected_instance_id: iid(),
                skill_instance_id: target.instance.instance_id,
                expected_revision: target.instance.revision,
              })
            : skillsApi.removeSkill({
                session_id: sid(),
                expected_instance_id: iid(),
                skill_instance_id: target.instance.instance_id,
                expected_revision: target.instance.revision,
                confirm_external: confirmExternal,
              }),
        'Remove failed',
        'Removed',
        () => {
          setDetail(null);
          setAppDetailOpen(false);
        },
      ),
  };
}

export function useSkillsDialogActions(args: {
  scope: SkillsSessionScope | null;
  handleMutationOutcome: (reply: MutationReply) => boolean;
  refresh: () => Promise<unknown>;
  setDetail: (detail: SkillDetail | null) => void;
  setFeedback: (msg: string | null) => void;
  setAppDetailOpen: (open: boolean) => void;
}) {
  const { scope, handleMutationOutcome, refresh, setDetail, setFeedback, setAppDetailOpen } = args;
  const state = useSkillsDialogState();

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

  const onSharePreview = async (
    target: SkillDetail,
    targetAdapter: SkillAdapterId,
    mode: SkillRequestedShareMode,
  ) => {
    if (!scope || state.expired) {
      return;
    }
    state.setBusy(true);
    state.setError(null);
    try {
      const reply = await skillsApi.sharePreview({
        session_id: scope.sessionId,
        expected_instance_id: scope.instanceId,
        source_instance_id: target.instance.instance_id,
        target_adapter: targetAdapter,
        requested_mode: mode,
      });
      if (!reply.ok || !reply.preview) {
        state.setError(reply.error?.message ?? 'Preview failed');
        state.setSharePreview(null);
        return;
      }
      state.setSharePreview(reply.preview);
    } finally {
      state.setBusy(false);
    }
  };

  const onResync = async (target: SkillDetail) => {
    if (!scope) {
      return;
    }
    const reply = await skillsApi.shareResync({
      session_id: scope.sessionId,
      expected_instance_id: scope.instanceId,
      skill_instance_id: target.instance.instance_id,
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

  const mutations = buildSkillMutationFns({ scope, runMutation, setDetail, setAppDetailOpen });

  return {
    installOpen: state.installOpen,
    editTarget: state.editTarget,
    shareTarget: state.shareTarget,
    sharePreview: state.sharePreview,
    removeTarget: state.removeTarget,
    busy: state.busy,
    error: state.error,
    expired: state.expired,
    openInstall: state.openInstall,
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
