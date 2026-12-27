//! The replica's state, vanish and query-cache bookkeeping, seen from the
//! inside: fixtures install a session without starting sync. The native
//! engine is one per process: tests take turns.

use std::time::{Duration, Instant};

use roostr_engine::Op;
use roostr_replica_store::SqliteStore;

use super::*;
use crate::local::InMemoryLocalKv;

static TURN: Mutex<()> = Mutex::new(());

const WAIT: Duration = Duration::from_secs(30);

fn owner_keys() -> Keys {
    Keys::from_secret_hex(&hex::encode([1u8; 32])).unwrap()
}

fn member_keys() -> Keys {
    Keys::from_secret_hex(&hex::encode([2u8; 32])).unwrap()
}

fn key_hex() -> String {
    hex::encode([4u8; 32])
}

fn obj(value: Json) -> JsonMap {
    value.as_object().cloned().unwrap()
}

/// A change creating `object_id` with `fields`, at `timestamp`.
fn created(object_id: &str, type_key: &str, fields: &[(&str, Json)], timestamp: i64) -> Change {
    let mut ops = vec![Op::ObjectCreate {
        type_key: type_key.into(),
    }];
    ops.extend(fields.iter().map(|(key, value)| Op::FieldSet {
        key: (*key).into(),
        value: Some(value.clone()),
    }));
    Change {
        id: String::new(),
        object_id: object_id.into(),
        parent_ids: Vec::new(),
        ops,
        timestamp,
        author: "space-vanish-test".into(),
        snapshot: None,
        b: None,
    }
}

fn space(id: &str, timestamp: i64) -> Change {
    created(
        id,
        "channel",
        &[("name", json!({ "stringValue": id }))],
        timestamp,
    )
}

fn note(id: &str, name: &str, space: &str, timestamp: i64) -> Change {
    created(
        id,
        "note",
        &[
            ("name", json!({ "stringValue": name })),
            ("channel", json!({ "stringValue": space })),
        ],
        timestamp,
    )
}

/// `change` in `store` as a relay's patch leaves it: nothing journaled.
async fn hold(store: &Arc<SqliteStore>, change: Change) {
    use roostr_replica_store::RecordStore as _;
    let records = Records::open(store.clone()).await.unwrap();
    assert!(records.commit_local(&Engine::native().unwrap(), &change).await.unwrap());
    let sent = store.journal().await.unwrap().into_iter().map(|item| item.key).collect();
    store.remove_journal(sent).await.unwrap();
}

async fn store_with(changes: Vec<Change>) -> Arc<SqliteStore> {
    let store = Arc::new(SqliteStore::in_memory().await.unwrap());
    for change in changes {
        hold(&store, change).await;
    }
    store
}

/// A replica over `store`, signed in as `keys`, offline, its keyring holding
/// a key per space (`owner`: an imported entry's owner), its session
/// installed without starting sync.
async fn replica(
    store: Arc<SqliteStore>,
    keys: &Keys,
    keyring: &[(&str, Option<&Keys>)],
) -> ReplicaBackend {
    let engine = Engine::native().unwrap();
    engine.reset_all().await;
    let kv = Arc::new(InMemoryLocalKv::new());
    kv.set(RELAYS, Some("[]"));
    identity::save(&*kv, &keys.secret_hex()).unwrap();
    let channels: serde_json::Map<String, Json> = keyring
        .iter()
        .map(|(id, owner)| {
            let mut entry = json!({ "key": key_hex(), "keyId": 1, "createdAt": 1 });
            if let Some(owner) = owner {
                entry["owner"] = json!(owner.pubkey());
            }
            (id.to_string(), entry)
        })
        .collect();
    kv.set(
        SPACE_KEYS,
        Some(&json!({ "version": 1, "channels": channels }).to_string()),
    );
    let backend = ReplicaBackend::open(ReplicaParts {
        engine,
        store,
        kv,
        label: "unit replica".into(),
    })
    .await
    .unwrap();
    let session = Arc::new(backend.inner.new_session(keys.clone()).unwrap());
    *backend.inner.session.lock() = Some(session);
    backend
}

/// Waits out background mutations and shared refreshes, then stops: a
/// straggler must not touch the engine's cache during the next test.
async fn settle(backend: &ReplicaBackend) {
    let start = Instant::now();
    loop {
        let busy = {
            let st = backend.inner.state.lock();
            st.mutations > 0 || st.shared_refreshes > 0
        };
        if !busy || start.elapsed() > WAIT {
            break;
        }
        roostr_nostr::sleep(Duration::from_millis(20)).await;
    }
    backend.stop();
}

/// The notes the object list shows (spaces list there too; `channels` covers them).
async fn notes(backend: &ReplicaBackend) -> Vec<String> {
    backend
        .objects()
        .await
        .unwrap()
        .into_iter()
        .filter(|o| o.type_key != "channel")
        .map(|o| o.name)
        .collect()
}

/// The spaces' ids, sorted: made within one ms, they have no order of creation.
async fn channel_ids(backend: &ReplicaBackend) -> Vec<String> {
    let spaces = backend.channels().await.unwrap();
    let mut ids: Vec<String> = spaces.into_iter().map(|c| c.id).collect();
    ids.sort();
    ids
}

