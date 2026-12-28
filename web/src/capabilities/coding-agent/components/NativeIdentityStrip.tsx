import { useState } from 'react';
import { History, SlidersHorizontal } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  Popover,
  PopoverContent,
  PopoverHeader,
  PopoverTitle,
  PopoverTrigger,
} from '@/components/ui/popover';
import { cn } from '@/shared/lib/utils';
import { chromeMonoRole, chromeSansRole } from '@/shared/typography/chromeRoles';
import type {
  CodingAgentOperation,
  OperationCapability,
  RuntimeStatusEntryV2,
} from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import {
  describeOperationReason,
  isObserveOnlyStatus,
  lifecycleLabel,
  operationLabel,
  transportLabel,
} from '../model/capabilities';

const ICON_SM = 'mr-[var(--nession-shell-space-1)] size-[length:var(--nession-icon-sm)] shrink-0';

const INSPECTED_OPERATIONS: readonly CodingAgentOperation[] = [
  'messages',
  'conversations',
  'submit_text',
  'submit_image',
  'submit_file',
  'cancel',
  'permission_respond',
  'enter_new',
  'enter_resume',
];

function CapabilitiesPopover({
  capabilities,
  canExit,
  onExitRuntime,
}: {
  capabilities: readonly OperationCapability[];
  canExit: boolean;
  onExitRuntime?: () => void;
}) {
  const [open, setOpen] = useState(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <Button
            type="button"
            variant="outline"
            size="sm"
            data-testid="coding-agent-capabilities-trigger"
          >
            <SlidersHorizontal aria-hidden className={ICON_SM} />
            Capabilities
          </Button>
        }
      />
      <PopoverContent align="end" className="max-w-full">
        <PopoverHeader>
          <PopoverTitle>Runtime capabilities</PopoverTitle>
        </PopoverHeader>
        <ul
          data-testid="coding-agent-capabilities-list"
          className="flex flex-col gap-[length:var(--nession-shell-space-2)]"
        >
          {INSPECTED_OPERATIONS.map((operation) => {
            const cap = capabilities.find((item) => item.operation === operation);
            const availability = cap?.availability ?? 'unknown';
            return (
              <li
                key={operation}
                data-operation={operation}
                data-availability={availability}
                className="flex items-start justify-between gap-[length:var(--nession-shell-space-2)]"
              >
                <div className="min-w-0 flex-1">
                  <p className={cn('text-foreground', chromeSansRole('secondary'))}>
                    {operationLabel(operation)}
                  </p>
                  <p className={cn('text-muted-foreground', chromeSansRole('caption'))}>
                    {describeOperationReason(cap, 'Support not reported for this runtime')}
                  </p>
                </div>
                <Badge
                  variant={availability === 'available' ? 'secondary' : 'outline'}
                  className="shrink-0"
                >
                  {availability === 'available'
                    ? 'Available'
                    : availability === 'blocked'
                      ? 'Blocked'
                      : 'Unknown'}
                </Badge>
              </li>
            );
          })}
        </ul>
        {canExit && onExitRuntime ? (
          <div className="mt-[var(--nession-shell-space-2)] border-t border-border pt-[var(--nession-shell-space-2)]">
            <Button
              type="button"
              variant="outline"
              size="sm"
              className="w-full"
              data-testid="coding-agent-exit-runtime"
              onClick={() => {
                setOpen(false);
                onExitRuntime();
              }}
            >
              Exit runtime (preserve shell)
            </Button>
          </div>
        ) : null}
      </PopoverContent>
    </Popover>
  );
}

export interface NativeIdentityStripProps {
  providerLabel: string;
  sessionName: string;
  conversationId: string | null;
  runtimeGeneration: number | null;
  statusEntry: RuntimeStatusEntryV2 | null;
  online: boolean;
  viewMode: 'bound' | 'history';
  canExit?: boolean;
  onExitRuntime?: () => void;
  onOpenHistory: () => void;
  onReturnToBound: () => void;
}

export function NativeIdentityStrip({
  providerLabel,
  sessionName,
  conversationId,
  runtimeGeneration,
  statusEntry,
  online,
  viewMode,
  canExit = false,
  onExitRuntime,
  onOpenHistory,
  onReturnToBound,
}: NativeIdentityStripProps) {
  const lifecycleText = !online ? 'Offline' : lifecycleLabel(statusEntry?.state);
  const observeOnly = isObserveOnlyStatus(statusEntry);
  const modeBadge = transportLabel(statusEntry?.control_transport);
  const identityParts = [sessionName];
  if (conversationId) {
    identityParts.push(conversationId);
  }
  if (runtimeGeneration !== null) {
    identityParts.push(`rt-${runtimeGeneration}`);
  }

  return (
    <div
      data-testid="coding-agent-identity-strip"
      className="flex shrink-0 flex-wrap items-center justify-between gap-[length:var(--nession-shell-space-2)] border-b border-border px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-2)]"
    >
      <div className="flex min-w-0 flex-1 flex-col gap-[length:var(--nession-shell-space-1)]">
        <div className="flex min-w-0 flex-wrap items-center gap-[length:var(--nession-shell-space-1)]">
          <span className={cn('truncate text-foreground', chromeSansRole('primary'))}>
            {providerLabel}
          </span>
          <Badge variant={online ? 'secondary' : 'outline'} data-testid="coding-agent-lifecycle-badge">
            {lifecycleText}
          </Badge>
          {modeBadge ? (
            <Badge variant="outline" data-testid="coding-agent-transport-badge">
              {modeBadge}
            </Badge>
          ) : null}
          {viewMode === 'history' ? (
            <Badge variant="outline" data-testid="coding-agent-history-mode-badge">
              Historic · Read-only
            </Badge>
          ) : observeOnly ? (
            <Badge variant="outline" data-testid="coding-agent-observe-only-badge">
              Observe-only
            </Badge>
          ) : null}
        </div>
        <span
          data-testid="coding-agent-identity-meta"
          className={cn('truncate text-muted-foreground', chromeMonoRole('caption'))}
        >
          {identityParts.join(' · ')}
        </span>
      </div>

      <div className="flex shrink-0 items-center gap-[length:var(--nession-shell-space-1)]">
        {viewMode === 'history' ? (
          <Button
            type="button"
            variant="outline"
            size="sm"
            data-testid="coding-agent-return-bound"
            onClick={() => onReturnToBound()}
          >
            Live
          </Button>
        ) : null}
        <Button
          type="button"
          variant="outline"
          size="sm"
          data-testid="coding-agent-history-open"
          onClick={() => onOpenHistory()}
        >
          <History aria-hidden className={ICON_SM} />
          History
        </Button>
        <CapabilitiesPopover
          capabilities={statusEntry?.capabilities ?? []}
          canExit={canExit}
          onExitRuntime={onExitRuntime}
        />
      </div>
    </div>
  );
}
