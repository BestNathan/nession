use crate::protocol::conversations::v2::ConversationsArguments;
use crate::HistoryPage;

tool!(
    "nession_coding_agent_list_conversations",
    "Page through recent conversations in authorized storage, optionally selected by Session or scope ID.",
    conversations,
    ConversationsArguments,
    HistoryPage
);
