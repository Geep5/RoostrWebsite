//! The upgrade of a browser that ran an earlier app, in a real browser: the
//! `roostr` database is seeded exactly as the Svelte app's `engine/store.ts`
//! (DB_VERSION 5) created and filled it, then the replica boots through
//! `ReplicaBackend::open_browser` as roostr.space does.
//!
//! Needs the site's engine at `ROOSTR_ENGINE_TEST_BASE` (build time; default
//! `http://127.0.0.1:8787/`: RoostrWebsite `static/` served with CORS) and a
//! wasm32 test runner driving a browser (`wasm-bindgen-test-runner`), and for
//! the one that syncs an empty local RoostrRelay at `ROOSTR_RELAY_TEST_URL`
//! (build time; default `ws://127.0.0.1:7447`; never the production one).

#![cfg(target_family = "wasm")]

use roostr_core::backend::Backend;
use roostr_engine::record::patch_decode;
use roostr_engine::{Change, Engine, Op, WebSource};
use roostr_nostr::Keys;
use roostr_replica::ReplicaBackend;
use roostr_replica::local::{BrowserLocalKv, LocalKv};
use roostr_replica_store::svelte_import::SVELTE_DB;
use roostr_replica_store::{IdbStore, JournalItem, RecordStore, Store};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen(inline_js = r#"
const DB_NAME = "roostr";
const DB_VERSION = 5;
const CHANGES = "changes";
const CHECKPOINTS = "checkpoints";
const META = "meta";
const STATES = "states";
const RELAY_EVENTS = "relay-events";
const BASES = "bases";
const BASE_CURRENT = "base-current";

function req(r) {
	return new Promise((resolve, reject) => {
		r.onsuccess = () => resolve(r.result);
		r.onerror = () => reject(r.error);
	});
}

function txDone(tx) {
	return new Promise((resolve, reject) => {
		tx.oncomplete = () => resolve();
		tx.onerror = () => reject(tx.error);
		tx.onabort = () => reject(tx.error ?? new Error("transaction aborted"));
	});
}

function hex(text) {
	return Uint8Array.from(text.match(/../g) ?? [], (byte) => parseInt(byte, 16));
}

// store.ts ChangeStore.open(), its upgrade verbatim.
function openStoreTs() {
	return new Promise((resolve, reject) => {
		const r = indexedDB.open(DB_NAME, DB_VERSION);
		r.onupgradeneeded = () => {
			const db = r.result;
			if (!db.objectStoreNames.contains(CHANGES)) {
				const store = db.createObjectStore(CHANGES);
				store.createIndex("objectId", "objectId", { unique: false });
			}
			if (!db.objectStoreNames.contains(CHECKPOINTS)) db.createObjectStore(CHECKPOINTS);
			if (!db.objectStoreNames.contains(META)) db.createObjectStore(META);
			if (!db.objectStoreNames.contains(STATES)) db.createObjectStore(STATES);
			if (!db.objectStoreNames.contains(RELAY_EVENTS)) {
				db.createObjectStore(RELAY_EVENTS, { keyPath: ["scope", "id"] }).createIndex("scopeKind", ["scope", "kind"], { unique: false });
			}
			const relayEvents = r.transaction.objectStore(RELAY_EVENTS);
			if (!relayEvents.indexNames.contains("scopeB")) relayEvents.createIndex("scopeB", ["scope", "b"], { unique: false });
			if (!db.objectStoreNames.contains(BASES)) db.createObjectStore(BASES, { keyPath: ["objectId", "hash"] });
			if (!db.objectStoreNames.contains(BASE_CURRENT)) db.createObjectStore(BASE_CURRENT);
		};
		r.onsuccess = () => resolve(r.result);
		r.onerror = () => reject(r.error);
	});
}

export async function resetOrigin() {
	localStorage.clear();
	for (const name of [DB_NAME, "roostr-replica"]) {
		await new Promise((resolve) => {
			const r = indexedDB.deleteDatabase(name);
			r.onsuccess = r.onerror = () => resolve();
		});
	}
}

// Every write below is the one the store.ts method named beside it makes.
export async function seedStoreTs(text) {
	const v = JSON.parse(text);
	const db = await openStoreTs();
	// addChanges: relay imports.
	let tx = db.transaction(CHANGES, "readwrite");
	for (const c of v.imported) {
		const row = { objectId: c.json.objectId, bytes: hex(c.bytes), json: c.json };
		// addRebased marks the orphan: `{...orphan, rebased: <rebased change id>}`.
		if (c.rebased) row.rebased = c.rebased;
		tx.objectStore(CHANGES).put(row, c.json.id);
	}
	await txDone(tx);
	// addLocalChange: the change and its publication obligation, atomically.
	for (const c of v.local) {
		tx = db.transaction([CHANGES, META], "readwrite");
		tx.objectStore(CHANGES).put({ objectId: c.json.objectId, bytes: hex(c.bytes), json: c.json }, c.json.id);
		const pending = { key: c.json.id, changeId: c.json.id, objectId: c.json.objectId, bytes: hex(c.bytes) };
		tx.objectStore(META).put(pending, `pending:${c.json.id}`);
		await txDone(tx);
	}
	// markPublished.
	for (const id of v.published) {
		tx = db.transaction(META, "readwrite");
		tx.objectStore(META).put(true, `published:${id}`);
		tx.objectStore(META).delete(`pending:${id}`);
		await txDone(tx);
	}
	// putBase: the base, the current pointer and the stream floors.
	for (const b of v.bases) {
		tx = db.transaction([BASES, BASE_CURRENT, META], "readwrite");
		const row = { objectId: b.objectId, hash: b.hash, epoch: b.epoch, createdAt: b.createdAt, prevBase: b.prevBase, bytes: hex(b.bytes) };
		const byStream = { ...((await req(tx.objectStore(META).get("base-streams"))) ?? {}) };
		for (const scope of b.streams) byStream[scope] = row.createdAt;
		tx.objectStore(META).put(byStream, "base-streams");
		tx.objectStore(BASES).put(row);
		tx.objectStore(BASE_CURRENT).put({ hash: row.hash, createdAt: row.createdAt }, row.objectId);
		await txDone(tx);
	}
	// putCheckpoint.
	for (const cp of v.checkpoints) {
		tx = db.transaction(CHECKPOINTS, "readwrite");
		tx.objectStore(CHECKPOINTS).put({ objectId: cp.objectId, bytes: hex(cp.bytes), hash: cp.hash, heads: cp.heads }, cp.objectId);
		await txDone(tx);
	}
	// recordRelayEvents.
	tx = db.transaction(RELAY_EVENTS, "readwrite");
	for (const e of v.relayEvents) {
		const held = { id: e.id, createdAt: e.createdAt, kind: e.kind, scope: e.scope };
		if (e.b) held.b = e.b;
		tx.objectStore(RELAY_EVENTS).put(held);
	}
	await txDone(tx);
	// putState: the replay memo.
	for (const [objectId, state] of Object.entries(v.states)) {
		tx = db.transaction(STATES, "readwrite");
		tx.objectStore(STATES).put({ n: 1, cp: "", base: "", state }, objectId);
		await txDone(tx);
	}
	// setCursor (with replay groups), setBootstrapped.
	if (v.cursor !== undefined) {
		tx = db.transaction(META, "readwrite");
		tx.objectStore(META).put(v.cursor, "cursor");
		tx.objectStore(META).put(v.replayGroups, "replay-groups");
		await txDone(tx);
	}
	if (v.bootstrapped) {
		tx = db.transaction(META, "readwrite");
		tx.objectStore(META).put(true, "bootstrapped");
		await txDone(tx);
	}
	// setBootstrapFloor: an interrupted first walk.
	if (v.bootstrapFloor !== undefined) {
		tx = db.transaction(META, "readwrite");
		tx.objectStore(META).put(v.bootstrapFloor, "bootstrap-floor");
		await txDone(tx);
	}
	db.close();
}

// What the Svelte database holds now (it must exist).
export async function storeTsRows() {
	const db = await openStoreTs();
	const tx = db.transaction([CHANGES, META], "readonly");
	const changes = await req(tx.objectStore(CHANGES).getAllKeys());
	const meta = await req(tx.objectStore(META).getAllKeys());
	const stamp = (await req(tx.objectStore(META).get("gpui-import"))) ?? null;
	db.close();
	return JSON.stringify({ changes, meta, stamp });
}

export async function databaseNames() {
	return JSON.stringify((await indexedDB.databases()).map((db) => db.name));
}

// A browser without indexedDB.databases() (older Firefox and Safari).
export function hideDatabases(hidden) {
	if (hidden) indexedDB.databases = undefined;
	else delete indexedDB.databases;
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = resetOrigin)]
    async fn reset_origin();
    #[wasm_bindgen(js_name = seedStoreTs, catch)]
    async fn seed_store_ts(vault: String) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = storeTsRows, catch)]
    async fn store_ts_rows() -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = databaseNames)]
    async fn database_names() -> JsValue;
    #[wasm_bindgen(js_name = hideDatabases)]
    fn hide_databases(hidden: bool);
}

