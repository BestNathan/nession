import { useEffect, useState } from 'react';
import {
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { FormField, FormSection, FormSurface } from '@/components/ui/configuration-form';
import { OperationError, OperationLead } from '@/components/ui/operation-surface';
import { cn } from '@/shared/lib/utils';
import type {
  SkillAdapterId,
  SkillDetail,
  SkillInstallSource,
  SkillRequestedShareMode,
  SkillSharePreview,
} from '../../SkillsPlugin';
import { SKILL_ADAPTER_IDS, skillAdapterLabel, skillShareModeLabel } from '../../skillsModel';
import {
  AI_GAP_1,
  AI_GAP_2,
  AI_SELECT_CLASS,
  AI_TEXT_CAPTION,
  AI_TEXT_MONO_META,
  AI_TEXT_SECONDARY,
} from '../aiStyles';

function SkillInstallSourceFields({
  mode,
  repoUrl,
  setRepoUrl,
  commitSha,
  setCommitSha,
  name,
  setName,
  description,
  setDescription,
  skillMd,
  setSkillMd,
}: {
  mode: 'git' | 'inline';
  repoUrl: string;
  setRepoUrl: (v: string) => void;
  commitSha: string;
  setCommitSha: (v: string) => void;
  name: string;
  setName: (v: string) => void;
  description: string;
  setDescription: (v: string) => void;
  skillMd: string;
  setSkillMd: (v: string) => void;
}) {
  if (mode === 'git') {
    return (
      <FormSection title="Pinned Git source">
        <FormField id="ai-skill-git-url" label="Repository URL (HTTPS)">
          <Input
            id="ai-skill-git-url"
            value={repoUrl}
            onChange={(e) => setRepoUrl(e.target.value)}
            placeholder="https://example.invalid/skills.git"
          />
        </FormField>
        <FormField id="ai-skill-git-sha" label="Full 40-char commit SHA">
          <Input
            id="ai-skill-git-sha"
            value={commitSha}
            onChange={(e) => setCommitSha(e.target.value)}
            placeholder="0123456789abcdef0123456789abcdef01234567"
          />
        </FormField>
        <FormField id="ai-skill-git-name" label="Name override (optional)">
          <Input
            id="ai-skill-git-name"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="review-go"
          />
        </FormField>
      </FormSection>
    );
  }
  return (
    <FormSection title="Skill content">
      <FormField id="ai-skill-inline-name" label="Name">
        <Input
          id="ai-skill-inline-name"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder="my-skill"
        />
      </FormField>
      <FormField id="ai-skill-inline-desc" label="Description">
        <Input
          id="ai-skill-inline-desc"
          value={description}
          onChange={(e) => setDescription(e.target.value)}
          placeholder="Concise description"
        />
      </FormField>
      <FormField id="ai-skill-inline-md" label="SKILL.md (optional template)">
        <Textarea
          id="ai-skill-inline-md"
          rows={5}
          value={skillMd}
          onChange={(e) => setSkillMd(e.target.value)}
        />
      </FormField>
    </FormSection>
  );
}

function SkillInstallTargetSection({
  adapter,
  setAdapter,
  mode,
  setMode,
}: {
  adapter: SkillAdapterId;
  setAdapter: (v: SkillAdapterId) => void;
  mode: 'git' | 'inline';
  setMode: (v: 'git' | 'inline') => void;
}) {
  return (
    <FormSection title="Target">
      <FormField id="ai-skill-install-adapter" label="Source adapter">
        <select
          id="ai-skill-install-adapter"
          value={adapter}
          onChange={(e) => setAdapter(e.target.value as SkillAdapterId)}
          className={cn(AI_SELECT_CLASS, AI_TEXT_SECONDARY)}
        >
          <option value="global">Global (~/.agents/skills/)</option>
          <option value="claude">Claude (~/.claude/skills/)</option>
          <option value="agy">AGY (~/.gemini/config/skills/)</option>
        </select>
      </FormField>
      <div className={cn('flex', AI_GAP_2)}>
        <Button type="button" size="sm" variant={mode === 'git' ? 'secondary' : 'ghost'} onClick={() => setMode('git')}>
          Git commit
        </Button>
        <Button type="button" size="sm" variant={mode === 'inline' ? 'secondary' : 'ghost'} onClick={() => setMode('inline')}>
          Inline SKILL.md
        </Button>
      </div>
    </FormSection>
  );
}

export function SkillInstallDialog({
  open,
  expired,
  busy,
  error,
  onClose,
  onSubmit,
}: {
  open: boolean;
  expired: boolean;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onSubmit: (adapter: SkillAdapterId, source: SkillInstallSource) => Promise<void>;
}) {
  const [adapter, setAdapter] = useState<SkillAdapterId>('global');
  const [mode, setMode] = useState<'git' | 'inline'>('git');
  const [repoUrl, setRepoUrl] = useState('');
  const [commitSha, setCommitSha] = useState('');
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [skillMd, setSkillMd] = useState('');

  useEffect(() => {
    if (!open) {
      setRepoUrl('');
      setCommitSha('');
      setName('');
      setDescription('');
      setSkillMd('');
    }
  }, [open]);

  const submit = () => {
    const source: SkillInstallSource =
      mode === 'git'
        ? {
            kind: 'git_pinned',
            repo_url: repoUrl.trim(),
            commit_sha: commitSha.trim(),
            ...(name.trim() ? { name: name.trim() } : {}),
          }
        : { kind: 'inline', name: name.trim(), description: description.trim(), skill_md: skillMd };
    void onSubmit(adapter, source);
  };

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!next) { onClose(); } }}>
      <DialogContent size="standard" data-testid="ai-skill-install-dialog">
        <DialogHeader>
          <DialogTitle>Install Skill</DialogTitle>
        </DialogHeader>
        <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
          <OperationLead>
            Install a user-level Skill via native Git pinned commit (no Node/npm) or inline SKILL.md.
          </OperationLead>
          {expired ? (
            <OperationError testId="ai-skill-dialog-expired">
              Session changed. This dialog expired and cannot apply to the new Session.
            </OperationError>
          ) : null}
          {error ? <OperationError testId="ai-skill-dialog-error">{error}</OperationError> : null}
          <FormSurface>
            <SkillInstallTargetSection adapter={adapter} setAdapter={setAdapter} mode={mode} setMode={setMode} />
            <SkillInstallSourceFields
              mode={mode}
              repoUrl={repoUrl}
              setRepoUrl={setRepoUrl}
              commitSha={commitSha}
              setCommitSha={setCommitSha}
              name={name}
              setName={setName}
              description={description}
              setDescription={setDescription}
              skillMd={skillMd}
              setSkillMd={setSkillMd}
            />
          </FormSurface>
        </DialogBody>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onClose()}>
            Cancel
          </Button>
          <Button type="button" data-testid="ai-skill-install-confirm" disabled={busy || expired} onClick={submit}>
            {busy ? 'Installing…' : 'Install'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function SkillEditDialog({
  detail,
  expired,
  busy,
  error,
  onClose,
  onSubmit,
}: {
  detail: SkillDetail | null;
  expired: boolean;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onSubmit: (detail: SkillDetail, skillMd: string, confirmExternal: boolean) => Promise<void>;
}) {
  const [skillMd, setSkillMd] = useState('');
  const [confirmExternal, setConfirmExternal] = useState(false);

  useEffect(() => {
    setSkillMd(detail?.skill_md ?? '');
    setConfirmExternal(false);
  }, [detail]);

  const needsExternalConfirm = detail?.instance.ownership === 'external';

  return (
    <Dialog
      open={detail !== null}
      onOpenChange={(next) => {
        if (!next) {
          onClose();
        }
      }}
    >
      <DialogContent size="wide" data-testid="ai-skill-edit-dialog">
        <DialogHeader>
          <DialogTitle>Edit {detail?.instance.name}</DialogTitle>
        </DialogHeader>
        <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
          {detail && detail.affected_locations.length > 0 ? (
            <OperationLead>
              Shared across {detail.affected_locations.length + 1} locations. Saving updates the physical original.
            </OperationLead>
          ) : (
            <OperationLead>Saves atomically with revision conflict protection.</OperationLead>
          )}
          {expired ? (
            <OperationError testId="ai-skill-dialog-expired">
              Session changed. This edit dialog expired.
            </OperationError>
          ) : null}
          {error ? <OperationError testId="ai-skill-dialog-error">{error}</OperationError> : null}
          <FormSurface>
            <FormSection>
              <FormField id="ai-skill-edit-md" label="SKILL.md">
                <Textarea
                  id="ai-skill-edit-md"
                  rows={10}
                  value={skillMd}
                  onChange={(e) => setSkillMd(e.target.value)}
                  className={AI_TEXT_MONO_META}
                />
              </FormField>
              {needsExternalConfirm ? (
                <label className={cn('flex items-center', AI_GAP_2, AI_TEXT_CAPTION)}>
                  <input
                    type="checkbox"
                    checked={confirmExternal}
                    onChange={(e) => setConfirmExternal(e.target.checked)}
                  />
                  Confirm modifying an external Skill
                </label>
              ) : null}
            </FormSection>
          </FormSurface>
        </DialogBody>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onClose()}>
            Cancel
          </Button>
          <Button
            type="button"
            data-testid="ai-skill-edit-confirm"
            disabled={busy || expired || (needsExternalConfirm && !confirmExternal)}
            onClick={() => {
              if (detail) {
                void onSubmit(detail, skillMd, confirmExternal);
              }
            }}
          >
            {busy ? 'Saving…' : 'Save'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function SkillSharePreviewSection({ preview }: { preview: SkillSharePreview }) {
  return (
    <FormSection title="Preview" testId="ai-skill-share-preview-box">
      {preview.resolved_mode ? (
        <p className={AI_TEXT_SECONDARY}>
          Resolved mode: {skillShareModeLabel(preview.resolved_mode)}
        </p>
      ) : null}
      {preview.target_path ? (
        <p className={cn('break-all text-muted-foreground', AI_TEXT_MONO_META)}>
          Target: {preview.target_path}
        </p>
      ) : null}
      {preview.unsupported_reason ? (
        <OperationError testId="ai-skill-share-unsupported">
          {preview.unsupported_reason}
        </OperationError>
      ) : null}
      {preview.conflict ? (
        <OperationError testId="ai-skill-share-conflict">
          Target conflict detected. Overwrite is blocked.
        </OperationError>
      ) : null}
      <ul
        className={cn(
          'flex list-disc flex-col pl-[length:var(--nession-shell-space-4)] text-muted-foreground',
          AI_GAP_1,
          AI_TEXT_CAPTION,
        )}
      >
        {preview.consequences.map((c) => (
          <li key={c}>{c}</li>
        ))}
      </ul>
    </FormSection>
  );
}

function SkillShareTargetSection({
  sourceAdapter,
  target,
  setTarget,
  mode,
  setMode,
  disabled,
  onPreview,
}: {
  sourceAdapter: SkillAdapterId | undefined;
  target: SkillAdapterId;
  setTarget: (v: SkillAdapterId) => void;
  mode: SkillRequestedShareMode;
  setMode: (v: SkillRequestedShareMode) => void;
  disabled: boolean;
  onPreview: () => void;
}) {
  return (
    <FormSection>
      <FormField id="ai-skill-share-target" label="Target adapter">
        <select
          id="ai-skill-share-target"
          value={target}
          onChange={(e) => setTarget(e.target.value as SkillAdapterId)}
          className={cn(AI_SELECT_CLASS, AI_TEXT_SECONDARY)}
        >
          {SKILL_ADAPTER_IDS.filter((id) => id !== sourceAdapter).map((id) => (
            <option key={id} value={id}>
              {skillAdapterLabel(id)}
            </option>
          ))}
        </select>
      </FormField>
      <FormField id="ai-skill-share-mode" label="Mode">
        <select
          id="ai-skill-share-mode"
          value={mode}
          onChange={(e) => setMode(e.target.value as SkillRequestedShareMode)}
          className={cn(AI_SELECT_CLASS, AI_TEXT_SECONDARY)}
        >
          <option value="auto">Auto (recommended)</option>
          <option value="native">Native discovery</option>
          <option value="symlink">Symlink</option>
          <option value="copy">Copy (whole directory)</option>
        </select>
      </FormField>
      <Button type="button" variant="outline" size="sm" data-testid="ai-skill-share-preview-btn" disabled={disabled} onClick={onPreview}>
        Preview share
      </Button>
    </FormSection>
  );
}

export function SkillShareDialog({
  detail,
  preview,
  expired,
  busy,
  error,
  onClose,
  onRequestPreview,
  onApply,
}: {
  detail: SkillDetail | null;
  preview: SkillSharePreview | null;
  expired: boolean;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onRequestPreview: (
    detail: SkillDetail,
    target: SkillAdapterId,
    mode: SkillRequestedShareMode,
  ) => Promise<void>;
  onApply: (preview: SkillSharePreview) => Promise<void>;
}) {
  const [target, setTarget] = useState<SkillAdapterId>('global');
  const [mode, setMode] = useState<SkillRequestedShareMode>('auto');

  useEffect(() => {
    if (detail) {
      const next = SKILL_ADAPTER_IDS.find((id) => id !== detail.instance.adapter) ?? 'global';
      setTarget(next);
      setMode('auto');
    }
  }, [detail]);

  const canApply =
    preview !== null &&
    !expired &&
    !busy &&
    !preview.conflict &&
    !preview.unsupported_reason &&
    Boolean(preview.preview_token);

  return (
    <Dialog open={detail !== null} onOpenChange={(next) => { if (!next) { onClose(); } }}>
      <DialogContent size="standard" data-testid="ai-skill-share-dialog">
        <DialogHeader>
          <DialogTitle>Share {detail?.instance.name}</DialogTitle>
        </DialogHeader>
        <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
          <OperationLead>
            Preview the resolved mode and target location before confirming. Original stays in place.
          </OperationLead>
          {expired ? (
            <OperationError testId="ai-skill-share-expired">
              Session changed. Preview token expired and cannot be applied.
            </OperationError>
          ) : null}
          {error ? <OperationError testId="ai-skill-share-error">{error}</OperationError> : null}
          <FormSurface>
            <SkillShareTargetSection
              sourceAdapter={detail?.instance.adapter}
              target={target}
              setTarget={setTarget}
              mode={mode}
              setMode={setMode}
              disabled={busy || expired || !detail}
              onPreview={() => { if (detail) { void onRequestPreview(detail, target, mode); } }}
            />
            {preview ? <SkillSharePreviewSection preview={preview} /> : null}
          </FormSurface>
        </DialogBody>
        <DialogFooter>
          <Button type="button" variant="outline" data-testid="ai-skill-share-cancel" onClick={() => onClose()}>
            Cancel
          </Button>
          <Button
            type="button"
            data-testid="ai-skill-share-confirm"
            disabled={!canApply}
            onClick={() => { if (preview) { void onApply(preview); } }}
          >
            {busy ? 'Applying…' : 'Confirm share'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function SkillRemoveDialog({
  detail,
  expired,
  busy,
  error,
  onClose,
  onConfirm,
}: {
  detail: SkillDetail | null;
  expired: boolean;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onConfirm: (detail: SkillDetail, confirmExternal: boolean) => Promise<void>;
}) {
  const [confirmExternal, setConfirmExternal] = useState(false);
  useEffect(() => {
    setConfirmExternal(false);
  }, [detail]);
  const needsExternalConfirm = detail?.instance.ownership === 'external';
  const blocked = Boolean(detail && !detail.instance.is_symlink && detail.dependent_bindings.length > 0);

  return (
    <Dialog
      open={detail !== null}
      onOpenChange={(next) => {
        if (!next) {
          onClose();
        }
      }}
    >
      <DialogContent size="compact" data-testid="ai-skill-remove-dialog">
        <DialogHeader>
          <DialogTitle>
            {detail?.instance.is_symlink ? 'Remove symlink' : 'Remove Skill'} {detail?.instance.name}
          </DialogTitle>
        </DialogHeader>
        <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
          <OperationLead>
            {detail?.instance.is_symlink
              ? 'Removes the symlink only. The original Skill stays untouched.'
              : 'Removes this Skill directory without cascading to other independent entries.'}
          </OperationLead>
          {blocked ? (
            <OperationError testId="ai-skill-remove-blocked">
              Cannot remove original: {detail?.dependent_bindings.length} dependent shared location(s) exist.
            </OperationError>
          ) : null}
          {expired ? (
            <OperationError testId="ai-skill-dialog-expired">Session changed. Action expired.</OperationError>
          ) : null}
          {error ? <OperationError testId="ai-skill-dialog-error">{error}</OperationError> : null}
          {needsExternalConfirm && !blocked ? (
            <label className={cn('flex items-center', AI_GAP_2, AI_TEXT_CAPTION)}>
              <input
                type="checkbox"
                checked={confirmExternal}
                onChange={(e) => setConfirmExternal(e.target.checked)}
              />
              Confirm removing this external entry
            </label>
          ) : null}
        </DialogBody>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onClose()}>
            Cancel
          </Button>
          <Button
            type="button"
            variant="destructive"
            data-testid="ai-skill-remove-confirm"
            disabled={busy || expired || blocked || (needsExternalConfirm && !confirmExternal)}
            onClick={() => {
              if (detail) {
                void onConfirm(detail, confirmExternal);
              }
            }}
          >
            {busy ? 'Removing…' : 'Confirm remove'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