async fn query_ids(backend: &ReplicaBackend, body: Json) -> Vec<String> {
    backend
        .query(&body)
        .await
        .unwrap()
        .records
        .into_iter()
        .map(|r| r.id)
        .collect()
}

#[test]
fn a_vanished_space_takes_every_object_in_it_including_late_arrivals() {
    let _turn = TURN.lock();
    async_io::block_on(async {
        let store = store_with(vec![
                space("gone", 100),
                note("before", "Before", "gone", 101),
                space("kept", 102),
                note("survivor", "Survivor", "kept", 103),
                created(
                    VANISH_LOG_ID,
                    "vanish_log",
                    &[("vanished:gone", json!({ "intValue": 100 }))],
                    104,
                ),
            ])
        .await;
        let backend = replica(store.clone(), &member_keys(), &[]).await;
        assert_eq!(notes(&backend).await, ["Survivor"]);
        assert_eq!(channel_ids(&backend).await, ["kept"]);

        // An object written into the space by a device that never heard it
        // went: it lands in a steady-state pass, not a full sweep.
        hold(&store, note("late", "Late", "gone", 105)).await;
        Host(Arc::downgrade(&backend.inner)).on_records(vec!["late".into()]);
        assert_eq!(notes(&backend).await, ["Survivor"]);
        let queried = query_ids(&backend, json!({ "filters": [], "limit": 500 })).await;
        assert!(queried.contains(&"survivor".to_string()), "{queried:?}");
        assert!(!queried.contains(&"before".to_string()), "{queried:?}");
        assert!(!queried.contains(&"late".to_string()), "{queried:?}");
        settle(&backend).await;
    });
}

#[test]
fn spaces_report_their_owner_a_member_leaves_only_the_owner_deletes_for_everyone() {
    let _turn = TURN.lock();
    async_io::block_on(async {
        let (owner, member) = (owner_keys(), member_keys());
        let store = store_with(vec![
                space("mine", 100),
                space("echo", 101),
                space("joined", 102),
                note("shared", "Shared note", "joined", 103),
                space("local", 104),
            ])
        .await;
        let backend = replica(
            store,
            &member,
            &[
                ("mine", None),
                ("echo", Some(&member)),
                ("joined", Some(&owner)),
            ])
        .await;
        // An imported entry naming this identity, or no keyring entry at
        // all, is this identity's own space.
        let owners: HashMap<String, String> = backend
            .channels()
            .await
            .unwrap()
            .into_iter()
            .map(|c| (c.id, c.owner))
            .collect();
        let expected: HashMap<String, String> = [
            ("mine", ""),
            ("echo", ""),
            ("joined", owner.pubkey()),
            ("local", ""),
        ]
        .into_iter()
        .map(|(id, o)| (id.to_string(), o.to_string()))
        .collect();
        assert_eq!(owners, expected);

        let refused = backend
            .mutate("vanish", obj(json!({ "object_ids": ["joined", "shared"] })))
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("Only the space's owner can delete it for everyone"),
            "{refused}"
        );
        for channel_id in ["mine", "echo", "local"] {
            let refused = backend
                .mutate("space_leave", obj(json!({ "channel_id": channel_id })))
                .await
                .unwrap_err();
            assert!(
                refused.to_string().contains("You own this space"),
                "{channel_id}: {refused}"
            );
        }
        assert_eq!(notes(&backend).await, ["Shared note"]);

        let left = backend
            .mutate("space_leave", obj(json!({ "channel_id": "joined" })))
            .await
            .unwrap();
        assert_eq!(left, obj(json!({ "ok": true, "left": "joined" })));
        let keyring = backend.keyring();
        assert!(keyring.get("joined").unwrap().is_none());
        assert!(keyring.get("mine").unwrap().is_some());
        assert_eq!(channel_ids(&backend).await, ["echo", "local", "mine"]);
        assert_eq!(notes(&backend).await, Vec::<String>::new());
        settle(&backend).await;
    });
}

#[test]
fn cold_queries_and_engine_resets_cannot_resurrect_vanished_objects() {
    let _turn = TURN.lock();
    async_io::block_on(async {
        let engine = Engine::native().unwrap();
        let note_of = |i: i64, name: &str| {
            created(
                &format!("obj-{i}"),
                "note",
                &[
                    ("name", json!({ "stringValue": name })),
                    ("done", json!({ "boolValue": i % 2 == 0 })),
                ],
                i + 1,
            )
        };
        let store = store_with(vec![
                note_of(1, "Must stay vanished"),
                note_of(2, "Survivor"),
                created(
                    VANISH_LOG_ID,
                    "vanish_log",
                    &[("vanished:obj-1", json!({ "intValue": 100 }))],
                    100,
                ),
            ])
        .await;
        let backend = replica(store, &member_keys(), &[]).await;
        let body = json!({ "filters": [], "limit": 500 });
        let names = |result: QueryResult| -> Vec<String> {
            result.records.into_iter().filter_map(|r| r.name).collect()
        };
        assert_eq!(notes(&backend).await, ["Survivor"]);
        assert_eq!(names(backend.query(&body).await.unwrap()), ["Survivor"]);
        engine.reset_all().await;
        assert_eq!(names(backend.query(&body).await.unwrap()), ["Survivor"]);
        settle(&backend).await;
    });
}
