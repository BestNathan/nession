import { useState, type ReactNode } from 'react';
import { Info, List, MoreHorizontal, Trash2 } from 'lucide-react';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import { agentDisplayName } from '@/shared/lib/format';
import { SidebarSectionHead } from '@/app/patterns/SidebarSectionHead';
import { RefreshButton } from '@/components/ui/RefreshButton';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import type { AgentShellProps } from '@/product/agent/types';
import type { Agent } from '@/types';

export interface SidebarAgentsProps {
  agents: Agent[];
  /** The agent the active Session runs on, if any. */
  activeAgentId: string | null;
  staleAgentIds?: string[];
  agentShell?: AgentShellProps;
  variant?: 'web' | 'app';
  /** Optional trailing control in the section head. */
  action?: ReactNode;
  /** Whether to draw the section's own "Agents" head. */
  showSectionHead?: boolean;
  /** Optional manual refresh of the Agent registry (#4602). */
  onRefresh?: () => void;
  refreshing?: boolean;
}

function removeDisabledReason(agent: Agent, isStale: boolean): string | null {
  if (agent.status === 'online' && !isStale) {
    return 'Online agents cannot be removed. Stop or disconnect first.';
  }
  if (agent.status === 'degraded' || isStale) {
    return 'Connectivity is unknown/stale. Wait for confirmed offline state.';
  }
  return null;
}

function AgentRowMenu({
  agent,
  isStale,
  agentShell,
  variant,
}: {
  agent: Agent;
  isStale: boolean;
  agentShell: AgentShellProps;
  variant: 'web' | 'app';
}) {
  const [open, setOpen] = useState(false);
  const name = agentDisplayName(agent);
  const disabledReason = removeDisabledReason(agent, isStale);

  return (
    <Popover open={open} onOpenChange={setOpen} modal={false}>
      <PopoverTrigger
        render={
          <button
            type="button"
            data-testid={`agent-row-menu-trigger-${agent.agent_id}`}
            data-agent-id={agent.agent_id}
            aria-label={`Actions for ${name}`}
            aria-haspopup="menu"
            className={cn(
              'inline-flex shrink-0 items-center justify-center rounded-[var(--nession-radius-control)] text-muted-foreground hover:bg-accent hover:text-accent-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
              variant === 'app'
                ? 'size-[length:var(--nession-control-lg)]'
                : 'size-[length:var(--nession-control-sm)]',
            )}
          />
        }
      >
        <MoreHorizontal className="size-[length:var(--nession-icon-sm)]" aria-hidden />
      </PopoverTrigger>
      <PopoverContent
        data-testid="agent-row-menu"
        side={variant === 'web' ? 'right' : 'top'}
        align="start"
        sideOffset={6}
        className="w-[var(--nession-projects-menu-width)] p-[var(--nession-shell-space-1)]"
      >
        <div
          role="menu"
          aria-label={`Actions for ${name}`}
          className="flex flex-col gap-[var(--nession-shell-space-1)]"
        >
          <button
            type="button"
            role="menuitem"
            data-testid="agent-menu-details"
            className={cn(
              'flex w-full items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-left hover:bg-accent hover:text-accent-foreground',
              variant === 'app' && 'min-h-[length:var(--nession-control-lg)]',
              chromeSansRole('secondary'),
            )}
            onClick={() => {
              setOpen(false);
              agentShell.onOpenDetails(agent);
            }}
          >
            <Info className="size-[length:var(--nession-icon-sm)] shrink-0" aria-hidden />
            <span>Details</span>
          </button>
          <button
            type="button"
            role="menuitem"
            data-testid="agent-menu-view-sessions"
            className={cn(
              'flex w-full items-center gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-left hover:bg-accent hover:text-accent-foreground',
              variant === 'app' && 'min-h-[length:var(--nession-control-lg)]',
              chromeSansRole('secondary'),
            )}
            onClick={() => {
              setOpen(false);
              agentShell.onViewSessions(agent);
            }}
          >
            <List className="size-[length:var(--nession-icon-sm)] shrink-0" aria-hidden />
            <span>View sessions</span>
          </button>
          <div role="separator" className="my-[var(--nession-shell-space-1)] border-t border-border" />
          <button
            type="button"
            role="menuitem"
            data-testid="agent-menu-remove"
            disabled={disabledReason !== null}
            className={cn(
              'flex w-full items-start gap-[var(--nession-shell-space-2)] rounded-[var(--nession-radius-control)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-space-1)] text-left',
              variant === 'app' && 'min-h-[length:var(--nession-control-lg)]',
              disabledReason
                ? 'cursor-not-allowed opacity-60 text-muted-foreground'
                : 'text-destructive hover:bg-destructive/10',
              chromeSansRole('secondary'),
            )}
            onClick={() => {
              setOpen(false);
              agentShell.onStartRemove(agent);
            }}
          >
            <Trash2 className="size-[length:var(--nession-icon-sm)] shrink-0" aria-hidden />
            <span className="flex min-w-0 flex-col">
              <span>Remove agent</span>
              {disabledReason ? (
                <span className={cn('text-muted-foreground', chromeSansRole('caption'))}>
                  {disabledReason}
                </span>
              ) : null}
            </span>
          </button>
        </div>
      </PopoverContent>
    </Popover>
  );
}

