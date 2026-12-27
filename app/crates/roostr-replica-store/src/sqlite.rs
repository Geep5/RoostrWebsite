//! Native backend: one SQLite connection (bundled, WAL) behind a mutex; every
//! call runs on the `blocking` thread pool, never on the caller's thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::*;

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        StoreError::Backend(error.to_string())
    }
}

/// Schema version written to `PRAGMA user_version` once [`migrate`] ran.
const SCHEMA_VERSION: i64 = 2;

/// [`Store`] over SQLite: tables `records`, `journal` and `record_meta`, and
/// on a device that ran the old protocol its tables ([`LEGACY_TABLES`])
/// until their data is upgraded.
#[derive(Clone)]
pub struct SqliteStore {
    connection: Arc<Mutex<Option<Connection>>>,
}

impl SqliteStore {
    /// Opens (creating and migrating) the database at `path`.
    pub async fn open(path: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let path = path.into();
        blocking::unblock(move || Self::from_connection(Connection::open(&path)?)).await
    }

    /// A fresh in-memory store (tests, ephemeral sessions).
    pub async fn in_memory() -> Result<Self, StoreError> {
        blocking::unblock(|| Self::from_connection(Connection::open_in_memory()?)).await
    }

    /// Deletes the database at `path` with its WAL and shared-memory files
    /// (logout / identity switch). Close every store on it first.
    pub async fn destroy(path: impl Into<PathBuf>) -> Result<(), StoreError> {
        let path = path.into();
        blocking::unblock(move || {
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let mut file = path.clone().into_os_string();
                file.push(suffix);
                match std::fs::remove_file(Path::new(&file)) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(StoreError::Backend(format!(
                            "delete {}: {e}",
                            Path::new(&file).display()
                        )));
                    }
                }
            }
            Ok(())
        })
        .await
    }

    fn from_connection(mut connection: Connection) -> Result<Self, StoreError> {
        migrate(&mut connection)?;
        Ok(Self {
            connection: Arc::new(Mutex::new(Some(connection))),
        })
    }

    fn run<T, F>(&self, body: F) -> StoreFuture<'static, T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, StoreError> + Send + 'static,
    {
        let connection = self.connection.clone();
        Box::pin(blocking::unblock(move || {
            let mut guard = connection
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let connection = guard.as_mut().ok_or(StoreError::Closed)?;
            body(connection)
        }))
    }

    fn write<T, F>(&self, body: F) -> StoreFuture<'static, T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction<'_>) -> Result<T, StoreError> + Send + 'static,
    {
        self.run(move |connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let result = body(&tx)?;
            tx.commit()?;
            Ok(result)
        })
    }
}

