//! A device that ran the old protocol opens as records with everything it
//! held, and what it never sent goes out once.
//!
//! `fixtures/legacy` is a replica directory the last build with the old sync
//! wrote (deflated): a space of pages synced over a relay, two of them edited
//! on bases, then edits made offline. `expected.json` has the object ids by
//! what happened to them, the states that build showed and the ids of the
//! changes it still owed.
//!
//! Needs `roostr-relay` for the tests with a relay, as `records.rs`.
#![cfg(not(target_family = "wasm"))]

#[path = "support/record_world.rs"]
mod record_world;
mod support;

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use record_world::*;
use roostr_core::Backend;
use roostr_engine::Engine;
use roostr_engine::record::{Stamp, record_canonical, record_view};
use roostr_nostr::{Event, Filter, Keys, Relay};
use roostr_replica::ReplicaBackend;
use roostr_replica::keyring::SPACE_KEYS;
use roostr_replica::local::{FileLocalKv, LocalKv};
use roostr_replica::records::upgrade::Source;
use roostr_replica::records::{PATCH_KIND, Records, StreamKey, VANISH_KIND};
use roostr_replica_store::{
    JournalItem, LegacyStore, RecordBatch, RecordStore, SqliteStore, StoreError, StoreFuture,
};
use serde_json::{Value, json};
use support::{ENGINE_TURN, block_on, eventually};

const VAULT: &[u8] = include_bytes!("fixtures/legacy/replica.sqlite.z");
const EXPECTED: &[u8] = include_bytes!("fixtures/legacy/expected.json.z");

fn keys() -> Keys {
    Keys::from_secret_hex(&"17".repeat(32)).unwrap()
}

fn inflate(bytes: &[u8]) -> Vec<u8> {
    miniz_oxide::inflate::decompress_to_vec_zlib(bytes).unwrap()
}

struct Expected(Value);

impl Expected {
    fn read() -> Self {
        Self(serde_json::from_slice(&inflate(EXPECTED)).unwrap())
    }

    fn id(&self, key: &str) -> &str {
        self.0["ids"][key].as_str().unwrap_or_else(|| panic!("no {key}"))
    }

    fn space(&self) -> &str {
        self.0["space"].as_str().unwrap()
    }
}

/// The old device's directory.
fn device() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("replica.sqlite"), inflate(VAULT)).unwrap();
    dir
}

/// The computer's: the same account before the offline edits.
fn computer(expected: &Expected) -> tempfile::TempDir {
    let dir = device();
    let db = rusqlite::Connection::open(dir.path().join("replica.sqlite")).unwrap();
    for id in expected.0["unsent"].as_array().unwrap() {
        db.execute("DELETE FROM changes WHERE id = ?", [id.as_str().unwrap()]).unwrap();
    }
    db.execute("DELETE FROM meta WHERE key LIKE 'pending:%'", []).unwrap();
    dir
}

