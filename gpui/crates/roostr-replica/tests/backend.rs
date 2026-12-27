//! The replica end to end over SQLite: offline, over a relay, and what its
//! device writes about itself.
#![cfg(not(target_family = "wasm"))]

#[path = "support/record_world.rs"]
mod record_world;
mod support;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt;
use record_world::*;
use roostr_core::Backend;
use roostr_core::backend::BackendEvent;
use roostr_core::devices::{DeviceRecord, record_id};
use roostr_core::types::field_str;
use roostr_nostr::Keys;
use roostr_replica::local::{FileLocalKv, LocalKv};
use roostr_replica::{RELAYS, ReplicaBackend, ReplicaParts};
use roostr_replica_store::{
    JournalItem, LegacyObject, LegacyStore, RecordBatch, RecordStore, SqliteStore, Store, StoreError, StoreFuture,
};
use serde_json::json;
use support::eventually;

/// The replica's SQLite store, except that while `wedged` is set its records
/// cannot be read, as with an IndexedDB that stopped answering.
struct FlakyStore {
    inner: SqliteStore,
    wedged: AtomicBool,
}

impl RecordStore for FlakyStore {
    fn records(&self) -> StoreFuture<'_, Vec<(String, Vec<u8>)>> {
        if self.wedged.load(Ordering::SeqCst) {
            return Box::pin(async { Err(StoreError::Unavailable("wedged".into())) });
        }
        self.inner.records()
    }
    fn record(&self, object_id: String) -> StoreFuture<'_, Option<Vec<u8>>> {
        self.inner.record(object_id)
    }
    fn write_records(&self, batch: RecordBatch) -> StoreFuture<'_, ()> {
        self.inner.write_records(batch)
    }
    fn journal(&self) -> StoreFuture<'_, Vec<JournalItem>> {
        self.inner.journal()
    }
    fn remove_journal(&self, keys: Vec<String>) -> StoreFuture<'_, ()> {
        self.inner.remove_journal(keys)
    }
    fn record_meta(&self, key: String) -> StoreFuture<'_, Option<String>> {
        self.inner.record_meta(key)
    }
}

impl LegacyStore for FlakyStore {
    fn legacy_objects(&self) -> StoreFuture<'_, Vec<String>> {
        self.inner.legacy_objects()
    }
    fn legacy_object(&self, object_id: String) -> StoreFuture<'_, LegacyObject> {
        self.inner.legacy_object(object_id)
    }
    fn legacy_unsent(&self) -> StoreFuture<'_, HashSet<String>> {
        self.inner.legacy_unsent()
    }
    fn drop_legacy(&self) -> StoreFuture<'_, ()> {
        self.inner.drop_legacy()
    }
}

impl Store for FlakyStore {
    fn clear(&self) -> StoreFuture<'_, ()> {
        self.inner.clear()
    }
    fn close(&self) -> StoreFuture<'_, ()> {
        self.inner.close()
    }
}

/// A store that stops answering must not silently drop objects from the
/// view: the read fails loudly, and the next one reads what it left owing.
#[test]
fn a_store_that_stops_answering_is_retried_not_silently_dropped() {
    let _turn = support::ENGINE_TURN.lock();
    async_io::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let keys = Keys::generate();
        let (backend, _store) = record_replica(dir.path(), &[], &keys).await;
        backend.mutate("create", params(json!({ "name": "Still here" }))).await.unwrap();
        backend.stop();
        drop(backend);

        let inner = SqliteStore::open(dir.path().join("replica.sqlite")).await.unwrap();
        let store = Arc::new(FlakyStore { inner, wedged: AtomicBool::new(true) });
        let backend = ReplicaBackend::open(ReplicaParts {
            engine: roostr_engine::Engine::native().unwrap(),
            store: store.clone(),
            kv: Arc::new(FileLocalKv::open(dir.path().join("local.json")).unwrap()),
            label: "test replica".into(),
        })
        .await
        .unwrap();
        let error = backend.objects().await.unwrap_err();
        assert!(matches!(error.downcast_ref(), Some(StoreError::Unavailable(_))), "{error:#}");
        store.wedged.store(false, Ordering::SeqCst);
        assert!(backend.objects().await.unwrap().iter().any(|o| o.name == "Still here"));
        backend.stop();
    });
}

/// A signed-out replica in `dir` with no relays.
async fn open(dir: &std::path::Path) -> (ReplicaBackend, Arc<SqliteStore>) {
    let store = Arc::new(SqliteStore::open(dir.join("replica.sqlite")).await.unwrap());
    let kv = Arc::new(FileLocalKv::open(dir.join("local.json")).unwrap());
    // A stored empty relay list is the user's choice of none: offline.
    kv.set(RELAYS, Some("[]"));
    let backend = ReplicaBackend::open(ReplicaParts {
        engine: roostr_engine::Engine::native().unwrap(),
        store: store.clone(),
        kv,
        label: "test replica".into(),
    })
    .await
    .unwrap();
    (backend, store)
}

