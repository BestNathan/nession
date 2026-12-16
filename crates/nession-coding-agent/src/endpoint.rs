use async_trait::async_trait;
use serde_json::Value;

use crate::protocol::{
    cancel::v1 as cancel,
    conversations::{v1 as conversations_v1, v2 as conversations},
    enter::v1 as enter,
    exit::v1 as exit,
    messages::{v1 as messages_v1, v2 as messages},
    providers::{v1 as providers_v1, v2 as providers},
    status::v1 as status,
    submit::v1 as submit,
};

use crate::{
    CancelOutcome, EnterOutcome, ExitOutcome, HistoryPage, MessagePage, ProviderDescriptor,
    Refusal, SubmitOutcome,
};
use status::ProviderStatus;

/// Agent-owned admission and the shared service behind both transport surfaces.
#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn providers(
        &self,
        arguments: providers::ProvidersArguments,
    ) -> Result<Vec<ProviderDescriptor>, Refusal>;
    async fn status(
        &self,
        arguments: status::StatusArguments,
    ) -> Result<Vec<ProviderStatus>, Refusal>;
    async fn enter(&self, arguments: enter::EnterArguments) -> Result<EnterOutcome, Refusal>;
    async fn submit(&self, arguments: submit::SubmitArguments) -> Result<SubmitOutcome, Refusal>;
    async fn cancel(&self, arguments: cancel::CancelArguments) -> Result<CancelOutcome, Refusal>;
    async fn exit(&self, arguments: exit::ExitArguments) -> Result<ExitOutcome, Refusal>;
    async fn conversations(
        &self,
        arguments: conversations::ConversationsArguments,
    ) -> Result<HistoryPage, Refusal>;
    async fn messages(
        &self,
        arguments: messages::MessagesArguments,
    ) -> Result<MessagePage, Refusal>;
}

/// Dispatch one of the service's Units. The Agent authenticates before entry.
pub async fn dispatch_websocket(
    endpoint: &dyn Endpoint,
    wire: &str,
    payload: Value,
) -> Option<Result<Value, Refusal>> {
    macro_rules! dispatch {
        ($unit:ident, $request:ident, $response:ident, $method:ident, $version:literal, $input:expr, $output:expr $(,)?) => {{
            async {
                let request: $unit::$request =
                    serde_json::from_value(payload).map_err(|_| Refusal::InvalidArgument)?;
                let result = endpoint
                    .$method(($input)(request.into_arguments()?)?)
                    .await?;
                serde_json::to_value($unit::$response {
                    contract_version: $version,
                    result: ($output)(result),
                })
                .map_err(|_| Refusal::BackendError)
            }
            .await
        }};
        ($unit:ident, $request:ident, $response:ident, $version:literal) => {
            dispatch!(
                $unit,
                $request,
                $response,
                $unit,
                $version,
                Ok,
                std::convert::identity
            )
        };
    }

    let version = payload.get("contract_version").and_then(Value::as_u64);
    Some(match (wire, version) {
        (providers::WIRE, Some(1)) => dispatch!(
            providers_v1,
            ProvidersRequestV1,
            ProvidersResponseV1,
            providers,
            1,
            |args: providers_v1::ProvidersArguments| Ok(providers::ProvidersArguments {
                agent_id: args.agent_id,
            }),
            |rows: Vec<ProviderDescriptor>| rows.into_iter().map(Into::into).collect(),
        ),
        (conversations::WIRE, Some(1)) => dispatch!(
            conversations_v1,
            ConversationsRequestV1,
            ConversationsResponseV1,
            conversations,
            1,
            |args: conversations_v1::ConversationsArguments| Ok(
                conversations::ConversationsArguments {
                    agent_id: args.agent_id,
                    provider_id: args.provider_id,
                    session: None,
                    storage_scope_id: Some(args.storage_scope_id),
                    cwd: args.cwd,
                    cursor: args.cursor,
                    limit: args.limit,
                }
            ),
            std::convert::identity,
        ),
        (messages::WIRE, Some(1)) => dispatch!(
            messages_v1,
            MessagesRequestV1,
            MessagesResponseV1,
            messages,
            1,
            |args: messages_v1::MessagesArguments| {
                let messages_v1::MessageTarget::Conversation { conversation_ref } = args.target
                else {
                    return Err(Refusal::Unsupported);
                };
                Ok(messages::MessagesArguments {
                    agent_id: args.agent_id,
                    conversation_ref,
                    cursor: args.cursor,
                    limit: args.limit,
                })
            },
            std::convert::identity,
        ),
        (providers::WIRE, Some(2)) => {
            dispatch!(providers, ProvidersRequestV2, ProvidersResponseV2, 2)
        }
        (conversations::WIRE, Some(2)) => dispatch!(
            conversations,
            ConversationsRequestV2,
            ConversationsResponseV2,
            2
        ),
        (messages::WIRE, Some(2)) => dispatch!(messages, MessagesRequestV2, MessagesResponseV2, 2),
        (status::WIRE, Some(1)) => dispatch!(status, StatusRequestV1, StatusResponseV1, 1),
        (enter::WIRE, Some(1)) => dispatch!(enter, EnterRequestV1, EnterResponseV1, 1),
        (submit::WIRE, Some(1)) => dispatch!(submit, SubmitRequestV1, SubmitResponseV1, 1),
        (cancel::WIRE, Some(1)) => dispatch!(cancel, CancelRequestV1, CancelResponseV1, 1),
        (exit::WIRE, Some(1)) => dispatch!(exit, ExitRequestV1, ExitResponseV1, 1),
        (wire, None) if crate::protocol::serves(wire) => Err(Refusal::InvalidArgument),
        (wire, _) if crate::protocol::serves(wire) => Err(Refusal::Unsupported),
        _ => return None,
    })
}