/**
 * Infrastructure identity, revealed on demand.
 *
 * When `agentShell` is supplied (#5660), each row exposes an accessible
 * non-modal ellipsis menu (`Details`, `View sessions`, `Remove agent`) without
 * changing row height or making Agent a mandatory navigation parent.
 */
export function SidebarAgents({
  agents,
  activeAgentId,
  staleAgentIds = [],
  agentShell,
  variant = 'web',
  action,
  showSectionHead = true,
  onRefresh,
  refreshing,
}: SidebarAgentsProps) {
  if (
    agents.length === 0 &&
    (!showSectionHead || (action === undefined && onRefresh === undefined))
  ) {
    return null;
  }

  const headAction =
    onRefresh !== undefined ? (
      <span className="flex items-center gap-[var(--nession-shell-space-1)]">
        {action}
        <RefreshButton
          onClick={() => onRefresh()}
          loading={refreshing ?? false}
          variant="ghost"
          ariaLabel="Refresh agents"
        />
      </span>
    ) : (
      action
    );

  return (
    <section
      data-testid="sidebar-agents"
      aria-label="Agents"
      className="flex shrink-0 flex-col px-[var(--nession-shell-space-2)]"
    >
      {showSectionHead ? <SidebarSectionHead label="Agents" action={headAction} /> : null}
      <ul className="flex flex-col">
        {agents.map((agent) => {
          const active = agent.agent_id === activeAgentId;
          const isStale = staleAgentIds.includes(agent.agent_id);
          const online = agent.status === 'online' && !isStale;
          const statusTitle = isStale && agent.status !== 'offline' ? 'unknown/stale' : agent.status;
          const name = agentDisplayName(agent);
          return (
            <li
              key={agent.agent_id}
              data-testid={`sidebar-agent-${agent.agent_id}`}
              data-agent-active={active ? 'true' : undefined}
              title={`${name} — ${online ? 'online' : statusTitle}`}
              className={cn(
                'flex w-full items-center gap-[var(--nession-shell-space-1)] rounded-[var(--nession-shell-session-row-radius)] px-[var(--nession-shell-space-2)] py-[var(--nession-shell-node-row-pad-y)]',
                chromeSansRole('secondary'),
                active ? 'text-foreground' : 'text-[color:var(--nession-text-secondary)]',
              )}
            >
              <span
                aria-hidden
                className={cn(
                  'size-[length:var(--nession-shell-status-dot-size)] shrink-0 rounded-full',
                  active ? 'bg-foreground' : 'bg-border',
                )}
              />
              <span className="min-w-0 flex-1 truncate">{name}</span>
              <span className="shrink-0 tabular-nums">{agent.session_count}</span>
              {agentShell ? (
                <AgentRowMenu
                  agent={agent}
                  isStale={isStale}
                  agentShell={agentShell}
                  variant={variant}
                />
              ) : null}
            </li>
          );
        })}
      </ul>
    </section>
  );
}