fn tables(dir: &Path) -> Vec<String> {
    let db = rusqlite::Connection::open(dir.join("replica.sqlite")).unwrap();
    let mut select = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").unwrap();
    select.query_map([], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// What a state shows, without how each protocol names its version.
fn shown(state: &Value) -> Value {
    let mut state = state.clone();
    let object = state.as_object_mut().unwrap();
    for derived in ["heads", "conversations", "mailbox", "updatedAt"] {
        object.remove(derived);
    }
    state
}

async fn view(backend: &ReplicaBackend, id: &str) -> Value {
    let records = backend.records();
    records.view(id).await.unwrap().unwrap_or_else(|| panic!("no record of {id}"))
}

fn name(view: &Value) -> &str {
    view["fields"]["name"]["stringValue"].as_str().unwrap_or_default()
}

fn has_line(view: &Value, line: &str) -> bool {
    view["blocks"].as_array().unwrap().iter().any(|b| b["content"]["text"]["text"] == line)
}

async fn shown_ids(backend: &ReplicaBackend) -> HashSet<String> {
    backend.objects().await.unwrap().into_iter().map(|o| o.id).collect()
}

async fn record_events(relay: &str) -> Vec<Event> {
    Relay::new(relay)
        .query(vec![Filter::new().kinds([PATCH_KIND, VANISH_KIND]).authors([keys().pubkey()])], T)
        .await
        .unwrap()
}

/// In the ledger: shown nowhere, though a device may still hold the record.
fn vanished(expected: &Expected) -> [&str; 2] {
    [expected.id("vanished"), expected.id("vanish_unsent")]
}

/// What the old build showed plus what it had yet to put on the newer base.
async fn assert_whole(backend: &ReplicaBackend, expected: &Expected) {
    let on_newer_base = [expected.id("orphaned"), expected.id("orphan_renamed")];
    let skipped = [&on_newer_base[..], &vanished(expected)[..]].concat();
    for (id, state) in expected.0["states"].as_object().unwrap() {
        // The directory also gets this device's own line.
        if id == "__directory__" || skipped.contains(&id.as_str()) {
            continue;
        }
        let here = backend.records().view(id).await.unwrap();
        assert_eq!(shown(&here.unwrap_or_else(|| panic!("no record of {id}"))), shown(state), "{id}");
    }
    let orphaned = view(backend, expected.id("orphaned")).await;
    assert_eq!(name(&orphaned), "changed elsewhere");
    assert_eq!(orphaned["fields"]["description"]["stringValue"], "written offline on the older base");
    assert!(has_line(&orphaned, "orphaned: a line written offline"), "{orphaned}");
    // The newer base's one time is no newer edit of the name.
    let renamed = view(backend, expected.id("orphan_renamed")).await;
    assert_eq!(name(&renamed), "renamed offline on the older base");
    assert_eq!(renamed["fields"]["description"]["stringValue"], "changed elsewhere");
    assert!(has_line(&renamed, "orphan_renamed: a line written offline"), "{renamed}");
    let shown = shown_ids(backend).await;
    for gone in ["binned", "bin_unsent", "vanished", "vanish_unsent"] {
        assert!(!shown.contains(expected.id(gone)), "{gone} is back");
    }
    for here in ["edited", "untouched", "based", "orphaned", "raced", "created"] {
        assert!(shown.contains(expected.id(here)), "{here} is missing");
    }
}

#[test]
fn an_old_device_opens_offline_with_everything_it_held() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let dir = device();
        let (backend, store) = record_replica(dir.path(), &[], &keys()).await;
        assert_whole(&backend, &expected).await;
        let journal = store.journal().await.unwrap();
        let owed: HashSet<&str> = journal.iter().map(|item| item.object_id.as_str()).collect();
        assert!(!owed.contains(expected.id("untouched")) && !owed.contains(expected.id("binned")));
        // Not sent yet: signing out would lose it.
        let account = backend.account().unwrap();
        let refused = eventually(T, async || {
            account.logout().await.unwrap_err().to_string().contains("Unpublished changes")
        })
        .await;
        assert!(refused);
        backend.stop();
        drop(backend);

        // Again, still offline: nothing is converted twice, the old rows stay.
        let (backend, store) = record_replica(dir.path(), &[], &keys()).await;
        assert_whole(&backend, &expected).await;
        assert_eq!(store.journal().await.unwrap(), journal);
        assert!(tables(dir.path()).contains(&"changes".to_string()));
        backend.stop();
    });
}

#[test]
fn an_edit_on_an_older_base_wins_the_tie_with_the_newer_bases_own_record() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let dir = device();
        let (backend, store) = record_replica(dir.path(), &[], &keys()).await;
        let id = expected.id("orphan_renamed");
        let record = backend.records().get(id).await.unwrap().unwrap();
        let stamp = |key: &str| record.fields.iter().find(|e| e.key == key).unwrap().stamp;
        // The channel is as the base has it: the base's time, device 0.
        let Stamp { time, device } = stamp("channel");
        assert_eq!(device, 0);
        assert_eq!(stamp("name").time, time, "raised to the base's time, no further");
        assert!(stamp("name") > stamp("channel"));
        // The patch alone wins over the base's record too, in either order.
        let host = computer(&expected);
        let (host_backend, _) = record_replica(host.path(), &[], &keys()).await;
        let mut other = host_backend.records().get(id).await.unwrap().unwrap();
        for item in store.journal().await.unwrap().iter().filter(|item| item.object_id == id) {
            let patch = roostr_engine::record::patch_decode(&item.patch).unwrap();
            other = roostr_engine::record::record_apply_patch(&other, &patch).unwrap();
        }
        assert_eq!(name(&record_view(&other)), "renamed offline on the older base");
        host_backend.stop();
        backend.stop();
    });
}

