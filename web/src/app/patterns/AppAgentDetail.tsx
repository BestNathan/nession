import { useState } from 'react';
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
  const [telemetryOpen, setTelemetryOpen] = useState(false);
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
                onToggle={(e) => {
                  setTelemetryOpen(e.currentTarget.open);
                }}
              >
                <summary className="cursor-pointer text-foreground">Telemetry</summary>
                {telemetryOpen ? (
                  <div className="pt-[var(--nession-shell-space-3)]">
                    <TelemetryConsole
                      targetNodeId={rest.agent.agent_id}
                      title={`Telemetry · ${title}`}
                    />
                  </div>
                ) : null}
              </details>
            ) : undefined
          }
        />
      </div>
    </div>
  );
}
