import { RefreshCw, Server } from 'lucide-react';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { SidebarAgents } from '@/app/patterns/SidebarAgents';
import { DropdownMenuItem } from '@/components/ui/dropdown-menu';
import { SidebarResourceHead, SidebarResourceMenu } from './SidebarResourceHead';
import type { AgentShellProps } from '@/product/agent/types';
import type { Agent } from '@/types';

/**
 * Infrastructure demoted to one disclosable entry below Session history.
 */
export function SidebarAgentsEntry({
  agents,
  activeAgentId,
  onlineCount,
  staleAgentIds = [],
  agentShell,
  onRefresh,
  refreshing,
  open,
  onToggle,
}: {
  agents: Agent[];
  activeAgentId: string | null;
  onlineCount: number;
  staleAgentIds?: string[];
  agentShell?: AgentShellProps;
  /** Manual refresh of the Agent registry (#4602), available in the header. */
  onRefresh?: () => void;
  refreshing?: boolean;
  open: boolean;
  onToggle: () => void;
}) {
  const countLabel = `${agents.length} ${agents.length === 1 ? 'agent' : 'agents'}, ${onlineCount} online`;

  return (
    <div data-testid="sidebar-agents-region" className="shrink-0 border-t">
      <SidebarResourceHead
        icon={Server} label="Agents" count={agents.length}
        toggleId="sidebar-agents-entry" panelId="sidebar-agents-panel"
        accessibleLabel={`Agents and locations. ${countLabel}`}
        open={open} onToggle={onToggle}
        actions={onRefresh && (
          <SidebarResourceMenu label="Agents actions" testId="sidebar-agents-actions">
            <DropdownMenuItem
              aria-label={refreshing ? 'Refreshing agents' : 'Refresh agents'}
              onClick={onRefresh}
              disabled={refreshing}
            >
              <RefreshCw aria-hidden />
              {refreshing ? 'Refreshing…' : 'Refresh'}
            </DropdownMenuItem>
          </SidebarResourceMenu>
        )}
      />
      <div
        id="sidebar-agents-panel"
        data-testid="sidebar-agents-panel"
        hidden={!open}
        className="max-h-[var(--nession-shell-agents-panel-max-height)] overflow-y-auto pb-[var(--nession-shell-space-1)]"
      >
        {open && (agents.length > 0 ? (
          <SidebarAgents
            agents={agents}
            activeAgentId={activeAgentId}
            staleAgentIds={staleAgentIds}
            agentShell={agentShell}
            showSectionHead={false}
          />
        ) : (
          <p className={cn('px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-2)] text-muted-foreground', chromeSansRole('metadata'))}>
            No Agents registered.
          </p>
        ))}
      </div>
    </div>
  );
}