fn text_of(object: &roostr_core::Object) -> String {
    serde_json::to_string(&object.blocks).unwrap()
}

#[test]
fn offline_replica_round_trip() {
    let _turn = support::ENGINE_TURN.lock();
    async_io::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (backend, store) = open(dir.path()).await;

        // No identity: the gate shows, reads refuse.
        let settings = backend.settings().await.unwrap();
        assert!(!settings.has_key);
        assert!(backend.objects().await.is_err());

        // "Create account": the gate imports a fresh nsec.
        let keys = roostr_nostr::Keys::generate();
        backend
            .mutate("nostr_key_import", params(json!({ "key": keys.nsec() })))
            .await
            .unwrap();
        let settings = backend.settings().await.unwrap();
        assert!(settings.has_key);
        assert_eq!(settings.npub.as_deref(), Some(keys.npub().as_str()));
        assert_eq!(settings.author_id, keys.author_id());
        assert!(settings.relays.is_empty());

        let mut events = backend.events();
        assert_eq!(events.next().await.unwrap().unwrap(), BackendEvent::Hello);

        let space = backend
            .mutate("channel_create", params(json!({ "name": "Personal" })))
            .await
            .unwrap();
        let space_id = space["id"].as_str().unwrap().to_string();
        let spaces = backend.channels().await.unwrap();
        let personal = spaces.iter().find(|s| s.id == space_id).unwrap();
        assert_eq!(personal.name, "Personal");
        assert_eq!(personal.owner, "", "a space created here is owned here");
        assert!(
            roostr_nostr::spacekeys::SpaceKeyring::get(&*backend.keyring(), &space_id)
                .unwrap()
                .is_some()
        );

        let page = backend
            .mutate(
                "create",
                params(json!({ "name": "Replica page", "fields": { "channel": { "stringValue": space_id } } })),
            )
            .await
            .unwrap();
        let page_id = page["id"].as_str().unwrap().to_string();
        backend
            .mutate(
                "block_add",
                params(json!({
                    "object_id": page_id,
                    "block": { "content": { "text": { "text": "typed offline" } } },
                    "target_id": "",
                    "position": 0,
                })),
            )
            .await
            .unwrap();

        let object = backend.object(&page_id).await.unwrap();
        assert_eq!(
            roostr_core::types::field_str(&object.fields, "name"),
            "Replica page"
        );
        assert!(text_of(&object).contains("typed offline"));

        let summaries = backend.objects().await.unwrap();
        assert!(
            summaries
                .iter()
                .any(|s| s.id == page_id && s.channel_id == space_id)
        );

        let found = backend
            .query(&json!({ "textQuery": "Replica page", "limit": 10 }))
            .await
            .unwrap();
        assert!(found.records.iter().any(|r| r.id == page_id), "{found:?}");

        // A second edit lands in the warm query cache too.
        backend
            .mutate(
                "set_field",
                params(json!({ "object_id": page_id, "key": "name", "value": { "stringValue": "Renamed page" } })),
            )
            .await
            .unwrap();
        let found = backend
            .query(&json!({ "textQuery": "Renamed", "limit": 10 }))
            .await
            .unwrap();
        assert!(found.records.iter().any(|r| r.id == page_id), "{found:?}");

        let digest = backend.sync_digest().await.unwrap();
        let serving = backend
            .serving(std::slice::from_ref(&page_id))
            .await
            .unwrap();
        assert_eq!(serving[&page_id]["reason"], "unserved");

        // Every local edit waits for a relay.
        assert!(!store.journal().await.unwrap().is_empty());

        // Restart on the same files: the vault comes back as it was.
        backend.stop();
        drop(events);
        drop(backend);
        let (backend, _store) = open(dir.path()).await;
        let object = backend.object(&page_id).await.unwrap();
        assert!(text_of(&object).contains("typed offline"));
        let again = backend.sync_digest().await.unwrap();
        assert_eq!(again["digest"], digest["digest"]);

        // Logout refuses while changes are unpublished - once the reopened
        // replica's shared-space refresh ended ("Wait for the current save"
        // until then).
        let account = backend.account().unwrap();
        let mut refused = None;
        let settled = eventually(std::time::Duration::from_secs(10), async || {
            let error = account.logout().await.unwrap_err().to_string();
            let saving = error.contains("Wait for the current save");
            refused = Some(error);
            !saving
        })
        .await;
        let refused = refused.unwrap();
        assert!(
            settled && refused.contains("Unpublished changes"),
            "{refused}"
        );
        let (nsec, hex) = account.export_key().unwrap();
        assert_eq!((nsec, hex), (keys.nsec(), keys.secret_hex()));
        backend.stop();
    });
}

