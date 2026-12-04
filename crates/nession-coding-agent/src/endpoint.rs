use async_trait::async_trait;
use serde_json::Value;

use crate::protocol::{
    cancel::v1 as cancel, conversations::v1 as conversations, enter::v1 as enter, exit::v1 as exit,
    messages::v1 as messages, providers::v1 as providers, status::v1 as status,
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
        ($unit:ident, $request:ident, $response:ident) => {{
            async {
                let request: $unit::$request =
                    serde_json::from_value(payload).map_err(|_| Refusal::InvalidArgument)?;
                let result = endpoint.$unit(request.into_arguments()?).await?;
                serde_json::to_value($unit::$response {
                    contract_version: 1,
                    result,
                })
                .map_err(|_| Refusal::BackendError)
            }
            .await
        }};
    }
    Some(match wire {
        providers::WIRE => dispatch!(providers, ProvidersRequestV1, ProvidersResponseV1),
        status::WIRE => dispatch!(status, StatusRequestV1, StatusResponseV1),
        enter::WIRE => dispatch!(enter, EnterRequestV1, EnterResponseV1),
        submit::WIRE => dispatch!(submit, SubmitRequestV1, SubmitResponseV1),
        cancel::WIRE => dispatch!(cancel, CancelRequestV1, CancelResponseV1),
        exit::WIRE => dispatch!(exit, ExitRequestV1, ExitResponseV1),
        conversations::WIRE => dispatch!(
            conversations,
            ConversationsRequestV1,
            ConversationsResponseV1
        ),
        messages::WIRE => dispatch!(messages, MessagesRequestV1, MessagesResponseV1),
        _ => return None,
    })
}
