use std::{path::Path, time::Duration};

use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::UnixStream;
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    WebSocketStream,
};

const RPC_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_MESSAGE_BYTES: usize = 2 * 1024 * 1024;

pub(crate) struct Client(WebSocketStream<UnixStream>, u64);

#[derive(Debug)]
pub(crate) enum RpcError {
    Unavailable,
    InvalidReply,
    Rejected(i64, String),
    Uncertain,
}

impl Client {
    pub(crate) async fn connect(path: &Path) -> Result<Self, RpcError> {
        Self::connect_raw(path).await
    }

    pub(crate) async fn connect_raw(path: &Path) -> Result<Self, RpcError> {
        tokio::time::timeout(RPC_TIMEOUT, async {
            let stream = UnixStream::connect(path)
                .await
                .map_err(|_| RpcError::Unavailable)?;
            let config = WebSocketConfig {
                max_message_size: Some(MAX_MESSAGE_BYTES),
                max_frame_size: Some(MAX_MESSAGE_BYTES),
                ..Default::default()
            };
            let (socket, _) = client_async_with_config("ws://localhost/", stream, Some(config))
                .await
                .map_err(|_| RpcError::Unavailable)?;
            let mut client = Self(socket, 0);
            let init = client
                .call(
                    "initialize",
                    json!({
                        "clientInfo": {"name": "nession", "version": env!("CARGO_PKG_VERSION")},
                        "capabilities": {"experimentalApi": true}
                    }),
                )
                .await?;
            if !init.is_object() {
                return Err(RpcError::InvalidReply);
            }
            client.send(json!({"method": "initialized"})).await?;
            Ok(client)
        })
        .await
        .map_err(|_| RpcError::Unavailable)?
    }

    pub(crate) async fn verify_capabilities(&mut self) -> Result<(), RpcError> {
        let loaded = self.call("thread/loaded/list", json!({"limit": 1})).await?;
        if loaded.get("data").and_then(Value::as_array).is_none() {
            return Err(RpcError::InvalidReply);
        }
        Ok(())
    }

    async fn send(&mut self, data: Value) -> Result<(), RpcError> {
        self.0
            .send(Message::Text(data.to_string()))
            .await
            .map_err(|_| RpcError::Uncertain)
    }

    pub(crate) async fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.1 += 1;
        let id = self.1;
        tokio::time::timeout(RPC_TIMEOUT, async {
            self.send(json!({"id": id, "method": method, "params": params}))
                .await?;
            loop {
                let frame = self
                    .0
                    .next()
                    .await
                    .ok_or(RpcError::Uncertain)?
                    .map_err(|_| RpcError::Uncertain)?;
                let Message::Text(text) = frame else {
                    if frame.is_close() {
                        return Err(RpcError::Uncertain);
                    }
                    continue;
                };
                let mut reply: Value =
                    serde_json::from_str(&text).map_err(|_| RpcError::InvalidReply)?;
                if reply.get("id").and_then(Value::as_u64) != Some(id)
                    || reply.get("method").is_some()
                {
                    continue;
                }
                if let Some(error) = reply.get("error") {
                    return Err(RpcError::Rejected(
                        error
                            .get("code")
                            .and_then(Value::as_i64)
                            .unwrap_or_default(),
                        error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    ));
                }
                return reply
                    .as_object_mut()
                    .and_then(|object| object.remove("result"))
                    .ok_or(RpcError::InvalidReply);
            }
        })
        .await
        .map_err(|_| RpcError::Uncertain)?
    }
}