#[test]
fn unsent_edits_reach_the_relay_once_and_sent_ones_never_again() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let relay = LocalRelay::start();
        let dir = device();
        let (backend, store) = record_replica(dir.path(), &[], &keys()).await;
        let owed: Vec<JournalItem> = store.journal().await.unwrap();
        backend.stop();
        drop(backend);
        // The account is on records already: another device wrote a page.
        let elsewhere = tempfile::tempdir().unwrap();
        let (other, other_store) = record_replica(elsewhere.path(), &[relay.url.as_str()], &keys()).await;
        other.mutate("create", params(json!({ "name": "Written elsewhere" }))).await.unwrap();
        assert!(journal_drains(&other_store).await);
        other.stop();
        drop(other);

        let (backend, store) = record_replica(dir.path(), &[relay.url.as_str()], &keys()).await;
        assert!(journal_drains(&store).await);
        assert_whole(&backend, &expected).await;
        // Each edit once; one on the page vanished offline goes with it. The
        // device's own line may follow.
        let personal = StreamKey::personal(&keys()).unwrap();
        let events = record_events(&relay.url).await;
        let on = |id: &str| {
            let tag = personal.tag_of(id);
            events.iter().filter(|e| e.tag("h") == Some(tag.as_str())).count()
        };
        for id in owed.iter().map(|item| item.object_id.as_str()).collect::<HashSet<_>>() {
            let edits = owed.iter().filter(|item| item.object_id == id).count();
            let sent = if id == expected.id("vanish_unsent") { 0 } else { edits };
            assert_eq!(on(id), sent, "{id}");
        }
        for sent_before in ["untouched", "binned", "vanished"] {
            assert_eq!(on(expected.id(sent_before)), 0, "{sent_before} was published again");
        }
        // What no relay has is only here now: signing out would erase it.
        assert!(refuses_to_log_out(&backend).await.contains("no relay has"));
        assert!(tables(dir.path()).contains(&"changes".to_string()), "kept until the next start");
        backend.stop();
        drop(backend);

        // The next start drops the old rows and sends nothing.
        let (backend, _store) = record_replica(dir.path(), &[relay.url.as_str()], &keys()).await;
        assert_whole(&backend, &expected).await;
        assert_eq!(tables(dir.path()), ["journal", "record_meta", "records"]);
        roostr_nostr::sleep(std::time::Duration::from_secs(1)).await;
        for item in &owed {
            let edits = owed.iter().filter(|other| other.object_id == item.object_id).count();
            let tag = personal.tag_of(&item.object_id);
            let now = record_events(&relay.url).await;
            assert!(now.iter().filter(|e| e.tag("h") == Some(tag.as_str())).count() <= edits);
        }
        backend.stop();

        // Another device gets what was never sent.
        let other = bare_sync(&keys(), &relay.url).await;
        other.start().await.unwrap();
        let created = other.records().view(expected.id("created")).await.unwrap().unwrap();
        assert_eq!(name(&created), "created offline");
        assert!(has_line(&created, "created offline: second line"));
        other.stop();
    });
}

/// Why logging out is refused once nothing is saving.
async fn refuses_to_log_out(backend: &ReplicaBackend) -> String {
    let account = backend.account().unwrap();
    let mut why = String::new();
    let settled = eventually(T, async || {
        why = account.logout().await.expect_err("logged out").to_string();
        !why.contains("Wait for")
    });
    assert!(settled.await);
    why
}

