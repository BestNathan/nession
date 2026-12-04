use crate::protocol::conversations::v1::ConversationsArguments;
use crate::HistoryPage;

tool!(
    "nession_coding_agent_list_conversations",
    "Page through recent conversations in an authorized storage scope.",
    conversations,
    ConversationsArguments,
    HistoryPage
);