#[test]
fn upcoming_occurrences_follow_repeat_next() {
    let _turn = support::ENGINE_TURN.lock();
    async_io::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (backend, _store) = open(dir.path()).await;
        let keys = roostr_nostr::Keys::generate();
        backend
            .mutate("nostr_key_import", params(json!({ "key": keys.nsec() })))
            .await
            .unwrap();
        let space = backend
            .mutate("channel_create", params(json!({ "name": "Personal" })))
            .await
            .unwrap();
        let channel = space["id"].as_str().unwrap().to_string();
        let mut ids = Vec::new();
        for name in ["Water plants", "Plain page"] {
            let page = backend
                .mutate(
                    "create",
                    params(json!({ "name": name, "fields": { "channel": { "stringValue": channel } } })),
                )
                .await
                .unwrap();
            ids.push(page["id"].as_str().unwrap().to_string());
        }
        let rule = roostr_core::types::RepeatRule {
            freq: roostr_core::types::RepeatFreq::Hour,
            interval: 1,
            weekdays: Vec::new(),
            monthly: "date".into(),
            times: Vec::new(),
            slots: Vec::new(),
            window: None,
            tz: "UTC".into(),
            anchor_ms: None,
            after: false,
        };
        let set = backend
            .mutate(
                "repeat_set",
                params(
                    json!({ "object_id": ids[0], "rule": serde_json::to_value(&rule).unwrap() }),
                ),
            )
            .await
            .unwrap();
        let next = set["next"].as_i64().unwrap();
        let alert = |on: bool| {
            params(
                json!({ "object_id": ids[0], "key": "mobile_alert", "value": { "boolValue": on } }),
            )
        };

        // A repeat alone doesn't alert phones: only with its Mobile alert ticked.
        assert!(
            backend
                .upcoming_occurrences(next - 1, 64)
                .await
                .unwrap()
                .is_empty()
        );
        backend.mutate("set_field", alert(true)).await.unwrap();
        let upcoming = backend.upcoming_occurrences(next - 1, 64).await.unwrap();
        assert_eq!(upcoming.len(), 1, "{upcoming:?}");
        let occurrence = &upcoming[0];
        assert_eq!(
            (
                occurrence.object_id.as_str(),
                occurrence.name.as_str(),
                occurrence.at
            ),
            (ids[0].as_str(), "Water plants", next)
        );
        assert!(!occurrence.agent_owned);
        assert_eq!(occurrence.id(), format!("{}:{next}", ids[0]));
        // Past occurrences are not reminders.
        assert!(
            backend
                .upcoming_occurrences(next, 64)
                .await
                .unwrap()
                .is_empty()
        );
        // Unticked, it is gone again.
        backend.mutate("set_field", alert(false)).await.unwrap();
        assert!(
            backend
                .upcoming_occurrences(next - 1, 64)
                .await
                .unwrap()
                .is_empty()
        );
        backend.stop();
    });
}

#[test]
fn two_devices_of_one_key_meet_over_a_relay() {
    let _turn = support::ENGINE_TURN.lock();
    let relay = LocalRelay::start();
    let url = relay.url.as_str();
    let keys = Keys::generate();
    async_io::block_on(async {
        // Device A: a fresh account writes a space, a page and its text.
        let a_dir = tempfile::tempdir().unwrap();
        let (a, a_store) = record_replica(a_dir.path(), &[url], &keys).await;
        let space = a.mutate("channel_create", params(json!({ "name": "Personal" }))).await.unwrap();
        let space = space["id"].as_str().unwrap().to_string();
        let page = json!({ "name": "Shared page", "fields": { "channel": { "stringValue": space } } });
        let page = a.mutate("create", params(page)).await.unwrap();
        let page = page["id"].as_str().unwrap().to_string();
        let block = json!({ "content": { "text": { "text": "written on A" } } });
        a.mutate("block_add", params(json!({ "object_id": page, "block": block, "target_id": "", "position": 0 })))
            .await
            .unwrap();
        assert!(journal_drains(&a_store).await, "A never published");
        a.stop();
        drop(a);

        // Device B: same key, empty store.
        let b_dir = tempfile::tempdir().unwrap();
        let (b, b_store) = record_replica(b_dir.path(), &[url], &keys).await;
        let seen = eventually(WAIT, async || {
            b.object(&page).await.is_ok_and(|o| text_of(&o).contains("written on A"))
        })
        .await;
        assert!(seen, "B never saw A's page");
        let spaces = b.channels().await.unwrap();
        assert_eq!(spaces.iter().filter(|s| s.name == "Personal").count(), 1);
        assert!(eventually(WAIT, async || b.status().bootstrapped).await);

        // B edits; A, back, gets it.
        let rename = json!({ "object_id": page, "key": "name", "value": { "stringValue": "Edited on B" } });
        b.mutate("set_field", params(rename)).await.unwrap();
        assert!(journal_drains(&b_store).await);
        b.stop();
        drop(b);
        let (a, _store) = record_replica(a_dir.path(), &[url], &keys).await;
        let seen = eventually(WAIT, async || {
            a.object(&page).await.is_ok_and(|o| field_str(&o.fields, "name") == "Edited on B")
        })
        .await;
        assert!(seen, "A never saw B's edit");
        a.stop();
    });
}

