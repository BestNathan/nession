import { ConversationList } from '@/shared/ai-conversation';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import { WorkspaceBoundedScrollport } from '@/components/ui/workspace-scrollport';
import { cn } from '@/shared/lib/utils';
import { chromeSansRole } from '@/shared/typography/chromeRoles';
import type {
  CodingAgentConversationRef,
  ConversationSummaryV3,
} from '@/generated/protocol/coding-agent/agent-coding-agent-messages/v3';
import type { ControlTransport } from '@/generated/protocol/coding-agent/agent-coding-agent-status/v2';
import { conversationRefKey, projectConversationSummary } from '../model/projection';

export interface NativeHistoryPanelProps {
  conversations: readonly ConversationSummaryV3[];
  boundConversationKey: string | null;
  activeConversationKey: string | null;
  canResume: boolean;
  isAgyProvider?: boolean;
  touch?: boolean;
  onSelect: (conversationRef: CodingAgentConversationRef) => void;
  onResume: (conversationRef: CodingAgentConversationRef, controlTransport?: ControlTransport) => void;
  onClose?: () => void;
}

export function NativeHistoryPanel({
  conversations,
  boundConversationKey,
  activeConversationKey,
  canResume,
  isAgyProvider = false,
  touch = false,
  onSelect,
  onResume,
  onClose,
}: NativeHistoryPanelProps) {
  const byKey = new Map(
    conversations.map((item) => [conversationRefKey(item.conversation_ref), item]),
  );
  const projected = conversations.map((item) => {
    const key = conversationRefKey(item.conversation_ref);
    const isBound = boundConversationKey !== null && key === boundConversationKey;
    return {
      ...projectConversationSummary(item, isBound),
      title: isBound
        ? `${item.title ?? item.conversation_ref.provider_conversation_id} (Bound)`
        : (item.title ?? item.conversation_ref.provider_conversation_id),
    };
  });

  const activeItem = activeConversationKey ? byKey.get(activeConversationKey) : undefined;
  const activeIsHistoric =
    activeConversationKey !== null && activeConversationKey !== boundConversationKey;

  return (
    <div
      data-testid="coding-agent-history-panel"
      className="flex min-h-0 flex-1 flex-col overflow-hidden"
    >
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-[length:var(--nession-shell-space-2)] border-b border-border px-[length:var(--nession-shell-space-3)] py-[length:var(--nession-shell-space-2)]">
        <div className="flex items-center gap-[length:var(--nession-shell-space-2)]">
          <span className={cn('text-foreground', chromeSansRole('primary'))}>
            Conversations
          </span>
          <Badge variant="outline">
            {boundConversationKey ? 'Bound + History' : 'History only'}
          </Badge>
        </div>
        <div className="flex flex-wrap items-center gap-[length:var(--nession-shell-space-2)]">
          {activeIsHistoric && activeItem && canResume ? (
            isAgyProvider ? (
              <>
                <Button
                  type="button"
                  size="sm"
                  data-testid="coding-agent-resume-button"
                  onClick={() => onResume(activeItem.conversation_ref, 'managed_pty')}
                >
                  Resume PTY
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  data-testid="coding-agent-resume-acp-button"
                  onClick={() => onResume(activeItem.conversation_ref, 'native_acp')}
                >
                  Resume ACP
                </Button>
              </>
            ) : (
              <Button
                type="button"
                size="sm"
                data-testid="coding-agent-resume-button"
                onClick={() => onResume(activeItem.conversation_ref)}
              >
                Resume selected
              </Button>
            )
          ) : null}
          {onClose ? (
            <Button
              type="button"
              variant="outline"
              size="sm"
              data-testid="coding-agent-history-close"
              onClick={() => onClose()}
            >
              Close
            </Button>
          ) : null}
        </div>
      </div>

      <WorkspaceBoundedScrollport
        data-testid="coding-agent-history-scroll"
        className="p-[length:var(--nession-shell-space-3)]"
      >
        {projected.length === 0 ? (
          <p className={cn('text-muted-foreground', chromeSansRole('secondary'))}>
            No conversations were found in this Session&apos;s authorized history scope.
          </p>
        ) : (
          <ConversationList
            conversations={projected}
            openId={activeConversationKey}
            touch={touch}
            onSelect={(id) => {
              const found = byKey.get(id);
              if (found) {
                onSelect(found.conversation_ref);
              }
            }}
          />
        )}
      </WorkspaceBoundedScrollport>
    </div>
  );
}
