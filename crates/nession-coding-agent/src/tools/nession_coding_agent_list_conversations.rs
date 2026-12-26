use crate::protocol::conversations::v2::ConversationsArguments;
use crate::HistoryPage;

tool!(
    "nession_coding_agent_list_conversations",
    "Page through recent conversations in authorized storage. The optional session argument (<session_name> or <agent_id>:<session_name>) resolves that Session's authorized HistoryScope storage — it does NOT filter strictly to conversations currently bound to that Session runtime.",
    conversations,
    ConversationsArguments,
    HistoryPage
);