async fn devices(backend: &ReplicaBackend) -> Vec<DeviceRecord> {
    let rows = backend.query(&json!({ "type": "device" })).await.unwrap();
    rows.records.iter().map(DeviceRecord::from_row).collect()
}

/// Settings → "Your devices": each device's own line, written once it holds
/// everything, so a name a person gave it meanwhile stays.
#[test]
fn a_device_lists_itself_once_caught_up_and_keeps_the_name_it_was_given() {
    let _turn = support::ENGINE_TURN.lock();
    let relay = LocalRelay::start();
    let url = relay.url.as_str();
    let keys = Keys::generate();
    async_io::block_on(async {
        let a_dir = tempfile::tempdir().unwrap();
        let (a, a_store) = record_replica(a_dir.path(), &[url], &keys).await;
        let a_line = record_id(&a.settings().await.unwrap().device_id);
        assert!(eventually(WAIT, async || devices(&a).await.iter().any(|d| d.id == a_line)).await);
        let line = devices(&a).await.remove(0);
        assert!(line.name.starts_with("Desktop app") && !line.lite && line.percent == 100, "{line:?}");
        assert!(journal_drains(&a_store).await);
        a.stop();
        drop(a);

        // Named on another device while it is away.
        let b_dir = tempfile::tempdir().unwrap();
        let (b, b_store) = record_replica(b_dir.path(), &[url], &keys).await;
        assert!(eventually(WAIT, async || devices(&b).await.len() == 2).await, "{:?}", devices(&b).await);
        let rename = json!({ "object_id": a_line, "name": "Studio Mac" });
        b.mutate("device_rename", params(rename)).await.unwrap();
        assert!(journal_drains(&b_store).await);
        b.stop();
        drop(b);

        let (a, _store) = record_replica(a_dir.path(), &[url], &keys).await;
        assert!(eventually(WAIT, async || devices(&a).await.len() == 2).await);
        roostr_nostr::sleep(std::time::Duration::from_millis(500)).await;
        let line = devices(&a).await.into_iter().find(|d| d.id == a_line).unwrap();
        assert_eq!(line.name, "Studio Mac");
        a.stop();
    });
}

/// With no relay to catch up from, nothing is written about the device.
#[test]
fn an_offline_device_writes_nothing_of_its_own() {
    let _turn = support::ENGINE_TURN.lock();
    async_io::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (backend, store) = record_replica(dir.path(), &[], &Keys::generate()).await;
        backend.objects().await.unwrap();
        roostr_nostr::sleep(std::time::Duration::from_millis(300)).await;
        assert!(store.journal().await.unwrap().is_empty());
        backend.stop();
    });
}

/// The query cache holds text blocks only; planning still finds the rest.
#[test]
fn a_table_grows_by_a_row() {
    let _turn = support::ENGINE_TURN.lock();
    async_io::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (backend, _store) = record_replica(dir.path(), &[], &Keys::generate()).await;
        let page = backend.mutate("create", params(json!({ "name": "Page" }))).await.unwrap();
        let page = page["id"].as_str().unwrap().to_string();
        let new = json!({ "object_id": page, "rows": 1, "cols": 2 });
        let table = backend.mutate("table_create", params(new)).await.unwrap();
        let rows = async || text_of(&backend.object(&page).await.unwrap()).matches("tableRow").count();
        let before = rows().await;
        let row = json!({ "object_id": page, "table_id": table["id"] });
        backend.mutate("table_row_add", params(row)).await.unwrap();
        let grown = rows().await;
        assert_eq!(grown, before + 1);
        let missing = json!({ "object_id": page, "table_id": "no such table" });
        assert!(backend.mutate("table_row_add", params(missing)).await.is_err());
        assert_eq!(rows().await, grown);
        backend.stop();
    });
}