/// Every record as it shows (creation date and all) and its entries, but what
/// devices write about themselves and what is in the ledger.
async fn held(records: &Records, expected: &Expected) -> BTreeMap<String, Value> {
    let all = records.all().await.unwrap().into_iter();
    let kept = all.filter(|r| !r.object_id.starts_with("__") && !vanished(expected).contains(&r.object_id.as_str()));
    kept.map(|mut r| {
        let view = record_view(&r);
        r.created_at = 0;
        (r.object_id.clone(), json!([view, r.to_json()]))
    })
    .collect()
}

/// Panics naming the first object two devices hold differently.
async fn assert_same(a: &Records, b: &Records, expected: &Expected) {
    let (a, b) = (held(a, expected).await, held(b, expected).await);
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>());
    for (id, record) in &a {
        assert_eq!(record, &b[id], "{id}");
    }
}

fn queued(journal: &[JournalItem]) -> usize {
    journal.iter().filter(|item| item.key.starts_with("~!")).count()
}

/// The fixture's space is shared, under a key `owner` administers.
fn share(dir: &Path, expected: &Expected, owner: &str) {
    let file = json!({ "version": 1, "channels": { expected.space(): {
        "key": "5a".repeat(32), "keyId": 1, "createdAt": 0, "owner": owner
    } } });
    FileLocalKv::open(dir.join("local.json")).unwrap().set(SPACE_KEYS, Some(&file.to_string()));
}

/// No computer ever ran this account on records: nobody else will send it.
#[test]
fn an_account_nobody_converted_goes_out_whole_and_once() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let mut relay = LocalRelay::start();
        let url = relay.url.clone();
        // A phone signed in first: only its own line is on the relay.
        let phone = tempfile::tempdir().unwrap();
        let (backend, store) = record_replica(phone.path(), &[&url], &keys()).await;
        assert!(eventually(WAIT, async || !record_events(&url).await.is_empty()).await);
        assert!(journal_drains(&store).await);
        backend.stop();
        drop(backend);

        let dir = device();
        let (backend, store) = record_replica(dir.path(), &[&url], &keys()).await;
        assert!(eventually(WAIT, async || queued(&store.journal().await.unwrap()) > 0).await, "queued");
        // Cut off while sending, and the app closed.
        relay.down();
        backend.stop();
        drop(backend);
        let left = store.journal().await.unwrap();
        assert!(queued(&left) > 0, "cut off half way");
        drop(store);

        relay.up();
        let (backend, store) = record_replica(dir.path(), &[&url], &keys()).await;
        assert!(journal_drains(&store).await);
        assert_whole(&backend, &expected).await;
        let sent = record_events(&url).await;
        let tag = StreamKey::personal(&keys()).unwrap().tag_of(expected.id("untouched"));
        let of = |events: &[Event]| events.iter().filter(|e| e.tag("h") == Some(tag.as_str())).count();
        assert_eq!(of(&sent), 1);
        backend.stop();
        drop(backend);
        drop(store);

        // The next start sends nothing more.
        let (backend, store) = record_replica(dir.path(), &[&url], &keys()).await;
        assert!(eventually(WAIT, async || backend.status().bootstrapped).await);
        roostr_nostr::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(queued(&store.journal().await.unwrap()), 0);
        assert_eq!(of(&record_events(&url).await), 1);

        // Another device has all of it, what vanished stays gone, and this one may log out.
        let other = bare_sync(&keys(), &url).await;
        other.start().await.unwrap();
        assert_same(other.records(), &backend.records(), &expected).await;
        for (key, there) in [("untouched", true), ("binned", true), ("vanished", false), ("vanish_unsent", false)] {
            assert_eq!(other.records().get(expected.id(key)).await.unwrap().is_some(), there, "{key}");
        }
        other.stop();
        let account = backend.account().unwrap();
        assert!(eventually(WAIT, async || account.logout().await.is_ok()).await);
        backend.stop();
    });
}

