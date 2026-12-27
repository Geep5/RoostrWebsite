//! What a device that ran the old protocol still holds: a DAG of changes per
//! object, with bases and checkpoints standing in for folded history. Read
//! once, when the replica turns it into records (`roostr-replica`'s
//! `records/upgrade.rs`), and dropped after that.

use std::collections::HashSet;

use crate::{MaybeSend, MaybeSync, StoreFuture};

/// Meta row prefixes of the old protocol: `pending:<key>` = a change owed to
/// the relays, `published:<key>` = one they took. A key is the change id, or
/// `<space>/<keyId>/<changeId>` for a shared space's copy.
const PENDING: &str = "pending:";
const PUBLISHED: &str = "published:";

/// A held change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyChange {
    pub id: String,
    /// The engine's decoded change (`codec decode`) as JSON text.
    pub json: String,
}

/// A held base: a Checkpoint protobuf of epoch >= 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyBase {
    /// sha256 hex of the bytes: its identity.
    pub hash: String,
    pub epoch: i64,
    /// Unix ms.
    pub created_at: i64,
    /// The previous base's hash ("" at epoch 1).
    pub prev_base: String,
    pub bytes: Vec<u8>,
}

/// Everything held for one object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LegacyObject {
    /// In the order they were stored, without the ones folded away here.
    pub changes: Vec<LegacyChange>,
    pub bases: Vec<LegacyBase>,
    /// The checkpoint from before bases, when one is held.
    pub checkpoint: Option<Vec<u8>>,
}

pub trait LegacyStore: MaybeSend + MaybeSync {
    /// Every object held; empty on a device that never ran the old protocol.
    fn legacy_objects(&self) -> StoreFuture<'_, Vec<String>>;
    fn legacy_object(&self, object_id: String) -> StoreFuture<'_, LegacyObject>;
    /// Ids of the changes no relay ever took, in any stream.
    fn legacy_unsent(&self) -> StoreFuture<'_, HashSet<String>>;
    /// The records hold it all: the old rows go.
    fn drop_legacy(&self) -> StoreFuture<'_, ()>;
}

/// The unsent change ids among the old protocol's meta keys. A change some
/// stream already took is not unsent: a space shared later owed its whole
/// history again under the space's key.
pub(crate) fn unsent<'a>(meta_keys: impl Iterator<Item = &'a str>) -> HashSet<String> {
    let change = |key: &'a str| key.rsplit('/').next().unwrap_or(key);
    let (mut pending, mut published) = (HashSet::new(), HashSet::new());
    for key in meta_keys {
        if let Some(key) = key.strip_prefix(PENDING) {
            pending.insert(change(key).to_owned());
        } else if let Some(key) = key.strip_prefix(PUBLISHED) {
            published.insert(change(key));
        }
    }
    pending.retain(|id| !published.contains(id.as_str()));
    pending
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_any_stream_took_is_not_unsent() {
        let keys = [
            "cursor",
            "pending:never",
            "pending:s1/1/never",
            // Sent to the personal stream, then owed again when the space was shared.
            "published:shared-later",
            "pending:s1/1/shared-later",
            // Sent under the first key, owed again under the next.
            "published:s1/1/rekeyed",
            "pending:s1/2/rekeyed",
            "published:done",
        ];
        assert_eq!(unsent(keys.into_iter()), HashSet::from(["never".to_owned()]));
    }
}
