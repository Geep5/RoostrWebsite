//! IndexedDB backend in a real browser.
#![cfg(target_family = "wasm")]

use roostr_replica_store::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen(inline_js = r#"
// The database as an app from before records made it (version 1), with a row.
export function openOlder(name) {
	return new Promise((resolve, reject) => {
		const r = indexedDB.open(name, 1);
		r.onerror = () => reject(r.error);
		r.onupgradeneeded = () => {
			for (const store of ["changes", "meta"]) r.result.createObjectStore(store).put({ json: "{}" }, "first");
		};
		r.onsuccess = () => { r.result.close(); resolve(); };
	});
}

// How many rows each store of database `name` has, as text.
export function rows(name) {
	return new Promise((resolve, reject) => {
		const r = indexedDB.open(name);
		r.onerror = () => reject(r.error);
		r.onsuccess = async () => {
			const db = r.result, stores = [...db.objectStoreNames], tx = db.transaction(stores);
			const count = (s) => new Promise((done) => { const c = tx.objectStore(s).count(); c.onsuccess = () => done(`${s} ${c.result}`); });
			const said = await Promise.all(stores.map(count));
			db.close();
			resolve(said.join(", "));
		};
	});
}
"#)]
extern "C" {
    #[wasm_bindgen(catch)]
    async fn rows(name: &str) -> Result<JsValue, JsValue>;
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

/// Nothing reads what an app from before records kept; logging out empties it.
#[wasm_bindgen_test]
async fn an_older_apps_rows_stay_until_logging_out() {
    const NAME: &str = "store-older";
    let said = async || rows(NAME).await.unwrap().as_string().unwrap();
    IdbStore::destroy(NAME).await.unwrap();
    open_older(NAME).await.unwrap();
    let store = IdbStore::open(NAME).await.unwrap();
    store.write_records(batch()).await.unwrap();
    assert_eq!(said().await, "changes 1, journal 2, meta 1, record-meta 1, records 2");
    store.clear().await.unwrap();
    assert_eq!(said().await, "changes 0, journal 0, meta 0, record-meta 0, records 0");
    store.close().await.unwrap();
    IdbStore::destroy(NAME).await.unwrap();
}