#[test]
fn two_devices_upgrading_an_account_nobody_converted_end_up_the_same() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let relay = LocalRelay::start();
        let url = relay.url.as_str();
        // One of them wrote offline since.
        let (a_dir, b_dir) = (device(), computer(&expected));
        let (relays, me) = ([url], keys());
        let ((a, a_store), (b, b_store)) =
            futures::join!(record_replica(a_dir.path(), &relays, &me), record_replica(b_dir.path(), &relays, &me));
        assert!(journal_drains(&a_store).await && journal_drains(&b_store).await);
        eventually(T, async || held(&a.records(), &expected).await == held(&b.records(), &expected).await).await;
        assert_same(&a.records(), &b.records(), &expected).await;
        assert_whole(&a, &expected).await;
        assert_whole(&b, &expected).await;
        let third = bare_sync(&keys(), url).await;
        third.start().await.unwrap();
        assert_same(third.records(), &a.records(), &expected).await;
        third.stop();
        a.stop();
        b.stop();
    });
}

#[test]
fn a_relay_that_does_not_answer_is_not_one_that_holds_nothing() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let relay = LocalRelay::start();
        let url = relay.url.as_str();
        let mut away = LocalRelay::start();
        away.down();
        let dir = device();
        let (backend, store) = record_replica(dir.path(), &[url, &away.url], &keys()).await;
        assert!(eventually(WAIT, async || backend.status().bootstrapped).await);
        assert!(journal_drains(&store).await, "the unsent edits go to the relay that is there");
        assert!(refuses_to_log_out(&backend).await.contains("no relay has"));
        backend.stop();
        drop(backend);
        drop(store);

        // It answers: only now nobody has it. The edits sent meanwhile change nothing about that.
        away.up();
        let (backend, store) = record_replica(dir.path(), &[url, &away.url], &keys()).await;
        assert!(eventually(WAIT, async || backend.status().bootstrapped).await);
        assert!(journal_drains(&store).await);
        assert_whole(&backend, &expected).await;
        let other = bare_sync(&keys(), url).await;
        other.start().await.unwrap();
        assert_same(other.records(), &backend.records(), &expected).await;
        other.stop();
        backend.stop();
    });
}

/// Somebody joined the fixture's space, as the old sync's data has it.
fn join(dir: &Path, expected: &Expected) {
    let member = json!({ "mapValue": { "entries": {
        "npub": { "stringValue": Keys::generate().npub() }, "role": { "stringValue": "writer" }
    } } });
    let change = json!({
        "id": format!("{:064x}", 0xabcd), "objectId": expected.space(), "parentIds": [], "timestamp": 1_798_359_414_500i64,
        "author": keys().author_id(),
        "ops": [{ "fieldSet": { "key": "members", "value": { "valuesValue": { "items": [member] } } } }],
    });
    let db = rusqlite::Connection::open(dir.join("replica.sqlite")).unwrap();
    db.execute(
        "INSERT INTO changes (id, object_id, seq, bytes, json) VALUES (?, ?, 100000, x'', ?)",
        rusqlite::params![change["id"].as_str().unwrap(), expected.space(), change.to_string()],
    )
    .unwrap();
}

/// A shared space nobody converted goes out in its own stream from its
/// owner's device, and never from a member's; one nobody joined is private,
/// whatever key it has, and goes out in the personal stream.
#[test]
fn only_a_spaces_owner_sends_it_whole() {
    let _turn = ENGINE_TURN.lock();
    let expected = Expected::read();
    for (owned, joined) in [(true, true), (true, false), (false, false)] {
        block_on(async {
            let relay = LocalRelay::start();
            let url = relay.url.as_str();
            let dir = device();
            if joined {
                join(dir.path(), &expected);
            }
            let me = keys();
            let someone = Keys::generate();
            share(dir.path(), &expected, if owned { me.pubkey() } else { someone.pubkey() });
            let (backend, store) = record_replica(dir.path(), &[url], &me).await;
            assert!(eventually(WAIT, async || backend.status().bootstrapped).await);
            assert!(journal_drains(&store).await);
            let streams = backend.record_sync().unwrap().streams();
            let space = streams.iter().find(|s| s.space_id.is_some()).expect("the space's stream");
            let (id, events) = (expected.id("untouched"), record_events(url).await);
            let sent = |stream: &StreamKey| {
                let tag = stream.tag_of(id);
                events.iter().filter(|e| e.tag("h") == Some(tag.as_str())).count()
            };
            assert_eq!(sent(space), usize::from(owned && joined));
            assert_eq!(sent(&streams[0]), usize::from(owned && !joined), "in the personal stream");
            if !owned {
                assert!(refuses_to_log_out(&backend).await.contains("no relay has"));
            }
            backend.stop();
        });
    }
}

