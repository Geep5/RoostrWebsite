//! What turning an old sync's data into records asks of the engine: which
//! changes the object's base folded, rebasing the ones it did not, and who
//! last wrote each entry. And `record` `patch`, a local change on a record.

use serde::{Deserialize, Serialize};

use crate::codec::to_base64;
use crate::record::{Patch, Record, ReplayWriters, Stamp, patch_decode, record_canonical, record_decode};
use crate::{Change, Engine, EngineError};

/// Everything held of one object from the old sync, on top of a base.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StateInputs {
    /// Every held base of the object (raw Checkpoint protobuf, epoch >= 1), current and superseded.
    pub bases: Vec<Vec<u8>>,
    /// Held changes, rebased orphans excluded; `b` set when their event carried one.
    pub changes: Vec<Change>,
    /// Ids of the changes this device wrote and never published.
    pub pending: Vec<String>,
}

#[derive(Serialize)]
struct StateRequest<'a> {
    action: &'a str,
    bases: Vec<String>,
    changes: &'a [Change],
    pending: &'a [String],
}

impl<'a> StateRequest<'a> {
    fn new(action: &'a str, input: &'a StateInputs) -> Self {
        StateRequest {
            action,
            bases: input.bases.iter().map(|base| to_base64(base)).collect(),
            changes: &input.changes,
            pending: &input.pending,
        }
    }
}

/// `classify`: how the held changes relate to the current base (hex ids).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Classification {
    /// Made on the current base.
    pub live: Vec<String>,
    /// Own changes made on an older base: what [`Engine::rebase`] rebases.
    pub rebase: Vec<String>,
}

#[derive(Deserialize)]
struct Rebased {
    changes: Vec<RebasedChange>,
}

#[derive(Deserialize)]
struct RebasedChange {
    change: Change,
}

impl Engine {
    pub async fn classify(&self, input: &StateInputs) -> Result<Classification, EngineError> {
        self.call_as("sync", &StateRequest::new("classify", input)).await
    }

    /// This device's own changes made on an older base, re-applied on the
    /// current one. Needs a base.
    pub async fn rebase(&self, input: &StateInputs) -> Result<Vec<Change>, EngineError> {
        let rebased: Rebased = self.call_as("sync", &StateRequest::new("rebase", input)).await?;
        Ok(rebased.changes.into_iter().map(|rebased| rebased.change).collect())
    }

    /// One replay of the object's DAG that also reports, per entry key, the
    /// change that last wrote it (`record` `writers`): the input of
    /// [`crate::record::from_object_state`]. The state is lossless (wire
    /// blocks, `__content__` kept).
    pub async fn record_writers(
        &self,
        changes: &[Change],
        checkpoint: Option<&[u8]>,
    ) -> Result<ReplayWriters, EngineError> {
        let payload = RecordRequest {
            action: "writers",
            changes,
            checkpoint: checkpoint.map(to_base64),
        };
        self.call_as("record", &payload).await
    }

    /// The patch a local change writes on `record` (`None`: the object has
    /// no record yet), every entry at `stamp`, and the record with it merged
    /// (`record` `patch`, as the daemon commits). An empty patch
    /// means the change wrote nothing a record keeps.
    pub async fn record_patch(
        &self,
        record: Option<&Record>,
        change: &Change,
        stamp: Stamp,
    ) -> Result<(Patch, Record), EngineError> {
        #[derive(Deserialize)]
        struct Out {
            patch: String,
            record: String,
        }
        let payload = serde_json::json!({
            "action": "patch",
            "record": record.map(|r| hex_encode(&record_canonical(r))).unwrap_or_default(),
            "change": change,
            "stamp": {"time": stamp.time, "device": stamp.device},
        });
        let out: Out = self.call_as("record", &payload).await?;
        let bad = |what: &str| EngineError::Domain(format!("record patch: malformed {what}"));
        let patch = hex_decode(&out.patch)
            .and_then(|bytes| patch_decode(&bytes))
            .ok_or_else(|| bad("patch"))?;
        let merged = hex_decode(&out.record)
            .and_then(|bytes| record_decode(&bytes))
            .ok_or_else(|| bad("record"))?;
        Ok((patch, merged))
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

#[derive(Serialize)]
struct RecordRequest<'a> {
    action: &'a str,
    changes: &'a [Change],
    #[serde(skip_serializing_if = "Option::is_none")]
    checkpoint: Option<String>,
}
