import { useState, type FormEvent } from 'react';
import { ArrowUp, Paperclip, Square, Terminal } from 'lucide-react';
import { Button } from '@/components/ui/button';
import { Textarea } from '@/components/ui/textarea';
import { cn } from '@/shared/lib/utils';
import { workspaceFixedContextClearanceClass } from '@/shared/lib/workspaceScrollClearance';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type {
  ControlTransport,
  RuntimeStatusEntryV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import {
  composerReadOnlyReason,
  describeOperationReason,
  isOperationAvailable,
  operationCapability,
} from '../model/capabilities';
import type { PendingCommand } from '../model/streamReducer';

const ICON_SM = 'size-[length:var(--nession-icon-sm)] shrink-0';
const ICON_GAP = 'mr-[var(--nession-shell-space-1)]';

function IndeterminateBanner({
  online,
  pendingCommand,
  onReconcileReceipt,
}: {
  online: boolean;
  pendingCommand: PendingCommand;
  onReconcileReceipt: () => Promise<void>;
}) {
  const checking = pendingCommand.state === 'reconciling';
  return (
    <div
      data-testid="coding-agent-indeterminate-banner"
      role="status"
      className="mb-[var(--nession-shell-space-2)] flex flex-wrap items-center justify-between gap-[length:var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] border border-border bg-muted/50 px-[length:var(--nession-shell-space-2)] py-[length:var(--nession-shell-space-1)]"
    >
      <span className={cn('text-foreground', chromeSansRole('caption'))}>
        {pendingCommand.error ??
          'Previous send outcome is uncertain. Message was not automatically resubmitted.'}
      </span>
      <Button
        type="button"
        variant="outline"
        size="sm"
        disabled={!online || checking}
        data-testid="coding-agent-check-receipt"
        onClick={() => void onReconcileReceipt()}
      >
        {checking ? 'Checking…' : 'Check status'}
      </Button>
    </div>
  );
}

function ReadOnlyComposerBar({
  reason,
  canEnterNew,
  isAgyProvider,
  onEnterNew,
  onReturnToTerminal,
}: {
  reason: string;
  canEnterNew: boolean;
  isAgyProvider: boolean;
  onEnterNew: (controlTransport?: ControlTransport) => Promise<void>;
  onReturnToTerminal?: () => void;
}) {
  return (
    <div
      data-testid="coding-agent-readonly-bar"
      className="flex flex-wrap items-center justify-between gap-[length:var(--nession-shell-space-2)]"
    >
      <p className={cn('min-w-0 flex-1 text-muted-foreground', chromeSansRole('caption'))}>
        {reason}
      </p>
      <div className="flex shrink-0 flex-wrap items-center gap-[length:var(--nession-shell-space-2)]">
        {canEnterNew ? (
          isAgyProvider ? (
            <>
              <Button
                type="button"
                variant="default"
                size="sm"
                data-testid="coding-agent-enter-new"
                onClick={() => void onEnterNew('managed_pty')}
              >
                Start managed PTY
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                data-testid="coding-agent-enter-new-acp"
                onClick={() => void onEnterNew('native_acp')}
              >
                Headless ACP
              </Button>
            </>
          ) : (
            <Button
              type="button"
              variant="default"
              size="sm"
              data-testid="coding-agent-enter-new"
              onClick={() => void onEnterNew()}
            >
              Start native session
            </Button>
          )
        ) : null}
        {onReturnToTerminal ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            data-testid="coding-agent-return-terminal"
            onClick={() => onReturnToTerminal()}
          >
            <Terminal aria-hidden className={cn(ICON_SM, ICON_GAP)} />
            Return to Terminal
          </Button>
        ) : null}
      </div>
    </div>
  );
}

