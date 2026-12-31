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
import { FormField, FormSection, FormSurface } from '@/components/ui/configuration-form';
import { OperationError, OperationLead } from '@/components/ui/operation-surface';
import { cn } from '@/shared/lib/utils';
import type {
  McpAdapterId,
  McpConfigDetail,
  McpDefinitionInput,
  McpSharePreview,
  McpTransportKind,
} from '../../McpConfigPlugin';
import { MCP_ADAPTER_IDS, mcpAdapterLabel } from '../../mcpConfigModel';
import {
  AI_GAP_2,
  AI_PAD_PANEL,
  AI_RADIUS_SURFACE,
  AI_SELECT_CLASS,
  AI_TEXT_CAPTION,
  AI_TEXT_MONO_CODE,
  AI_TEXT_MONO_META,
  AI_TEXT_SECONDARY,
} from '../aiStyles';

function McpEditorFields({
  editingDetail,
  adapter,
  setAdapter,
  name,
  setName,
  transport,
  setTransport,
  url,
  setUrl,
  command,
  setCommand,
  argsText,
  setArgsText,
  needsExternalConfirm,
  confirmExternal,
  setConfirmExternal,
}: {
  editingDetail: McpConfigDetail | null;
  adapter: McpAdapterId;
  setAdapter: (v: McpAdapterId) => void;
  name: string;
  setName: (v: string) => void;
  transport: McpTransportKind;
  setTransport: (v: McpTransportKind) => void;
  url: string;
  setUrl: (v: string) => void;
  command: string;
  setCommand: (v: string) => void;
  argsText: string;
  setArgsText: (v: string) => void;
  needsExternalConfirm: boolean;
  confirmExternal: boolean;
  setConfirmExternal: (v: boolean) => void;
}) {
  return (
    <FormSurface>
      <FormSection>
        {!editingDetail ? (
          <FormField id="ai-mcp-adapter" label="Target adapter">
            <select
              id="ai-mcp-adapter"
              value={adapter}
              onChange={(e) => setAdapter(e.target.value as McpAdapterId)}
              className={cn(AI_SELECT_CLASS, AI_TEXT_SECONDARY)}
            >
              {MCP_ADAPTER_IDS.map((id) => (
                <option key={id} value={id}>
                  {mcpAdapterLabel(id)}
                </option>
              ))}
            </select>
          </FormField>
        ) : null}
        <FormField id="ai-mcp-name" label="Name">
          <Input
            id="ai-mcp-name"
            value={name}
            disabled={Boolean(editingDetail)}
            onChange={(e) => setName(e.target.value)}
            placeholder="docs"
          />
        </FormField>
        <FormField id="ai-mcp-transport" label="Transport">
          <select
            id="ai-mcp-transport"
            value={transport}
            onChange={(e) => setTransport(e.target.value as McpTransportKind)}
            className={cn(AI_SELECT_CLASS, AI_TEXT_SECONDARY)}
          >
            <option value="http">HTTP (Streamable HTTP)</option>
            <option value="stdio">stdio</option>
            <option value="sse">SSE</option>
          </select>
        </FormField>
        {transport === 'stdio' ? (
          <>
            <FormField id="ai-mcp-command" label="Command">
              <Input
                id="ai-mcp-command"
                value={command}
                onChange={(e) => setCommand(e.target.value)}
                placeholder="uvx"
              />
            </FormField>
            <FormField id="ai-mcp-args" label="Arguments (space-separated)">
              <Input
                id="ai-mcp-args"
                value={argsText}
                onChange={(e) => setArgsText(e.target.value)}
                placeholder="mcp-server-docs"
              />
            </FormField>
          </>
        ) : (
          <FormField id="ai-mcp-url" label="URL">
            <Input
              id="ai-mcp-url"
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              placeholder="https://docs.example.invalid/mcp"
            />
          </FormField>
        )}
        {needsExternalConfirm ? (
          <label className={cn('flex items-center', AI_GAP_2, AI_TEXT_CAPTION)}>
            <input
              type="checkbox"
              checked={confirmExternal}
              onChange={(e) => setConfirmExternal(e.target.checked)}
            />
            Confirm modifying an external MCP configuration entry
          </label>
        ) : null}
      </FormSection>
    </FormSurface>
  );
}