/// Creates the schema, keeping every row an earlier one holds.
fn migrate(connection: &mut Connection) -> Result<(), StoreError> {
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.busy_timeout(std::time::Duration::from_secs(5))?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS records (object_id TEXT PRIMARY KEY, bytes BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS journal (
            key TEXT PRIMARY KEY,
            object_id TEXT NOT NULL,
            patch BLOB NOT NULL
        );
        CREATE TABLE IF NOT EXISTS record_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    // The first iPhone app's tables lack what later ones have.
    if table_exists(&tx, "changes")? {
        add_column(&tx, "changes", "rebased", "rebased INTEGER NOT NULL DEFAULT 0")?;
    }
    if table_exists(&tx, "bases")? {
        add_column(&tx, "bases", "prev_base", "prev_base TEXT NOT NULL DEFAULT ''")?;
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

fn table_exists(tx: &Connection, table: &str) -> Result<bool, StoreError> {
    Ok(tx
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?",
            [table],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn has_column(tx: &Connection, table: &str, column: &str) -> Result<bool, StoreError> {
    let mut info = tx.prepare(&format!("PRAGMA table_info({table})"))?;
    let names = info.query_map([], |row| row.get::<_, String>(1))?;
    for name in names {
        if name? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Adds `column` unless present; an older build's rows keep their values.
fn add_column(
    tx: &Connection,
    table: &str,
    column: &str,
    declaration: &str,
) -> Result<(), StoreError> {
    if !has_column(tx, table, column)? {
        tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {declaration}"))?;
    }
    Ok(())
}

impl RecordStore for SqliteStore {
    fn records(&self) -> StoreFuture<'_, Vec<(String, Vec<u8>)>> {
        self.run(|connection| {
            let mut statement = connection.prepare("SELECT object_id, bytes FROM records")?;
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    fn record(&self, object_id: String) -> StoreFuture<'_, Option<Vec<u8>>> {
        self.run(move |connection| {
            Ok(connection
                .query_row(
                    "SELECT bytes FROM records WHERE object_id = ?",
                    [object_id],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    fn write_records(&self, batch: RecordBatch) -> StoreFuture<'_, ()> {
        self.write(move |tx| {
            {
                let mut put = tx.prepare(
                    "INSERT INTO records (object_id, bytes) VALUES (?, ?)
                     ON CONFLICT(object_id) DO UPDATE SET bytes = excluded.bytes",
                )?;
                for (object_id, bytes) in &batch.put {
                    put.execute(params![object_id, bytes])?;
                }
            }
            for object_id in &batch.remove {
                tx.execute("DELETE FROM records WHERE object_id = ?", [object_id])?;
            }
            for item in &batch.journal {
                tx.execute(
                    "INSERT OR REPLACE INTO journal (key, object_id, patch) VALUES (?, ?, ?)",
                    params![item.key, item.object_id, item.patch],
                )?;
            }
            for (key, value) in &batch.meta {
                match value {
                    Some(value) => tx.execute(
                        "INSERT OR REPLACE INTO record_meta (key, value) VALUES (?, ?)",
                        params![key, value],
                    )?,
                    None => tx.execute("DELETE FROM record_meta WHERE key = ?", [key])?,
                };
            }
            Ok(())
        })
    }

    fn journal(&self) -> StoreFuture<'_, Vec<JournalItem>> {
        self.run(|connection| {
            let mut statement =
                connection.prepare("SELECT key, object_id, patch FROM journal ORDER BY key")?;
            let rows = statement
                .query_map([], |row| {
                    Ok(JournalItem {
                        key: row.get(0)?,
                        object_id: row.get(1)?,
                        patch: row.get(2)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
    }

    fn remove_journal(&self, keys: Vec<String>) -> StoreFuture<'_, ()> {
        self.write(move |tx| {
            for key in &keys {
                tx.execute("DELETE FROM journal WHERE key = ?", [key])?;
            }
            Ok(())
        })
    }

    fn record_meta(&self, key: String) -> StoreFuture<'_, Option<String>> {
        self.run(move |connection| {
            Ok(connection
                .query_row("SELECT value FROM record_meta WHERE key = ?", [key], |row| {
                    row.get(0)
                })
                .optional()?)
        })
    }
}

/// The old protocol's tables.
const LEGACY_TABLES: [&str; 6] = ["changes", "checkpoints", "bases", "held", "replay_cache", "meta"];

impl LegacyStore for SqliteStore {
    fn legacy_objects(&self) -> StoreFuture<'_, Vec<String>> {
        self.run(|connection| {
            let mut selects = Vec::new();
            for table in ["changes", "checkpoints", "bases"] {
                if table_exists(connection, table)? {
                    selects.push(format!("SELECT object_id FROM {table}"));
                }
            }
            if selects.is_empty() {
                return Ok(Vec::new());
            }
            let mut select = connection.prepare(&format!("{} ORDER BY object_id", selects.join(" UNION ")))?;
            let ids = select.query_map([], |row| row.get(0))?;
            Ok(ids.collect::<Result<_, _>>()?)
        })
    }

    fn legacy_object(&self, object_id: String) -> StoreFuture<'_, LegacyObject> {
        self.run(move |connection| {
            let tx = connection.transaction()?;
            let mut object = LegacyObject::default();
            if table_exists(&tx, "changes")? {
                object.changes = tx
                    .prepare_cached("SELECT id, json FROM changes WHERE object_id = ? AND rebased = 0 ORDER BY seq")?
                    .query_map([&object_id], |row| {
                        Ok(LegacyChange {
                            id: row.get(0)?,
                            json: row.get(1)?,
                        })
                    })?
                    .collect::<Result<_, _>>()?;
            }
            if table_exists(&tx, "bases")? {
                object.bases = tx
                    .prepare_cached("SELECT hash, epoch, created_at, prev_base, bytes FROM bases WHERE object_id = ?")?
                    .query_map([&object_id], |row| {
                        Ok(LegacyBase {
                            hash: row.get(0)?,
                            epoch: row.get(1)?,
                            created_at: row.get(2)?,
                            prev_base: row.get(3)?,
                            bytes: row.get(4)?,
                        })
                    })?
                    .collect::<Result<_, _>>()?;
            }
            if table_exists(&tx, "checkpoints")? {
                object.checkpoint = tx
                    .prepare_cached("SELECT bytes FROM checkpoints WHERE object_id = ?")?
                    .query_row([&object_id], |row| row.get(0))
                    .optional()?;
            }
            Ok(object)
        })
    }

    fn legacy_unsent(&self) -> StoreFuture<'_, HashSet<String>> {
        self.run(|connection| {
            if !table_exists(connection, "meta")? {
                return Ok(HashSet::new());
            }
            // ';' sorts right after ':': the key ranges of both prefixes.
            let keys = connection
                .prepare(
                    "SELECT key FROM meta WHERE (key >= 'pending:' AND key < 'pending;')
                        OR (key >= 'published:' AND key < 'published;')",
                )?
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(legacy::unsent(keys.iter().map(String::as_str)))
        })
    }

    fn drop_legacy(&self) -> StoreFuture<'_, ()> {
        self.run(|connection| {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            drop_legacy(&tx)?;
            tx.commit()?;
            // Most of the file on a device that held a whole vault.
            connection.execute_batch("VACUUM")?;
            Ok(())
        })
    }
}

fn drop_legacy(tx: &Transaction<'_>) -> Result<(), StoreError> {
    for table in LEGACY_TABLES {
        tx.execute_batch(&format!("DROP TABLE IF EXISTS {table}"))?;
    }
    Ok(())
}

impl Store for SqliteStore {
    fn clear(&self) -> StoreFuture<'_, ()> {
        self.write(|tx| {
            drop_legacy(tx)?;
            tx.execute_batch("DELETE FROM records; DELETE FROM journal; DELETE FROM record_meta;")?;
            Ok(())
        })
    }

    fn close(&self) -> StoreFuture<'_, ()> {
        let connection = self.connection.clone();
        Box::pin(blocking::unblock(move || {
            let taken = connection
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            match taken {
                Some(connection) => connection.close().map_err(|(_, e)| e.into()),
                None => Ok(()),
            }
        }))
    }
}