function ComposerForm({
  canSend,
  canStop,
  working,
  hasPendingPermission,
  attachmentsSupported,
  attachmentReason,
  onSubmit,
  onCancel,
}: {
  canSend: boolean;
  canStop: boolean;
  working: boolean;
  hasPendingPermission: boolean;
  attachmentsSupported: boolean;
  attachmentReason: string;
  onSubmit: (text: string) => Promise<void>;
  onCancel: () => Promise<void>;
}) {
  const [draft, setDraft] = useState('');

  const sendDraft = () => {
    if (!canSend || !draft.trim()) {
      return;
    }
    const text = draft;
    setDraft('');
    void onSubmit(text);
  };

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    sendDraft();
  };

  const placeholder = hasPendingPermission
    ? 'Resolve pending permission before sending…'
    : working
      ? 'Agent is working…'
      : 'Message the coding agent…';
  const statusLabel = hasPendingPermission
    ? 'Waiting for permission decision'
    : working
      ? 'Streaming turn…'
      : 'Text input ready';

  return (
    <form onSubmit={handleSubmit} className="flex min-w-0 flex-col gap-[length:var(--nession-shell-space-2)]">
      <Textarea
        aria-label="Message the coding agent"
        data-testid="coding-agent-composer-input"
        variant="field"
        rows={1}
        disabled={!canSend}
        placeholder={placeholder}
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
            event.preventDefault();
            sendDraft();
          }
        }}
      />
      <div className="flex items-center justify-between gap-[length:var(--nession-shell-space-2)]">
        <div className="flex min-w-0 items-center gap-[length:var(--nession-shell-space-2)]">
          <Button
            type="button"
            variant="outline"
            size="icon-sm"
            disabled={!attachmentsSupported}
            title={attachmentReason}
            aria-label={attachmentReason}
            data-testid="coding-agent-attachment-button"
          >
            <Paperclip aria-hidden className={ICON_SM} />
          </Button>
          <span className={cn('truncate text-muted-foreground', chromeSansRole('caption'))}>
            {statusLabel}
          </span>
        </div>
        <div className="flex shrink-0 items-center gap-[length:var(--nession-shell-space-2)]">
          {canStop ? (
            <Button
              type="button"
              variant="outline"
              size="sm"
              data-testid="coding-agent-stop-button"
              onClick={() => void onCancel()}
            >
              <Square aria-hidden className={cn(ICON_SM, ICON_GAP)} />
              Stop
            </Button>
          ) : null}
          <Button
            type="submit"
            size="sm"
            disabled={!canSend || !draft.trim()}
            data-testid="coding-agent-send-button"
          >
            <ArrowUp aria-hidden className={cn(ICON_SM, ICON_GAP)} />
            Send
          </Button>
        </div>
      </div>
    </form>
  );
}

export interface NativeComposerProps {
  online: boolean;
  viewMode: 'bound' | 'history';
  statusEntry: RuntimeStatusEntryV2 | null;
  pendingCommand: PendingCommand | null;
  hasPendingPermission: boolean;
  onSubmit: (text: string) => Promise<void>;
  onCancel: () => Promise<void>;
  onReconcileReceipt: () => Promise<void>;
  onEnterNew: (controlTransport?: ControlTransport) => Promise<void>;
  onReturnToTerminal?: () => void;
  /** Web sits above the floating Capsule and reserves its own clearance. */
  reserveWebCapsuleClearance?: boolean;
}

export function NativeComposer({
  online,
  viewMode,
  statusEntry,
  pendingCommand,
  hasPendingPermission,
  onSubmit,
  onCancel,
  onReconcileReceipt,
  onEnterNew,
  onReturnToTerminal,
  reserveWebCapsuleClearance = false,
}: NativeComposerProps) {
  const capabilities = statusEntry?.capabilities ?? [];
  const hasIndeterminate =
    pendingCommand?.state === 'indeterminate' || pendingCommand?.state === 'reconciling';
  const readOnlyReason = composerReadOnlyReason(online, viewMode, statusEntry, hasIndeterminate);
  const working = statusEntry?.state === 'working';
  const canSend =
    readOnlyReason === null &&
    !hasPendingPermission &&
    !working &&
    pendingCommand?.state !== 'sending';
  const canStop =
    online &&
    viewMode === 'bound' &&
    working &&
    isOperationAvailable(capabilities, 'cancel');
  const canEnterNew =
    online &&
    viewMode === 'bound' &&
    statusEntry !== null &&
    statusEntry.binding.state !== 'verified' &&
    isOperationAvailable(capabilities, 'enter_new');
  const imageCap = operationCapability(capabilities, 'submit_image');
  const fileCap = operationCapability(capabilities, 'submit_file');
  const attachmentsSupported =
    imageCap?.availability === 'available' || fileCap?.availability === 'available';
  const attachmentReason = attachmentsSupported
    ? 'Attachments available'
    : describeOperationReason(imageCap ?? fileCap, 'Attachments are unavailable in this runtime.');

  return (
    <div
      data-testid="coding-agent-composer"
      data-workspace-fixed-role="coding-agent-composer"
      className={cn(
        'shrink-0 border-t border-border bg-background px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-2)]',
        reserveWebCapsuleClearance && workspaceFixedContextClearanceClass,
      )}
    >
      {hasIndeterminate && pendingCommand ? (
        <IndeterminateBanner
          online={online}
          pendingCommand={pendingCommand}
          onReconcileReceipt={onReconcileReceipt}
        />
      ) : null}
      {readOnlyReason ? (
        <ReadOnlyComposerBar
          reason={readOnlyReason}
          canEnterNew={canEnterNew}
          isAgyProvider={statusEntry?.provider_id === 'agy'}
          onEnterNew={onEnterNew}
          onReturnToTerminal={onReturnToTerminal}
        />
      ) : (
        <ComposerForm
          canSend={canSend}
          canStop={canStop}
          working={working}
          hasPendingPermission={hasPendingPermission}
          attachmentsSupported={attachmentsSupported}
          attachmentReason={attachmentReason}
          onSubmit={onSubmit}
          onCancel={onCancel}
        />
      )}
    </div>
  );
}
