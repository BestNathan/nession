import { AppPageHeader } from '@/app/patterns/AppPageHeader';
import { TelemetryConsole } from '@/capabilities/telemetry';
import {
  AgentLifecycleDetail,
  type AgentLifecycleDetailProps,
} from '@/product/agent/components/AgentLifecycleDetail';
import { agentDisplayName } from '@/shared/lib/format';

/** App: one pushed depth with exactly one host-owned Back/Header (#5660). */
export function AppAgentDetail(props: AgentLifecycleDetailProps & { onBack: () => void }) {
  const { onBack, ...rest } = props;
  const title = rest.agent
    ? agentDisplayName(rest.agent)
    : rest.committedAgentLabel ?? rest.agentId;

  return (
    <div
      data-testid="app-agent-detail"
      className="flex h-full min-h-0 flex-col bg-background"
    >
      <AppPageHeader
        backLabel="Sessions"
        onBack={onBack}
        title={title}
        titleTestId="agent-detail-title"
      />
      <div className="flex min-h-0 flex-1 flex-col overflow-y-auto">
        <AgentLifecycleDetail
          {...rest}
          telemetrySlot={
            rest.agent ? (
              <details
                data-testid="agent-telemetry-disclosure"
                className="border-t border-border pt-[var(--nession-shell-space-3)]"
              >
                <summary className="cursor-pointer text-foreground">Telemetry</summary>
                <div className="pt-[var(--nession-shell-space-3)]">
                  <TelemetryConsole
                    targetNodeId={rest.agent.agent_id}
                    title={`Telemetry · ${title}`}
                  />
                </div>
              </details>
            ) : undefined
          }
        />
      </div>
    </div>
  );
}
