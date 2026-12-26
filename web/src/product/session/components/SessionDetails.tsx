import { formatAbsoluteTime, formatRelativeTime } from '@/shared/lib/format';
import { ConnectionStatus } from '@/product/session/patterns/ConnectionStatus';
import type { DomainState } from '@/product/session/model/domainState';
import type { Session } from '@/types';
import {
  DetailFact,
  DetailFacts,
  DetailHeader,
  DetailSection,
  DetailSurface,
} from '@/components/ui/resource-detail';
import { chromeMonoRole } from '@/shared/typography/chromeRoles';
import { useSessionMetadata } from '@/product/session/hooks/useSessionMetadata';
import { useSessionAttention } from '@/product/session/hooks/sessionAttentionState';
import { resolveSessionCodingAgentBinding } from '@/product/session/model/sessionAttention';
import { metadataDisplayTitle } from '@/product/session/model/sessionMetadata';
import { SessionMetadataSection } from '@/product/session/components/SessionMetadataSection';

function truncateId(id: string): string {
  return id.length > 16 ? `${id.slice(0, 8)}…${id.slice(-4)}` : id;
}

export interface SessionDetailsProps {
  session: Session;
  state: DomainState;
  /** The row menu's Edit details action opens the editor directly. */
  initialEditing?: boolean;
}

/**
 * The Session Workspace view (#2789).
 *
 * Runtime facts (identity, connection, windows, activity) come from the
 * Session DTO and stay read-only. The user-owned work context — title,
 * description, tags — is edited in `SessionMetadataSection`, which saves
 * through the Agent-owned metadata store. The tmux name and `session_id` are
 * never part of the edit: the title is a display alias.
 */
export function SessionDetails({ session, state, initialEditing = false }: SessionDetailsProps) {
  const entry = useSessionMetadata(session.session_id);
  const { executionBySession } = useSessionAttention();
  const codingAgentBinding = resolveSessionCodingAgentBinding(
    session,
    executionBySession,
    state.agent.channel === 'online',
  );

  return (
    <DetailSurface data-testid="session-details" className="p-[var(--nession-shell-space-4)]">
      <DetailHeader
        level="h2"
        title={metadataDisplayTitle(entry.metadata, session.session_name)}
        titleTestId="session-title"
        meta={<span className={chromeMonoRole('metadata')}>{session.session_id}</span>}
      />

      <ConnectionStatus state={state} />

      <DetailSection title="Runtime" level="h3">
        <DetailFacts className="gap-[var(--nession-rhythm-field-stack)]">
          <DetailFact label="Windows" inline>
            {session.window_count}
          </DetailFact>
          <DetailFact label="Last activity" inline>
            {formatRelativeTime(session.last_activity)}
          </DetailFact>
          {entry.metadata?.created_at ? (
            <DetailFact label="Created" inline testId="session-metadata-created">
              {formatAbsoluteTime(new Date(entry.metadata.created_at * 1000).toISOString())}
            </DetailFact>
          ) : null}
        </DetailFacts>
      </DetailSection>

      {codingAgentBinding ? (
        <DetailSection title="Coding Agent" level="h3" testId="session-coding-agent-section">
          <DetailFacts className="gap-[var(--nession-rhythm-field-stack)]">
            <DetailFact label="Provider" inline valueTestId="session-binding-provider">
              {codingAgentBinding.provider_id}
            </DetailFact>
            <DetailFact label="Binding" inline valueTestId="session-binding-state">
              {codingAgentBinding.binding_reason
                ? `${codingAgentBinding.binding_state} (${codingAgentBinding.binding_reason})`
                : codingAgentBinding.binding_state}
            </DetailFact>
            <DetailFact label="Activity" inline valueTestId="session-binding-activity">
              {codingAgentBinding.waiting_reason
                ? `${codingAgentBinding.activity} (${codingAgentBinding.waiting_reason})`
                : codingAgentBinding.activity}
            </DetailFact>
            <DetailFact label="Freshness" inline valueTestId="session-binding-freshness">
              {codingAgentBinding.freshness}
            </DetailFact>
            {codingAgentBinding.conversation_id ? (
              <DetailFact
                label="Conversation"
                inline
                mono
                valueTestId="session-binding-conversation"
              >
                <span title={codingAgentBinding.conversation_id}>
                  {truncateId(codingAgentBinding.conversation_id)}
                </span>
              </DetailFact>
            ) : codingAgentBinding.last_verified_conversation_id ? (
              <DetailFact
                label="Last verified"
                inline
                mono
                valueTestId="session-binding-last-verified"
              >
                <span title={codingAgentBinding.last_verified_conversation_id}>
                  {truncateId(codingAgentBinding.last_verified_conversation_id)}
                </span>
              </DetailFact>
            ) : null}
          </DetailFacts>
        </DetailSection>
      ) : null}

      <SessionMetadataSection
        session={session}
        entry={entry}
        initialEditing={initialEditing}
        editingDisabled={state.agent.channel !== 'online'}
      />
    </DetailSurface>
  );
}
