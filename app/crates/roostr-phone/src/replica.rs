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

/// Opens the replica; what an older app left in its file is upgraded as it starts.
pub fn open() -> anyhow::Result<ReplicaBackend> {
    let database = database_path();
    let dir = database
        .parent()
        .map_or_else(std::env::temp_dir, PathBuf::from);
    std::fs::create_dir_all(&dir)?;
    let kv = IosLocalKv::open(&dir.join("local.json"))?;
    futures::executor::block_on(async {
        ReplicaBackend::open(ReplicaParts {
            engine: roostr_engine::Engine::native()?,
            store: Arc::new(roostr_replica_store::SqliteStore::open(database).await?),
            kv: Arc::new(kv),
            label: "this device's replica".into(),
        })
        .await
    })
}
