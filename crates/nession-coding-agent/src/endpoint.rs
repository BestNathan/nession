use async_trait::async_trait;
use nession_protocol::contracts::coding_agent::{
    CancelRequestV2, CancelResponseV2, ChangesRequestV1, ChangesResponseV1, ConversationsRequestV3,
    ConversationsResponseV3, EnterRequestV2, EnterResponseV2, EventsSubscribeRequestV1,
    EventsSubscribeResponseV1, ExitRequestV2, ExitResponseV2, MessagesRequestV3,
    MessagesResponseV3, PermissionRespondRequestV1, PermissionRespondResponseV1,
    PermissionsRequestV1, PermissionsResponseV1, ProvidersRequestV3, ProvidersResponseV3,
    ReceiptLookupRequestV1, ReceiptLookupResponseV1, StatusRequestV2, StatusResponseV2,
    SubmitRequestV2, SubmitResponseV2, WIRE_CANCEL, WIRE_CHANGES, WIRE_CONVERSATIONS, WIRE_ENTER,
    WIRE_EVENTS_SUBSCRIBE, WIRE_EXIT, WIRE_MESSAGES, WIRE_PERMISSIONS, WIRE_PERMISSION_RESPOND,
    WIRE_PROVIDERS, WIRE_RECEIPT, WIRE_STATUS, WIRE_SUBMIT,
};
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
    CancelOutcome, EnterOutcome, ExitOutcome, HistoryPage, MessagePage, Refusal, RefusalDetail,
    RefusalDiagnostic, SubmitOutcome,
};
use status::ProviderStatus;

/// Agent-owned admission and the shared service behind both transport surfaces.
#[async_trait]
pub trait Endpoint: Send + Sync {
    async fn providers(
        &self,
        arguments: providers::ProvidersArguments,
    ) -> Result<Vec<providers::ProviderEntry>, Refusal>;
    async fn status(
        &self,
        arguments: status::StatusArguments,
    ) -> Result<Vec<ProviderStatus>, Refusal>;
    async fn enter(&self, arguments: enter::EnterArguments) -> Result<EnterOutcome, Refusal>;
    /// Variant of [`Self::enter`] returning structured [`RefusalDetail`] diagnostics (`#5899`).
    async fn enter_detailed(
        &self,
        arguments: enter::EnterArguments,
    ) -> Result<EnterOutcome, RefusalDetail> {
        self.enter(arguments).await.map_err(RefusalDetail::from)
    }
    async fn submit(&self, arguments: submit::SubmitArguments) -> Result<SubmitOutcome, Refusal>;
    async fn submit_diagnosed(
        &self,
        arguments: submit::SubmitArguments,
    ) -> Result<SubmitOutcome, RefusalDiagnostic> {
        self.submit(arguments)
            .await
            .map_err(|r| RefusalDiagnostic::from_refusal("nession_coding_agent_submit", r))
    }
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

    // ── Unified Coding Agent Protocol v2/v3/v1 (#5720) ──────────────────
    async fn providers_v3(
        &self,
        request: ProvidersRequestV3,
    ) -> Result<ProvidersResponseV3, Refusal>;
    async fn status_v2(&self, request: StatusRequestV2) -> Result<StatusResponseV2, Refusal>;
    async fn conversations_v3(
        &self,
        request: ConversationsRequestV3,
    ) -> Result<ConversationsResponseV3, Refusal>;
    async fn messages_v3(&self, request: MessagesRequestV3) -> Result<MessagesResponseV3, Refusal>;
    async fn changes_v1(&self, request: ChangesRequestV1) -> Result<ChangesResponseV1, Refusal>;
    async fn permissions_v1(
        &self,
        request: PermissionsRequestV1,
    ) -> Result<PermissionsResponseV1, Refusal>;
    async fn enter_v2(&self, request: EnterRequestV2) -> Result<EnterResponseV2, Refusal>;
    async fn submit_v2(&self, request: SubmitRequestV2) -> Result<SubmitResponseV2, Refusal>;
    async fn cancel_v2(&self, request: CancelRequestV2) -> Result<CancelResponseV2, Refusal>;
    async fn exit_v2(&self, request: ExitRequestV2) -> Result<ExitResponseV2, Refusal>;
    async fn permission_respond_v1(
        &self,
        request: PermissionRespondRequestV1,
    ) -> Result<PermissionRespondResponseV1, Refusal>;
    async fn receipt_v1(
        &self,
        request: ReceiptLookupRequestV1,
    ) -> Result<ReceiptLookupResponseV1, Refusal>;
    async fn events_subscribe_v1(
        &self,
        request: EventsSubscribeRequestV1,
    ) -> Result<EventsSubscribeResponseV1, Refusal>;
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

    macro_rules! dispatch_unified {
        ($request:ty, $method:ident, $version:literal) => {{
            async {
                let request: $request =
                    serde_json::from_value(payload).map_err(|_| Refusal::InvalidArgument)?;
                if request.contract_version != $version {
                    return Err(Refusal::Unsupported);
                }
                let result = endpoint.$method(request).await?;
                serde_json::to_value(result).map_err(|_| Refusal::BackendError)
            }
            .await
        }};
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
                session: None,
            }),
            |rows: Vec<providers::ProviderEntry>| rows.into_iter().map(Into::into).collect(),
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

        // ── Unified Coding Agent Protocol v2/v3/v1 (#5720) ──────────────
        (WIRE_PROVIDERS, Some(3)) => dispatch_unified!(ProvidersRequestV3, providers_v3, 3),
        (WIRE_STATUS, Some(2)) => dispatch_unified!(StatusRequestV2, status_v2, 2),
        (WIRE_CONVERSATIONS, Some(3)) => {
            dispatch_unified!(ConversationsRequestV3, conversations_v3, 3)
        }
        (WIRE_MESSAGES, Some(3)) => dispatch_unified!(MessagesRequestV3, messages_v3, 3),
        (WIRE_CHANGES, Some(1)) => dispatch_unified!(ChangesRequestV1, changes_v1, 1),
        (WIRE_PERMISSIONS, Some(1)) => dispatch_unified!(PermissionsRequestV1, permissions_v1, 1),
        (WIRE_ENTER, Some(2)) => dispatch_unified!(EnterRequestV2, enter_v2, 2),
        (WIRE_SUBMIT, Some(2)) => dispatch_unified!(SubmitRequestV2, submit_v2, 2),
        (WIRE_CANCEL, Some(2)) => dispatch_unified!(CancelRequestV2, cancel_v2, 2),
        (WIRE_EXIT, Some(2)) => dispatch_unified!(ExitRequestV2, exit_v2, 2),
        (WIRE_PERMISSION_RESPOND, Some(1)) => {
            dispatch_unified!(PermissionRespondRequestV1, permission_respond_v1, 1)
        }
        (WIRE_RECEIPT, Some(1)) => dispatch_unified!(ReceiptLookupRequestV1, receipt_v1, 1),
        (WIRE_EVENTS_SUBSCRIBE, Some(1)) => {
            dispatch_unified!(EventsSubscribeRequestV1, events_subscribe_v1, 1)
        }

        (wire, None) if crate::protocol::serves(wire) => Err(Refusal::InvalidArgument),
        (wire, _) if crate::protocol::serves(wire) => Err(Refusal::Unsupported),
        _ => return None,
    })
}