export function McpConfigEditorDialog({
  open,
  editingDetail,
  expired,
  busy,
  error,
  onClose,
  onSubmit,
}: {
  open: boolean;
  editingDetail: McpConfigDetail | null;
  expired: boolean;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onSubmit: (
    adapter: McpAdapterId,
    input: McpDefinitionInput,
    confirmExternal: boolean,
  ) => Promise<void>;
}) {
  const [adapter, setAdapter] = useState<McpAdapterId>('global');
  const [name, setName] = useState('');
  const [transport, setTransport] = useState<McpTransportKind>('http');
  const [url, setUrl] = useState('');
  const [command, setCommand] = useState('');
  const [argsText, setArgsText] = useState('');
  const [confirmExternal, setConfirmExternal] = useState(false);

  useEffect(() => {
    if (editingDetail) {
      setAdapter(editingDetail.instance.adapter);
      setName(editingDetail.instance.name);
      setTransport(editingDetail.definition.transport);
      setUrl(editingDetail.definition.url ?? '');
      setCommand(editingDetail.definition.command ?? '');
      setArgsText(editingDetail.definition.args.join(' '));
      setConfirmExternal(false);
    } else if (open) {
      setAdapter('global');
      setName('');
      setTransport('http');
      setUrl('');
      setCommand('');
      setArgsText('');
      setConfirmExternal(false);
    }
  }, [open, editingDetail]);

  const needsExternalConfirm = editingDetail?.instance.ownership === 'external';

  return (
    <Dialog open={open} onOpenChange={(next) => { if (!next) { onClose(); } }}>
      <DialogContent size="standard" data-testid="ai-mcp-editor-dialog">
        <DialogHeader>
          <DialogTitle>
            {editingDetail ? `Edit ${editingDetail.instance.name}` : 'Add MCP server'}
          </DialogTitle>
        </DialogHeader>
        <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
          <OperationLead>
            Configuration only — untouched credentials and client-specific fields are preserved.
          </OperationLead>
          {expired ? (
            <OperationError testId="ai-mcp-dialog-expired">
              Session changed. This dialog expired.
            </OperationError>
          ) : null}
          {error ? <OperationError testId="ai-mcp-dialog-error">{error}</OperationError> : null}
          <McpEditorFields
            editingDetail={editingDetail}
            adapter={adapter}
            setAdapter={setAdapter}
            name={name}
            setName={setName}
            transport={transport}
            setTransport={setTransport}
            url={url}
            setUrl={setUrl}
            command={command}
            setCommand={setCommand}
            argsText={argsText}
            setArgsText={setArgsText}
            needsExternalConfirm={needsExternalConfirm}
            confirmExternal={confirmExternal}
            setConfirmExternal={setConfirmExternal}
          />
        </DialogBody>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onClose()}>
            Cancel
          </Button>
          <Button
            type="button"
            data-testid="ai-mcp-editor-confirm"
            disabled={busy || expired || (needsExternalConfirm && !confirmExternal)}
            onClick={() => {
              const args = argsText.trim() ? argsText.trim().split(/\s+/) : [];
              const input: McpDefinitionInput = {
                name: name.trim(),
                transport,
                ...(transport === 'stdio'
                  ? { command: command.trim(), args }
                  : { url: url.trim(), args: [] }),
                env_mutations: [],
                header_mutations: [],
              };
              void onSubmit(adapter, input, confirmExternal);
            }}
          >
            {busy ? 'Saving…' : editingDetail ? 'Save' : 'Add'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function McpSharePreviewSection({ preview }: { preview: McpSharePreview }) {
  return (
    <FormSection title="Conversion Preview" testId="ai-mcp-share-preview-box">
      <p className={cn('break-all text-muted-foreground', AI_TEXT_MONO_META)}>
        Target ({preview.target_format.toUpperCase()}): {preview.target_path}
      </p>
      {preview.unsupported_reason ? (
        <OperationError testId="ai-mcp-share-unsupported">
          {preview.unsupported_reason}
        </OperationError>
      ) : null}
      {preview.conflict ? (
        <OperationError testId="ai-mcp-share-conflict">
          Duplicate name conflict in target. Overwrite is blocked.
        </OperationError>
      ) : null}
      {preview.excluded_credentials.length > 0 ? (
        <p
          className={cn('text-amber-600 dark:text-amber-400', AI_TEXT_CAPTION)}
          data-testid="ai-mcp-excluded-creds"
        >
          Excluded literal credentials (not copied): {preview.excluded_credentials.join(', ')}
        </p>
      ) : null}
      {preview.rendered_preview ? (
        <pre
          className={cn(
            'overflow-auto bg-muted/60',
            AI_PAD_PANEL,
            AI_RADIUS_SURFACE,
            AI_TEXT_MONO_CODE,
          )}
        >
          {preview.rendered_preview}
        </pre>
      ) : null}
    </FormSection>
  );
}

export function McpConfigShareDialog({
  detail,
  preview,
  expired,
  busy,
  error,
  onClose,
  onRequestPreview,
  onApply,
}: {
  detail: McpConfigDetail | null;
  preview: McpSharePreview | null;
  expired: boolean;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onRequestPreview: (detail: McpConfigDetail, target: McpAdapterId) => Promise<void>;
  onApply: (preview: McpSharePreview) => Promise<void>;
}) {
  const [target, setTarget] = useState<McpAdapterId>('codex');

  useEffect(() => {
    if (detail) {
      const next = MCP_ADAPTER_IDS.find((id) => id !== detail.instance.adapter) ?? 'global';
      setTarget(next);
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
    <Dialog
      open={detail !== null}
      onOpenChange={(next) => {
        if (!next) {
          onClose();
        }
      }}
    >
      <DialogContent size="standard" data-testid="ai-mcp-share-dialog">
        <DialogHeader>
          <DialogTitle>Copy MCP config {detail?.instance.name}</DialogTitle>
        </DialogHeader>
        <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
          <OperationLead>
            Converts into the target adapter&apos;s native format. Literal credentials are never copied automatically.
          </OperationLead>
          {expired ? (
            <OperationError testId="ai-mcp-share-expired">
              Session changed. Preview token expired and cannot be applied.
            </OperationError>
          ) : null}
          {error ? <OperationError testId="ai-mcp-share-error">{error}</OperationError> : null}
          <FormSurface>
            <FormSection>
              <FormField id="ai-mcp-share-target" label="Target adapter">
                <select
                  id="ai-mcp-share-target"
                  value={target}
                  onChange={(e) => setTarget(e.target.value as McpAdapterId)}
                  className={cn(AI_SELECT_CLASS, AI_TEXT_SECONDARY)}
                >
                  {MCP_ADAPTER_IDS.filter((id) => id !== detail?.instance.adapter).map((id) => (
                    <option key={id} value={id}>
                      {mcpAdapterLabel(id)}
                    </option>
                  ))}
                </select>
              </FormField>
              <Button
                type="button"
                variant="outline"
                size="sm"
                data-testid="ai-mcp-share-preview-btn"
                disabled={busy || expired || !detail}
                onClick={() => {
                  if (detail) {
                    void onRequestPreview(detail, target);
                  }
                }}
              >
                Preview conversion
              </Button>
            </FormSection>
            {preview ? <McpSharePreviewSection preview={preview} /> : null}
          </FormSurface>
        </DialogBody>
        <DialogFooter>
          <Button type="button" variant="outline" data-testid="ai-mcp-share-cancel" onClick={() => onClose()}>
            Cancel
          </Button>
          <Button
            type="button"
            data-testid="ai-mcp-share-confirm"
            disabled={!canApply}
            onClick={() => {
              if (preview) {
                void onApply(preview);
              }
            }}
          >
            {busy ? 'Copying…' : 'Confirm copy'}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function McpConfigRemoveDialog({
  detail,
  expired,
  busy,
  error,
  onClose,
  onConfirm,
}: {
  detail: McpConfigDetail | null;
  expired: boolean;
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onConfirm: (detail: McpConfigDetail, confirmExternal: boolean) => Promise<void>;
}) {
  const [confirmExternal, setConfirmExternal] = useState(false);
  useEffect(() => {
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
      <DialogContent size="compact" data-testid="ai-mcp-remove-dialog">
        <DialogHeader>
          <DialogTitle>Remove MCP config {detail?.instance.name}</DialogTitle>
        </DialogHeader>
        <DialogBody className="flex flex-col gap-[var(--nession-shell-space-3)]">
          <OperationLead>
            Removes only this entry from {detail?.instance.config_path}; unrelated config stays intact.
          </OperationLead>
          {expired ? (
            <OperationError testId="ai-mcp-dialog-expired">Session changed. Action expired.</OperationError>
          ) : null}
          {error ? <OperationError testId="ai-mcp-dialog-error">{error}</OperationError> : null}
          {needsExternalConfirm ? (
            <label className={cn('flex items-center', AI_GAP_2, AI_TEXT_CAPTION)}>
              <input
                type="checkbox"
                checked={confirmExternal}
                onChange={(e) => setConfirmExternal(e.target.checked)}
              />
              Confirm removing this external MCP entry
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
            data-testid="ai-mcp-remove-confirm"
            disabled={busy || expired || (needsExternalConfirm && !confirmExternal)}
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
