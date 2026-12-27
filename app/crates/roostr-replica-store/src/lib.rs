//! The replica's on-device store: one record per object, the journal of
//! edits not sent yet and the sync's own meta, beside whatever an old
//! protocol left there ([`LegacyStore`]). Two backends: [`SqliteStore`]
//! natively and [`IdbStore`] on wasm32.

use std::pin::Pin;

mod legacy;

#[cfg(target_family = "wasm")]
mod idb;
#[cfg(not(target_family = "wasm"))]
mod sqlite;

#[cfg(target_family = "wasm")]
pub use idb::{IDB_TIMEOUT_MS, IdbStore, svelte_import};
pub use legacy::{LegacyBase, LegacyChange, LegacyObject, LegacyStore};
#[cfg(not(target_family = "wasm"))]
pub use sqlite::SqliteStore;

#[cfg(not(target_family = "wasm"))]
mod bounds {
    use super::*;
    /// `Send` natively, nothing on wasm (same convention as `roostr_rt`).
    pub trait MaybeSend: Send {}
    impl<T: Send + ?Sized> MaybeSend for T {}
    /// `Sync` natively, nothing on wasm.
    pub trait MaybeSync: Sync {}
    impl<T: Sync + ?Sized> MaybeSync for T {}
    /// A boxed future: `Send` natively, local on wasm.
    pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
}

#[cfg(target_family = "wasm")]
mod bounds {
    use super::*;
    /// `Send` natively, nothing on wasm (same convention as `roostr_rt`).
    pub trait MaybeSend {}
    impl<T: ?Sized> MaybeSend for T {}
    /// `Sync` natively, nothing on wasm.
    pub trait MaybeSync {}
    impl<T: ?Sized> MaybeSync for T {}
    /// A boxed future: `Send` natively, local on wasm.
    pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;
}

pub use bounds::{BoxFuture, MaybeSend, MaybeSync};

/// What every store method returns.
pub type StoreFuture<'a, T> = BoxFuture<'a, Result<T, StoreError>>;

/// Store failures.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// The database itself is unreachable or stopped responding (IndexedDB
    /// timeout, blocked upgrade, private mode), as opposed to bad data.
    #[error("local storage unavailable: {0}")]
    Unavailable(String),
    /// The store was closed; every later call fails with this.
    #[error("store is closed")]
    Closed,
    /// A stored row does not decode (or a value does not encode).
    #[error("corrupt store row: {0}")]
    Corrupt(String),
    /// The backend rejected an operation.
    #[error("storage: {0}")]
    Backend(String),
}

/// A local edit's patch (docs/state-objects.md "Offline
/// edits"), kept until a relay acknowledges its kind-1081 event. `key` is
/// `<stamp time, 16 hex>-<objectId>`: key order is write order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalItem {
    pub key: String,
    pub object_id: String,
    /// Canonical `Patch` protobuf.
    pub patch: Vec<u8>,
}

/// One atomic write: records put (canonical `Record` bytes by
/// object id) and removed, journal items added, record meta set (`None`
/// deletes).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordBatch {
    pub put: Vec<(String, Vec<u8>)>,
    pub remove: Vec<String>,
    pub journal: Vec<JournalItem>,
    pub meta: Vec<(String, Option<String>)>,
}

impl RecordBatch {
    pub fn is_empty(&self) -> bool {
        self.put.is_empty() && self.remove.is_empty() && self.journal.is_empty() && self.meta.is_empty()
    }
}

/// The records, their journal and the sync's meta (docs/state-objects.md
/// "Store keeps one record per object plus the journal").
pub trait RecordStore: MaybeSend + MaybeSync {
    /// Every held record, by object id.
    fn records(&self) -> StoreFuture<'_, Vec<(String, Vec<u8>)>>;
    fn record(&self, object_id: String) -> StoreFuture<'_, Option<Vec<u8>>>;
    /// Applies `batch` in one transaction.
    fn write_records(&self, batch: RecordBatch) -> StoreFuture<'_, ()>;
    /// The journal in key order.
    fn journal(&self) -> StoreFuture<'_, Vec<JournalItem>>;
    fn remove_journal(&self, keys: Vec<String>) -> StoreFuture<'_, ()>;
    /// Sync meta (stream cursors, the clock, the tombstone ledger).
    fn record_meta(&self, key: String) -> StoreFuture<'_, Option<String>>;
}

/// A device's whole database.
pub trait Store: RecordStore + LegacyStore {
    /// Empties it (logout), old rows included.
    fn clear(&self) -> StoreFuture<'_, ()>;
    /// Closes the connection; every later call fails with [`StoreError::Closed`].
    fn close(&self) -> StoreFuture<'_, ()>;
}
