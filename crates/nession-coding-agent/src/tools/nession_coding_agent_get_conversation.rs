use crate::protocol::messages::v1::MessagesArguments;
use crate::MessagePage;

tool!(
    "nession_coding_agent_get_conversation",
    "Read an ordered page from an explicitly selected conversation.",
    messages,
    MessagesArguments,
    MessagePage
);
