//! `codec`: change protobuf ⇄ JSON, and the schema messages blocks
//! carry.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{Change, Engine, EngineError};

pub(crate) fn to_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub(crate) fn from_base64(text: &str) -> Result<Vec<u8>, EngineError> {
    STANDARD
        .decode(text)
        .map_err(|error| EngineError::Decode(format!("engine returned invalid base64: {error}")))
}

/// A schema message a block carries, for [`Engine::decode_message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    /// A thread root's `Conversation`.
    Conversation,
    /// A mailbox entry's `Agent_Message`.
    AgentMessage,
}

impl MessageKind {
    fn name(self) -> &'static str {
        match self {
            MessageKind::Conversation => "conversation",
            MessageKind::AgentMessage => "agent_message",
        }
    }
}

#[derive(Serialize)]
struct WithChange<'a> {
    action: &'a str,
    change: &'a Change,
}

#[derive(Serialize)]
struct MessageEncode<'a> {
    action: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    value: &'a Value,
}

impl Engine {
    /// Protobuf change bytes → [`Change`] (ordered-pair maps).
    pub async fn decode_change(&self, bytes: &[u8]) -> Result<Change, EngineError> {
        self.call_as(
            "codec",
            &json!({"action": "decode", "bytes": to_base64(bytes)}))
        .await
    }

    /// Recomputes the content address and returns the canonical protobuf
    /// bytes, id set (the change's own `id` is ignored).
    pub async fn encode_change(&self, change: &Change) -> Result<Vec<u8>, EngineError> {
        let text: String = self
            .call_as(
                "codec",
                &WithChange {
                    action: "encode",
                    change,
                })
            .await?;
        from_base64(&text)
    }

    /// A schema message's protobuf → JSON; unknown fields survive as `unknown` base64.
    pub async fn decode_message(
        &self,
        kind: MessageKind,
        bytes: &[u8],
    ) -> Result<Value, EngineError> {
        let payload = json!({"action": "decode", "type": kind.name(), "bytes": to_base64(bytes)});
        self.call_as("codec", &payload).await
    }

    /// A schema message's JSON → protobuf.
    pub async fn encode_message(
        &self,
        kind: MessageKind,
        value: &Value,
    ) -> Result<Vec<u8>, EngineError> {
        let payload = MessageEncode {
            action: "encode",
            kind: kind.name(),
            value,
        };
        let text: String = self.call_as("codec", &payload).await?;
        from_base64(&text)
    }
}
