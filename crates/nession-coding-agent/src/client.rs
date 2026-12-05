//! Typed relay client over the existing Nession Server connection.

use nession_client::{ClientConnection, ClientError, UnitRequest};
use nession_protocol::{
    resolve, ContractVersion, IdentityError, ProtocolError, ProtocolId, ProtocolManifest,
};
use serde::Deserialize;

use crate::protocol::{
    cancel::v1 as cancel, conversations::v1 as conversations, enter::v1 as enter, exit::v1 as exit,
    messages::v1 as messages, providers::v1 as providers, status::v1 as status,
    submit::v1 as submit,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("agent does not own the supplied manifest")]
    WrongOwner,
    #[error(transparent)]
    Identity(#[from] IdentityError),
    #[error(transparent)]
    Contract(#[from] ProtocolError),
    #[error(transparent)]
    Transport(#[from] ClientError),
    #[error("coding agent request refused: {0}")]
    Refused(String),
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Reply<T> {
    Success(T),
    Refused { error: String },
}

/// An explicitly addressed consumer of the owning Agent's negotiated contract.
pub struct Client<'a> {
    connection: &'a mut ClientConnection,
    manifest: &'a ProtocolManifest,
}

impl<'a> Client<'a> {
    pub fn new(connection: &'a mut ClientConnection, manifest: &'a ProtocolManifest) -> Self {
        Self {
            connection,
            manifest,
        }
    }
}

macro_rules! operation {
    ($operation:ident, $arguments:ty, $request:ty, $response:ty, $wire:expr) => {
        impl UnitRequest for $request {
            type Reply = Reply<$response>;
        }

        impl Client<'_> {
            pub async fn $operation(&mut self, arguments: $arguments) -> Result<$response, Error> {
                if self.manifest.provider != arguments.agent_id {
                    return Err(Error::WrongOwner);
                }
                let id = ProtocolId::new($wire)?;
                resolve(&id, &[ContractVersion::V1], self.manifest)?;
                let payload = <$request>::from(arguments);
                // not-protocol: this typed method is emitted with the owning Unit's WIRE.
                let envelope = nession_client::proto_msg($wire, payload);
                match self.connection.request(envelope).await? {
                    Reply::Success(response) if response.contract_version == 1 => Ok(response),
                    Reply::Success(_) => Err(Error::Refused("unexpected_contract_version".into())),
                    Reply::Refused { error } => Err(Error::Refused(error)),
                }
            }
        }
    };
}

operation!(
    providers,
    providers::ProvidersArguments,
    providers::ProvidersRequestV1,
    providers::ProvidersResponseV1,
    providers::WIRE
);
operation!(
    status,
    status::StatusArguments,
    status::StatusRequestV1,
    status::StatusResponseV1,
    status::WIRE
);
operation!(
    enter,
    enter::EnterArguments,
    enter::EnterRequestV1,
    enter::EnterResponseV1,
    enter::WIRE
);
operation!(
    submit,
    submit::SubmitArguments,
    submit::SubmitRequestV1,
    submit::SubmitResponseV1,
    submit::WIRE
);
operation!(
    cancel,
    cancel::CancelArguments,
    cancel::CancelRequestV1,
    cancel::CancelResponseV1,
    cancel::WIRE
);
operation!(
    exit,
    exit::ExitArguments,
    exit::ExitRequestV1,
    exit::ExitResponseV1,
    exit::WIRE
);
operation!(
    conversations,
    conversations::ConversationsArguments,
    conversations::ConversationsRequestV1,
    conversations::ConversationsResponseV1,
    conversations::WIRE
);
operation!(
    messages,
    messages::MessagesArguments,
    messages::MessagesRequestV1,
    messages::MessagesResponseV1,
    messages::WIRE
);