#[test]
fn an_object_that_could_not_be_converted_keeps_the_account_here() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let relay = LocalRelay::start();
        let dir = device();
        let id = expected.id("untouched");
        let db = rusqlite::Connection::open(dir.path().join("replica.sqlite")).unwrap();
        db.execute("UPDATE changes SET json = '{' WHERE object_id = ?", [id]).unwrap();
        drop(db);
        let (backend, store) = record_replica(dir.path(), &[&relay.url], &keys()).await;
        assert!(eventually(WAIT, async || queued(&store.journal().await.unwrap()) > 0).await);
        assert!(journal_drains(&store).await);
        let why = refuses_to_log_out(&backend).await;
        assert!(why.contains("Unpublished changes") && why.contains(id), "{why}");
        backend.stop();
    });
}

/// An object larger than a patch goes out in several, its type last.
#[test]
fn a_large_old_object_goes_out_in_parts() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let relay = LocalRelay::start();
        let dir = device();
        let (id, author) = (expected.id("untouched"), keys().author_id());
        let db = rusqlite::Connection::open(dir.path().join("replica.sqlite")).unwrap();
        for i in 0..3 {
            let text = format!("{i}{}", "long ".repeat(80_000));
            let change = json!({
                "id": format!("{:064x}", 0xabc0 + i), "objectId": id, "parentIds": [], "timestamp": 1_798_359_414_500i64 + i,
                "author": author, "ops": [{ "blockAdd": { "parentId": "", "afterId": "", "targetId": "", "position": 0,
                    "block": { "id": format!("large-{i}"), "childrenIds": [], "content": { "text": { "text": text } } } } }],
            });
            db.execute(
                "INSERT INTO changes (id, object_id, seq, bytes, json) VALUES (?, ?, ?, x'', ?)",
                rusqlite::params![change["id"].as_str().unwrap(), id, 100_000 + i, change.to_string()],
            )
            .unwrap();
        }
        drop(db);
        let (backend, store) = record_replica(dir.path(), &[&relay.url], &keys()).await;
        assert!(eventually(WAIT, async || queued(&store.journal().await.unwrap()) > 0).await);
        assert!(journal_drains(&store).await);
        let other = bare_sync(&keys(), &relay.url).await;
        other.start().await.unwrap();
        let there = other.records().get(id).await.unwrap().unwrap();
        assert!(record_canonical(&there).len() >= 1_200_000);
        assert_same(other.records(), &backend.records(), &expected).await;
        other.stop();
        backend.stop();
    });
}

