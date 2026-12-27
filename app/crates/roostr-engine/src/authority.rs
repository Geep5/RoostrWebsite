//! The vanish ledger (`authority.odin`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Engine, EngineError};

/// An object the vanish rule judges by its space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VanishCandidate {
    pub id: String,
    /// Its `channel` field; "" outside a space.
    pub channel: String,
}

/// An object to drop: in the ledger, or in a vanished or left space.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VanishedEntry {
    pub object_id: String,
    pub at: i64,
    /// The identity left the space (relay copies stay for everyone else).
    #[serde(default)]
    pub left: bool,
}

#[derive(Serialize)]
struct VanishedPayload<'a> {
    action: &'a str,
    ledger: Option<&'a Value>,
    objects: &'a [VanishCandidate],
}

impl Engine {
    /// Every ledger entry (the `__vanished__` object's state) plus each
    /// candidate whose space vanished or was left: the complete set to drop.
    pub async fn vanished(
        &self,
        ledger: Option<&Value>,
        objects: &[VanishCandidate],
    ) -> Result<Vec<VanishedEntry>, EngineError> {
        let payload = VanishedPayload {
            action: "vanished",
            ledger,
            objects,
        };
        self.call_as("sync", &payload).await
    }
}
