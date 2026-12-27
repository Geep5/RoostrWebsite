//! IndexedDB backend in a real browser: records, and what an older version
//! of this app's database still holds.
#![cfg(target_family = "wasm")]

use std::collections::HashSet;

use roostr_replica_store::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen(inline_js = r#"
// The database as the app of the old protocol made it (version 1), with rows.
export function openOlder(name) {
	return new Promise((resolve, reject) => {
		const r = indexedDB.open(name, 1);
		r.onerror = () => reject(r.error);
		r.onupgradeneeded = () => {
			const db = r.result;
			const changes = db.createObjectStore("changes");
			changes.createIndex("objectId", "objectId");
			changes.createIndex("objectSeq", ["objectId", "seq"]);
			changes.createIndex("seq", "seq");
			for (const plain of ["checkpoints", "meta", "states", "base-current"]) db.createObjectStore(plain);
			const events = db.createObjectStore("relay-events", { keyPath: ["scope", "id"] });
			events.createIndex("scopeKind", ["scope", "kind"]);
			const bases = db.createObjectStore("bases", { keyPath: ["objectId", "hash"] });
			const change = (id, objectId, seq, rebased) =>
				changes.put({ objectId, seq, bytes: new Uint8Array([seq]), json: `{"n":${seq}}`, rebased }, id);
			change("second", "o1", 2, false);
			change("first", "o1", 1, false);
			change("folded", "o1", 3, true);
			change("other", "o2", 4, false);
			r.transaction.objectStore("checkpoints").put({ objectId: "o3", bytes: new Uint8Array([10, 0]), hash: "h", heads: [], covered: 1 }, "o3");
			bases.put({ objectId: "o4", hash: "b1", epoch: 1, createdAt: 100, prevBase: "", bytes: new Uint8Array([1]) });
			const meta = r.transaction.objectStore("meta");
			for (const key of ["cursor", "pending:second", "pending:s/1/first", "published:first"]) meta.put(true, key);
		};
		r.onsuccess = () => { r.result.close(); resolve(); };
	});
}

// Every store and index of database `name`, as text.
export function layout(name) {
	return new Promise((resolve, reject) => {
		const r = indexedDB.open(name);
		r.onerror = () => reject(r.error);
		r.onsuccess = () => {
			const db = r.result;
			const stores = [...db.objectStoreNames];
			const tx = db.transaction(stores);
			const said = stores.map((store) => {
				const s = tx.objectStore(store);
				return [store, s.keyPath, s.autoIncrement, [...s.indexNames].map((i) => [i, s.index(i).keyPath, s.index(i).unique])];
			});
			const version = db.version;
			db.close();
			resolve(JSON.stringify([version, said]));
		};
	});
}
"#)]
extern "C" {
    #[wasm_bindgen(catch)]
    async fn layout(name: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = openOlder, catch)]
    async fn open_older(name: &str) -> Result<JsValue, JsValue>;
}

fn item(key: &str, object: &str) -> JournalItem {
    JournalItem { key: key.into(), object_id: object.into(), patch: vec![1, 0, 0xFF] }
}

fn batch() -> RecordBatch {
    RecordBatch {
        put: vec![("o1".into(), vec![1, 0, 2]), ("o2".into(), vec![3])],
        remove: Vec::new(),
        journal: vec![item("0002-o1", "o1"), item("0001-o2", "o2")],
        meta: vec![("cursor".into(), Some("42".into()))],
    }
}