/// The account moved on while the old device was away: a page renamed, one
/// vanished, and - only known by its absence from a shared space's pack - one
/// that another member removed.
fn the_accounts_newer_records_win(shared: bool) {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let relay = LocalRelay::start();
        let url = relay.url.as_str();
        let host_dir = computer(&expected);
        let dir = device();
        if shared {
            for dir in [&host_dir, &dir] {
                share(dir.path(), &expected, keys().pubkey());
            }
        }
        let set_name = |id: &str, name: &str| json!({ "object_id": id, "key": "name", "value": { "stringValue": name } });

        let (host, host_store) = record_replica(host_dir.path(), &[url], &keys()).await;
        for key in ["raced", "orphan_renamed"] {
            host.mutate("set_field", params(set_name(expected.id(key), "renamed since"))).await.unwrap();
        }
        host.mutate("vanish", params(json!({ "object_id": expected.id("gone_since") }))).await.unwrap();
        assert!(journal_drains(&host_store).await);
        let host_records = host.records();
        if shared {
            host_records.vanish_local(expected.id("based")).await.unwrap();
        }
        let streams = host.record_sync().unwrap().streams();
        assert_eq!(streams.len(), if shared { 2 } else { 1 });
        let all = host_records.all().await.unwrap();
        for stream in &streams {
            // A pack per stream, as the computer builds them.
            let of_stream: Vec<_> = all
                .iter()
                .filter(|r| {
                    let sync = host.record_sync().unwrap();
                    sync.stream_of(&r.object_id).stream == stream.stream
                })
                .cloned()
                .collect();
            let (head, _) = heads(url, stream, &keys()).await;
            build_pack(&relay, &keys(), stream, &of_stream, head).await;
        }
        host.stop();

        let (backend, store) = record_replica(dir.path(), &[url], &keys()).await;
        assert!(journal_drains(&store).await);
        let raced = view(&backend, expected.id("raced")).await;
        assert_eq!(name(&raced), "renamed since", "a newer field wins over an unsent old edit");
        assert!(has_line(&raced, "raced: a line written offline"), "the rest of the edit stays");
        assert_eq!(name(&view(&backend, expected.id("orphan_renamed")).await), "renamed since");
        assert_eq!(name(&view(&backend, expected.id("edited")).await), "edited offline");
        assert_eq!(name(&view(&backend, expected.id("created")).await), "created offline");

        let shown = shown_ids(&backend).await;
        assert!(!shown.contains(expected.id("gone_since")), "a vanished page is back");
        assert!(!shown.contains(expected.id("bin_unsent")));
        assert_eq!(shown.contains(expected.id("based")), !shared);
        assert!(backend.records().get(expected.id("gone_since")).await.unwrap().is_none());
        // Nothing about what is gone went out.
        let events = record_events(url).await;
        let gone = [Some("gone_since"), shared.then_some("based")];
        for id in gone.into_iter().flatten().map(|key| expected.id(key)) {
            for stream in &streams {
                let tag = stream.tag_of(id);
                let patches = events.iter().filter(|e| e.kind == PATCH_KIND && e.tag("h") == Some(tag.as_str()));
                assert_eq!(patches.count(), 0, "{id}");
            }
        }
        // The relay's record is this device's, but for its own edits.
        let untouched = expected.id("untouched");
        let relays = all.iter().find(|r| r.object_id == untouched).unwrap();
        let here = backend.records().get(untouched).await.unwrap().unwrap();
        assert_eq!(record_canonical(&here), record_canonical(relays));
        backend.stop();
    });
}

#[test]
fn the_accounts_newer_records_win_over_an_old_device() {
    the_accounts_newer_records_win(false);
}

#[test]
fn a_shared_spaces_newer_records_win_over_an_old_device() {
    the_accounts_newer_records_win(true);
}

/// A device that already runs on records (and never sent some old edits,
/// which the first record builds left in the old tables).
#[test]
fn a_device_already_on_records_only_gets_its_unsent_edits() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let expected = Expected::read();
        let relay = LocalRelay::start();
        let url = relay.url.as_str();
        let host_dir = computer(&expected);
        let (host, host_store) = record_replica(host_dir.path(), &[url], &keys()).await;
        let rename = json!({ "object_id": expected.id("raced"), "key": "name", "value": { "stringValue": "renamed since" } });
        host.mutate("set_field", params(rename)).await.unwrap();
        host.mutate("set_field", params(json!({
            "object_id": expected.id("untouched"), "key": "name", "value": { "stringValue": "current" }
        }))).await.unwrap();
        assert!(journal_drains(&host_store).await);
        let stream = host.record_sync().unwrap().streams()[0].clone();
        let (head, _) = heads(url, &stream, &keys()).await;
        let all = host.records().all().await.unwrap();
        build_pack(&relay, &keys(), &stream, &all, head).await;
        host.stop();

        // Its records loaded without the upgrade having run.
        let dir = device();
        let store = Arc::new(SqliteStore::open(dir.path().join("replica.sqlite")).await.unwrap());
        let records = Arc::new(Records::open(store.clone()).await.unwrap());
        let sync = roostr_replica::records::RecordSync::new(
            keys(), vec![relay.url.clone()], records, Arc::new(Nobody),
        ).unwrap();
        sync.start().await.unwrap();
        sync.stop();
        drop(sync);
        drop(store);

        let (backend, store) = record_replica(dir.path(), &[url], &keys()).await;
        assert_eq!(name(&view(&backend, expected.id("untouched")).await), "current");
        assert!(journal_drains(&store).await);
        assert_eq!(name(&view(&backend, expected.id("raced")).await), "renamed since");
        assert_eq!(name(&view(&backend, expected.id("edited")).await), "edited offline");
        assert_eq!(name(&view(&backend, expected.id("created")).await), "created offline");
        backend.stop();
    });
}

