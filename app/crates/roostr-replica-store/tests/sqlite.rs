//! SQLite backend: records with their journal and meta, and what an older
//! app's database still holds.
#![cfg(not(target_family = "wasm"))]

use std::collections::HashSet;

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

/// `path` as an app of the old protocol left it: `schema` and its rows.
fn older(path: &std::path::Path, sql: &str) {
    rusqlite::Connection::open(path).unwrap().execute_batch(sql).unwrap();
}

const LAST_SCHEMA: &str = "
    CREATE TABLE changes (id TEXT PRIMARY KEY, object_id TEXT NOT NULL, seq INTEGER NOT NULL, bytes BLOB NOT NULL,
        json TEXT NOT NULL, b TEXT, rebased INTEGER NOT NULL DEFAULT 0);
    CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE checkpoints (object_id TEXT PRIMARY KEY, bytes BLOB NOT NULL, hash TEXT NOT NULL, heads TEXT NOT NULL,
        covered INTEGER NOT NULL);
    CREATE TABLE bases (object_id TEXT NOT NULL, hash TEXT NOT NULL, epoch INTEGER NOT NULL, created_at INTEGER NOT NULL,
        prev_base TEXT NOT NULL DEFAULT '', bytes BLOB NOT NULL, PRIMARY KEY (object_id, hash));
    INSERT INTO changes VALUES ('second', 'o1', 2, x'02', '{\"n\":2}', NULL, 0), ('first', 'o1', 1, x'01', '{\"n\":1}', NULL, 0),
        ('folded', 'o1', 3, x'03', '{\"n\":3}', NULL, 1), ('other', 'o2', 4, x'04', '{\"n\":4}', NULL, 0);
    INSERT INTO checkpoints VALUES ('o3', x'0A00', 'h', '[]', 1);
    INSERT INTO bases VALUES ('o4', 'b1', 1, 100, '', x'01'), ('o4', 'b2', 2, 200, 'b1', x'02');
    INSERT INTO meta VALUES ('cursor', '42'), ('pending:second', '{}'), ('pending:s/1/first', '{}'), ('published:first', '1');";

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
fn an_older_apps_database_is_read_and_then_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replica.sqlite");
    older(&path, LAST_SCHEMA);
    block_on(async {
        let store = SqliteStore::open(&path).await.unwrap();
        assert_eq!(store.legacy_objects().await.unwrap(), ["o1", "o2", "o3", "o4"]);
        let object = store.legacy_object("o1".into()).await.unwrap();
        let ids: Vec<&str> = object.changes.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["first", "second"], "as stored, without the folded one");
        assert_eq!(object.changes[0].json, r#"{"n":1}"#);
        assert_eq!(store.legacy_object("o3".into()).await.unwrap().checkpoint, Some(vec![10, 0]));
        let bases = store.legacy_object("o4".into()).await.unwrap().bases;
        let newest = bases.iter().find(|base| base.epoch == 2).unwrap();
        assert_eq!((bases.len(), newest.created_at, newest.prev_base.as_str()), (2, 200, "b1"));
        // `first` was sent to the personal stream before its space was shared.
        assert_eq!(store.legacy_unsent().await.unwrap(), HashSet::from(["second".to_string()]));

        store.write_records(batch()).await.unwrap();
        store.drop_legacy().await.unwrap();
        assert!(store.legacy_objects().await.unwrap().is_empty());
        assert!(store.legacy_unsent().await.unwrap().is_empty());
        assert_eq!(store.legacy_object("o1".into()).await.unwrap(), LegacyObject::default());
        assert_eq!(store.records().await.unwrap().len(), 2, "the records stay");
        store.close().await.unwrap();
    });
    let db = rusqlite::Connection::open(&path).unwrap();
    let count = "SELECT count(*) FROM sqlite_master WHERE type = 'table'";
    assert_eq!(db.query_row(count, [], |row| row.get::<_, i64>(0)).unwrap(), 3, "records, journal, record_meta");
}

/// The first iPhone app's tables: no `rebased`, no bases or checkpoints.
#[test]
fn the_first_iphone_apps_database_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("changes.sqlite");
    older(
        &path,
        "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         INSERT INTO meta VALUES ('pending:old', '{}');
         CREATE TABLE changes (id TEXT PRIMARY KEY, object_id TEXT NOT NULL, seq INTEGER NOT NULL, bytes BLOB NOT NULL, json TEXT NOT NULL);
         INSERT INTO changes VALUES ('old', 'o1', 1, x'01', '{}');",
    );
    block_on(async {
        let store = SqliteStore::open(&path).await.unwrap();
        assert_eq!(store.legacy_objects().await.unwrap(), ["o1"]);
        let object = store.legacy_object("o1".into()).await.unwrap();
        let change = LegacyChange { id: "old".into(), json: "{}".into() };
        assert_eq!(object, LegacyObject { changes: vec![change], ..LegacyObject::default() });
        assert_eq!(store.legacy_unsent().await.unwrap(), HashSet::from(["old".to_string()]));
    });
}

#[test]
fn logging_out_empties_the_old_rows_too_and_a_closed_store_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("replica.sqlite");
    older(&path, LAST_SCHEMA);
    block_on(async {
        let store = SqliteStore::open(&path).await.unwrap();
        store.write_records(batch()).await.unwrap();
        store.clear().await.unwrap();
        assert!(store.records().await.unwrap().is_empty());
        assert!(store.journal().await.unwrap().is_empty());
        assert_eq!(store.record_meta("cursor".into()).await.unwrap(), None);
        assert!(store.legacy_objects().await.unwrap().is_empty());

        store.close().await.unwrap();
        assert_eq!(store.records().await.unwrap_err(), StoreError::Closed);
        assert_eq!(store.write_records(batch()).await.unwrap_err(), StoreError::Closed);
        store.close().await.unwrap();
    });
}