#[wasm_bindgen_test]
async fn a_batch_is_written_whole_and_survives_a_reopen() {
    const NAME: &str = "store-records";
    IdbStore::destroy(NAME).await.unwrap();
    let store = IdbStore::open(NAME).await.unwrap();
    assert!(store.legacy_objects().await.unwrap().is_empty(), "nothing old here");
    store.write_records(batch()).await.unwrap();
    store.close().await.unwrap();
    assert_eq!(store.records().await.unwrap_err(), StoreError::Closed);

    let store = IdbStore::open(NAME).await.unwrap();
    assert_eq!(store.records().await.unwrap(), batch().put);
    assert_eq!(store.record("o2".into()).await.unwrap(), Some(vec![3]));
    assert_eq!(store.record("none".into()).await.unwrap(), None);
    assert_eq!(store.journal().await.unwrap(), [item("0001-o2", "o2"), item("0002-o1", "o1")]);
    let next = RecordBatch {
        remove: vec!["o2".into()],
        meta: vec![("cursor".into(), None)],
        ..RecordBatch::default()
    };
    store.write_records(next).await.unwrap();
    store.remove_journal(vec!["0001-o2".into()]).await.unwrap();
    assert_eq!(store.records().await.unwrap().len(), 1);
    assert_eq!(store.journal().await.unwrap(), [item("0002-o1", "o1")]);
    assert_eq!(store.record_meta("cursor".into()).await.unwrap(), None);
    store.clear().await.unwrap();
    assert!(store.records().await.unwrap().is_empty() && store.journal().await.unwrap().is_empty());
    store.close().await.unwrap();
    IdbStore::destroy(NAME).await.unwrap();
}

#[wasm_bindgen_test]
async fn an_older_apps_database_is_read_and_then_emptied() {
    const NAME: &str = "store-older";
    IdbStore::destroy(NAME).await.unwrap();
    open_older(NAME).await.unwrap();
    let store = IdbStore::open(NAME).await.unwrap();
    assert_eq!(store.legacy_objects().await.unwrap(), ["o1", "o2", "o3", "o4"]);
    let object = store.legacy_object("o1".into()).await.unwrap();
    let ids: Vec<&str> = object.changes.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["first", "second"], "as stored, without the folded one");
    assert_eq!(object.changes[0].json, r#"{"n":1}"#);
    assert_eq!(store.legacy_object("o3".into()).await.unwrap().checkpoint, Some(vec![10, 0]));
    let bases = store.legacy_object("o4".into()).await.unwrap().bases;
    assert_eq!((bases.len(), bases[0].hash.as_str(), bases[0].created_at), (1, "b1", 100));
    assert_eq!(store.legacy_unsent().await.unwrap(), HashSet::from(["second".to_string()]));

    store.write_records(batch()).await.unwrap();
    store.drop_legacy().await.unwrap();
    assert!(store.legacy_objects().await.unwrap().is_empty());
    assert!(store.legacy_unsent().await.unwrap().is_empty());
    assert_eq!(store.records().await.unwrap().len(), 2, "the records stay");
    store.close().await.unwrap();
    IdbStore::destroy(NAME).await.unwrap();
}

/// Going back to a build before this one must not break a browser that first
/// signed in here: they share version 2, whose stores they expect.
#[wasm_bindgen_test]
async fn a_new_database_has_the_stores_earlier_builds_expect() {
    const NAME: &str = "store-layout";
    IdbStore::destroy(NAME).await.unwrap();
    IdbStore::open(NAME).await.unwrap().close().await.unwrap();
    let expected = concat!(
        r#"[2,[["base-current",null,false,[]],["bases",["objectId","hash"],false,[]],"#,
        r#"["changes",null,false,[["objectId","objectId",false],["objectSeq",["objectId","seq"],false],["seq","seq",false]]],"#,
        r#"["checkpoints",null,false,[]],["journal",null,false,[]],["meta",null,false,[]],["record-meta",null,false,[]],"#,
        r#"["records",null,false,[]],"#,
        r#"["relay-events",["scope","id"],false,[["scopeB",["scope","b"],false],["scopeKind",["scope","kind"],false]]],"#,
        r#"["states",null,false,[]]]]"#,
    );
    assert_eq!(layout(NAME).await.unwrap().as_string().unwrap(), expected);
    IdbStore::destroy(NAME).await.unwrap();
}