/// A store whose record writes fail until told otherwise: the app killed
/// before the upgrade was written.
struct Killed {
    store: SqliteStore,
    writes: AtomicBool,
}

impl RecordStore for Killed {
    fn records(&self) -> StoreFuture<'_, Vec<(String, Vec<u8>)>> {
        self.store.records()
    }
    fn record(&self, object_id: String) -> StoreFuture<'_, Option<Vec<u8>>> {
        self.store.record(object_id)
    }
    fn write_records(&self, batch: RecordBatch) -> StoreFuture<'_, ()> {
        if self.writes.load(Ordering::SeqCst) {
            return self.store.write_records(batch);
        }
        Box::pin(async { Err(StoreError::Backend("killed".into())) })
    }
    fn journal(&self) -> StoreFuture<'_, Vec<JournalItem>> {
        self.store.journal()
    }
    fn remove_journal(&self, keys: Vec<String>) -> StoreFuture<'_, ()> {
        self.store.remove_journal(keys)
    }
    fn record_meta(&self, key: String) -> StoreFuture<'_, Option<String>> {
        self.store.record_meta(key)
    }
}

#[test]
fn an_upgrade_cut_short_starts_over_and_a_second_one_changes_nothing() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let dir = device();
        let store = SqliteStore::open(dir.path().join("replica.sqlite")).await.unwrap();
        let killed = Arc::new(Killed { store: store.clone(), writes: AtomicBool::new(false) });
        let engine = Engine::native().unwrap();
        let upgrade = async || {
            let records = Records::open(killed.clone()).await.unwrap();
            records.upgrade(Source::Replica, &store, &engine, &keys(), &[], |_, _| {}).await
        };
        assert!(upgrade().await.is_err());
        assert!(store.records().await.unwrap().is_empty() && store.journal().await.unwrap().is_empty());
        assert!(!store.legacy_objects().await.unwrap().is_empty());

        killed.writes.store(true, Ordering::SeqCst);
        upgrade().await.unwrap();
        let (records, journal) = (store.records().await.unwrap(), store.journal().await.unwrap());
        assert!(!records.is_empty() && !journal.is_empty());
        upgrade().await.unwrap();
        assert_eq!(store.records().await.unwrap(), records);
        assert_eq!(store.journal().await.unwrap(), journal);

        // The same data makes the same records and patches.
        let again = device();
        let other = SqliteStore::open(again.path().join("replica.sqlite")).await.unwrap();
        let fresh = Records::open(Arc::new(other.clone())).await.unwrap();
        fresh.upgrade(Source::Replica, &other, &engine, &keys(), &[], |_, _| {}).await.unwrap();
        assert_eq!(other.journal().await.unwrap(), journal);
        assert_eq!(other.records().await.unwrap(), records);
    });
}

#[test]
fn a_new_device_has_nothing_to_upgrade() {
    let _turn = ENGINE_TURN.lock();
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let (backend, store) = record_replica(dir.path(), &[], &keys()).await;
        assert!(!backend.records().upgrade_due(Source::Replica).await.unwrap());
        assert!(store.journal().await.unwrap().is_empty());
        backend.stop();
    });
}
