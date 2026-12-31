import { useState } from 'react';
import { Button } from '@/components/ui/button';
import { Dialog, DialogBody, DialogContent, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { TelemetryConsole } from '@/capabilities/telemetry';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { ServerInfoMenu } from '@/platform/server/components/ServerInfoMenu';
import { SERVER_LABEL } from '@/app/patterns/serverStatusLabel';
import type { ConnectionState } from '@/platform/socket/types';

/**
 * The Web sidebar's service footer (#2851).
 *
 * The old footer mixed the server link with a node count and the active
 * Session's attachment state. This is the server dimension alone: one quiet
 * 5px mark and one sentence. Agents and locations live in their own entry above
 * it, and an offline Agent does not repaint this mark.
 */
export function SidebarServerStatus({
  connectionStatus,
}: {
  connectionStatus: ConnectionState;
}) {
  const [telemetryOpen, setTelemetryOpen] = useState(false);
  const healthy = connectionStatus === 'connected';
  return (
    <div
      data-testid="sidebar-footer"
      className="flex shrink-0 items-center gap-[var(--nession-shell-foot-gap)] border-t px-[var(--nession-shell-space-3)] py-[var(--nession-shell-foot-pad-y)] pb-[max(var(--nession-shell-foot-pad-y),env(safe-area-inset-bottom))]"
    >
      <span
        data-testid="sidebar-server-dot"
        aria-hidden="true"
        className={cn(
          'size-[length:var(--nession-shell-status-dot-size)] shrink-0 rounded-full',
          healthy ? 'bg-[var(--nession-action)]' : 'bg-destructive',
        )}
      />
      <span
        data-testid="sidebar-server-status"
        aria-label={SERVER_LABEL[connectionStatus]}
        className={cn('min-w-0 flex-1 truncate text-muted-foreground', chromeSansRole('caption'))}
      >
        {SERVER_LABEL[connectionStatus]}
      </span>
      <Button
        type="button"
        size="sm"
        variant="ghost"
        data-testid="open-server-telemetry"
        onClick={() => {
          setTelemetryOpen(true);
        }}
      >
        Telemetry
      </Button>
      <ServerInfoMenu variant="footer" />
      <Dialog open={telemetryOpen} onOpenChange={setTelemetryOpen}>
        <DialogContent size="xl" data-testid="server-telemetry-dialog">
          <DialogHeader>
            <DialogTitle>Server Telemetry</DialogTitle>
          </DialogHeader>
          <DialogBody>
            {telemetryOpen ? <TelemetryConsole title="Server Telemetry" /> : null}
          </DialogBody>
        </DialogContent>
      </Dialog>
    </div>
  );
}
