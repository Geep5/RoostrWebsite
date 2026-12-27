//! This device's replica.

use std::path::PathBuf;
use std::sync::Arc;

use roostr_replica::{ReplicaBackend, ReplicaParts};

use crate::local::IosLocalKv;

/// The replica's file: `$ROOSTR_DB` when set (development), else `Application
/// Support/Roostr/roostr.sqlite`, where the Swift app kept it.
fn database_path() -> PathBuf {
    if let Some(path) = std::env::var_os("ROOSTR_DB") {
        return path.into();
    }
    let home = std::env::var_os("HOME").map_or_else(std::env::temp_dir, PathBuf::from);
    home.join("Library/Application Support/Roostr/roostr.sqlite")
}

/// Opens the replica (the store migrates the Swift app's schema in place).
pub fn open() -> anyhow::Result<ReplicaBackend> {
    let database = database_path();
    let dir = database
        .parent()
        .map_or_else(std::env::temp_dir, PathBuf::from);
    std::fs::create_dir_all(&dir)?;
    let store = futures::executor::block_on(roostr_replica_store::SqliteChangeStore::open(
        database.clone(),
    ))
    .map_err(|error| anyhow::anyhow!("{error}"))?;
    let kv = IosLocalKv::open(&dir.join("local.json"))?;
    // A fresh install starts lite; the Swift app's vault, when there is one, stays full.
    // Record sync unless `local.json` sets `roostr-records` to "0".
    let store = Arc::new(store);
    let backend = ReplicaBackend::new(ReplicaParts {
        engine: roostr_engine::Engine::native().map_err(|error| anyhow::anyhow!("{error}"))?,
        store: store.clone(),
        legacy: Some(store.clone()),
        kv: Arc::new(kv),
        label: "this device's replica".into(),
    })
    .lite_by_default();
    futures::executor::block_on(backend.records_if_flagged(store))
}