/// A port nothing listens on: what is held to be sent stays observable.
const UNREACHABLE_RELAYS: &str = r#"["ws://127.0.0.1:59999"]"#;

fn source() -> WebSource {
    WebSource::under(option_env!("ROOSTR_ENGINE_TEST_BASE").unwrap_or("http://127.0.0.1:8787/"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sign_in(keys: &Keys) {
    sign_in_to(keys, UNREACHABLE_RELAYS);
}

fn sign_in_to(keys: &Keys, relays: &str) {
    BrowserLocalKv.set("roostr-key", Some(&keys.secret_hex()));
    BrowserLocalKv.set("roostr-relays", Some(relays));
}

async fn eventually(mut check: impl AsyncFnMut() -> bool) -> bool {
    for _ in 0..200 {
        if check().await {
            return true;
        }
        roostr_nostr::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}

/// A change creating `object_id` named `name`: the codec's decoded change
/// (store.ts' `json`) and its bytes.
async fn change(engine: &Engine, author: &str, object_id: &str, name: &str, timestamp: i64) -> (Change, Vec<u8>) {
    let change = Change {
        id: String::new(),
        object_id: object_id.into(),
        parent_ids: Vec::new(),
        ops: vec![
            Op::ObjectCreate { type_key: "page".into() },
            Op::FieldSet { key: "name".into(), value: Some(json!({"stringValue": name})) },
        ],
        timestamp,
        author: author.into(),
        snapshot: None,
        b: None,
    };
    let bytes = engine.encode_change(&change).await.unwrap();
    (engine.decode_change(&bytes).await.unwrap(), bytes)
}

fn row((change, bytes): &(Change, Vec<u8>)) -> Value {
    json!({"json": change, "bytes": hex(bytes)})
}

/// A store.ts vault: `sent` came from or reached a relay, `unsent` never did.
async fn seed(sent: &[Value], published: &[&str], unsent: &[Value]) {
    let vault = json!({
        "imported": sent, "local": unsent, "published": published,
        "bases": [], "checkpoints": [], "relayEvents": [], "states": {},
        "cursor": 1_700_000_000, "replayGroups": [], "bootstrapped": true,
    });
    seed_store_ts(vault.to_string()).await.expect("seed store.ts vault");
}

async fn svelte_rows() -> Value {
    serde_json::from_str(&store_ts_rows().await.unwrap().as_string().unwrap()).unwrap()
}

async fn journal() -> Vec<JournalItem> {
    let store = IdbStore::open(IdbStore::DEFAULT_NAME).await.unwrap();
    let journal = store.journal().await.unwrap();
    store.close().await.unwrap();
    journal
}

#[wasm_bindgen_test]
async fn the_svelte_apps_vault_shows_and_only_its_unsent_edit_waits_to_go_out() {
    reset_origin().await;
    let keys = Keys::generate();
    sign_in(&keys);
    let author = keys.author_id();
    let engine = Engine::load(&source()).await.expect("engine at ROOSTR_ENGINE_TEST_BASE");
    let sent = change(&engine, &author, "svelte-note", "Synced note", 1_000).await;
    let unsent = change(&engine, &author, "svelte-page", "Unpublished page", 2_000).await;
    // Folded away here (`addRebased`): its rebased copy stands for it.
    let folded = change(&engine, &author, "svelte-page", "Orphan", 1_500).await;
    let mut folded = row(&folded);
    folded["rebased"] = json!(unsent.0.id);
    seed(&[row(&sent), folded], &[&sent.0.id], &[row(&unsent)]).await;

    for boot in ["first", "second"] {
        let backend = ReplicaBackend::open_browser(&source()).await.unwrap();
        backend.start().await.unwrap();
        for (id, name) in [("svelte-note", "Synced note"), ("svelte-page", "Unpublished page")] {
            assert_eq!(backend.object(id).await.unwrap().name(), name, "{boot} boot");
        }
        backend.stop();
        let journal = journal().await;
        let owed: Vec<&str> = journal.iter().map(|item| item.object_id.as_str()).collect();
        assert_eq!(owed, ["svelte-page"], "{boot} boot");
        assert!(patch_decode(&journal[0].patch).is_some());
        // Not given up before a relay took what it owed.
        assert!(svelte_rows().await["stamp"].is_null());
    }

    // Taken by a relay: stamped, kept, and never read again.
    let store = IdbStore::open(IdbStore::DEFAULT_NAME).await.unwrap();
    let keys_sent = store.journal().await.unwrap().into_iter().map(|item| item.key).collect();
    store.remove_journal(keys_sent).await.unwrap();
    store.close().await.unwrap();
    let backend = ReplicaBackend::open_browser(&source()).await.unwrap();
    backend.start().await.unwrap();
    assert_eq!(backend.object("svelte-page").await.unwrap().name(), "Unpublished page");
    backend.stop();
    let rows = svelte_rows().await;
    assert_eq!(rows["stamp"]["owner"].as_str(), Some(keys.pubkey()));
    assert!(rows["changes"].as_array().unwrap().contains(&json!(unsent.0.id)), "the user's data stays");

    // Logged out and in again: the old vault does not come back.
    IdbStore::destroy(IdbStore::DEFAULT_NAME).await.unwrap();
    let backend = ReplicaBackend::open_browser(&source()).await.unwrap();
    backend.start().await.unwrap();
    assert!(backend.object("svelte-page").await.is_err());
    backend.stop();
}

/// The account lived in this browser alone: what the old app had sent is on no
/// relay as records, and nobody else will put it there.
#[wasm_bindgen_test]
async fn a_vault_nobody_converted_goes_out_whole_before_logging_out() {
    reset_origin().await;
    let keys = Keys::generate();
    let engine = Engine::load(&source()).await.unwrap();
    let sent = change(&engine, &keys.author_id(), "svelte-note", "Synced note", 1_000).await;
    let unsent = change(&engine, &keys.author_id(), "svelte-page", "Unpublished page", 2_000).await;
    seed(&[row(&sent)], &[&sent.0.id], &[row(&unsent)]).await;
    // Offline: only the unsent page is owed, but the note is only here too.
    sign_in(&keys);
    let backend = ReplicaBackend::open_browser(&source()).await.unwrap();
    backend.start().await.unwrap();
    let store = IdbStore::open(IdbStore::DEFAULT_NAME).await.unwrap();
    let owed = store.journal().await.unwrap().into_iter().map(|item| item.key).collect::<Vec<_>>();
    assert_eq!(owed.len(), 1);
    assert_eq!(backend.records().only_here().await.unwrap(), ["svelte-note"]);
    let refused = backend.account().unwrap().logout().await.unwrap_err().to_string();
    assert!(refused.contains("Unpublished changes"), "{refused}");
    backend.stop();

    let relay = option_env!("ROOSTR_RELAY_TEST_URL").unwrap_or("ws://127.0.0.1:7447");
    sign_in_to(&keys, &json!([relay]).to_string());
    let backend = ReplicaBackend::open_browser(&source()).await.unwrap();
    backend.start().await.unwrap();
    assert!(eventually(async || backend.status().bootstrapped && store.journal().await.unwrap().is_empty()).await);
    assert!(backend.records().only_here().await.unwrap().is_empty());
    store.close().await.unwrap();
    let account = backend.account().unwrap();
    assert!(eventually(async || account.logout().await.is_ok()).await);

    // Signed in again with nothing local, both come from the relay.
    IdbStore::destroy(IdbStore::DEFAULT_NAME).await.unwrap();
    reset_origin().await;
    sign_in_to(&keys, &json!([relay]).to_string());
    let backend = ReplicaBackend::open_browser(&source()).await.unwrap();
    backend.start().await.unwrap();
    for (id, name) in [("svelte-note", "Synced note"), ("svelte-page", "Unpublished page")] {
        assert!(eventually(async || backend.object(id).await.is_ok_and(|o| o.name() == name)).await, "{id}");
    }
    backend.stop();
}

#[wasm_bindgen_test]
async fn a_fresh_visitor_never_creates_the_svelte_database() {
    for hidden in [false, true] {
        reset_origin().await;
        sign_in(&Keys::generate());
        hide_databases(hidden);
        let backend = ReplicaBackend::open_browser(&source()).await.unwrap();
        let started = backend.start().await;
        hide_databases(false);
        started.unwrap();
        backend.stop();
        let names: Vec<String> = serde_json::from_str(&database_names().await.as_string().unwrap()).unwrap();
        assert!(!names.contains(&SVELTE_DB.to_string()), "{names:?}");
    }
}

#[wasm_bindgen_test]
async fn another_identitys_vault_is_left_alone() {
    reset_origin().await;
    let engine = Engine::load(&source()).await.unwrap();
    let theirs = change(&engine, &Keys::generate().author_id(), "their-page", "Not yours", 1_000).await;
    seed(&[], &[], &[row(&theirs)]).await;
    sign_in(&Keys::generate());

    let backend = ReplicaBackend::open_browser(&source()).await.unwrap();
    backend.start().await.unwrap();
    assert!(backend.object("their-page").await.is_err());
    backend.stop();
    assert!(journal().await.is_empty());
    let rows = svelte_rows().await;
    assert!(rows["stamp"].is_null(), "not claimed: {rows}");
    assert!(rows["changes"].as_array().unwrap().contains(&json!(theirs.0.id)));
}
