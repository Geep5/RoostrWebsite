//! SQLite backend: records with their journal and meta.
#![cfg(not(target_family = "wasm"))]

use futures::executor::block_on;
use roostr_replica_store::*;

fn item(key: &str, object: &str, payload: u8) -> JournalItem {
    JournalItem { key: key.into(), object_id: object.into(), patch: vec![payload, 0, 0xFF] }
}

fn batch() -> RecordBatch {
    RecordBatch {
        put: vec![("o1".into(), vec![1, 0, 2]), ("o2".into(), vec![3])],
        remove: Vec::new(),
        journal: vec![item("0002-o1", "o1", 2), item("0001-o2", "o2", 1)],
        meta: vec![("cursor".into(), Some("42".into()))],
    }
}

/// `path` as an app from before records left it: `schema` and its rows.
fn older(path: &std::path::Path, sql: &str) {
    rusqlite::Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

const OLD_SCHEMA: &str = "
    CREATE TABLE changes (id TEXT PRIMARY KEY, object_id TEXT NOT NULL, json TEXT NOT NULL);
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    INSERT INTO changes VALUES ('first', 'o1', '{}');
    INSERT INTO meta VALUES ('cursor', '42');";

#[test]
fn a_batch_is_written_whole_and_survives_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replica.sqlite");
    block_on(async {
        let store = SqliteStore::open(&path).await.unwrap();
        store.write_records(batch()).await.unwrap();
        store.close().await.unwrap();

        let store = SqliteStore::open(&path).await.unwrap();
        let mut records = store.records().await.unwrap();
        records.sort();
        assert_eq!(records, batch().put);
        assert_eq!(store.record("o2".into()).await.unwrap(), Some(vec![3]));
        assert_eq!(store.record("none".into()).await.unwrap(), None);
        let journal = store.journal().await.unwrap();
        assert_eq!(journal, [item("0001-o2", "o2", 1), item("0002-o1", "o1", 2)], "in the order written");

        // Replaced, removed, sent.
        let next = RecordBatch {
            put: vec![("o1".into(), vec![9])],
            remove: vec!["o2".into()],
            journal: Vec::new(),
            meta: vec![("cursor".into(), None), ("clock".into(), Some("7".into()))],
        };
        store.write_records(next).await.unwrap();
        store.remove_journal(vec!["0001-o2".into()]).await.unwrap();
        assert_eq!(store.records().await.unwrap(), [("o1".to_string(), vec![9])]);
        assert_eq!(store.journal().await.unwrap(), [item("0002-o1", "o1", 2)]);
        assert_eq!(store.record_meta("cursor".into()).await.unwrap(), None);
        assert_eq!(store.record_meta("clock".into()).await.unwrap().as_deref(), Some("7"));
        store.close().await.unwrap();

        SqliteStore::destroy(&path).await.unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "every file is gone");
    });
}

#[test]
fn logging_out_empties_the_old_rows_too_and_a_closed_store_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replica.sqlite");
    older(&path, OLD_SCHEMA);
    block_on(async {
        let store = SqliteStore::open(&path).await.unwrap();
        store.write_records(batch()).await.unwrap();
        let old = || rusqlite::Connection::open(&path).unwrap().query_row("SELECT count(*) FROM changes", [], |row| row.get::<_, i64>(0));
        assert_eq!(old().unwrap(), 1, "left alone until then");
        store.clear().await.unwrap();
        assert!(old().is_err(), "the table is gone");
        assert!(store.records().await.unwrap().is_empty());
        assert!(store.journal().await.unwrap().is_empty());
        assert_eq!(store.record_meta("cursor".into()).await.unwrap(), None);

        store.close().await.unwrap();
        assert_eq!(store.records().await.unwrap_err(), StoreError::Closed);
        assert_eq!(store.write_records(batch()).await.unwrap_err(), StoreError::Closed);
        store.close().await.unwrap();
    });
}
