//! A local RoostrRelay, record-mode replicas on it and the pack builder's
//! part, for the tests that run records end to end.
//! Include with `#[path = "support/record_world.rs"] mod record_world;`.
#![allow(dead_code)]

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use roostr_core::Backend;
use roostr_core::backend::JsonMap;
use roostr_engine::pack::pack_build;
use roostr_engine::record::Record;
use roostr_nostr::relay::SubscriptionItem;
use roostr_nostr::{EventTemplate, Filter, Keys, Relay};
use roostr_replica::local::{FileLocalKv, LocalKv};
use roostr_replica::records::{
    PACK_KIND, PATCH_KIND, PackAnnouncement, RecordHost, RecordSync, Records, StreamKey, seal_pack,
};
use roostr_replica::{RELAYS, ReplicaBackend, ReplicaParts};
use roostr_replica_store::{RecordStore, SqliteChangeStore};
use serde_json::{Value, json};

use crate::support::eventually;

pub const WAIT: Duration = Duration::from_secs(60);
pub const T: Duration = Duration::from_secs(10);

pub fn params(value: Value) -> JsonMap {
    value.as_object().cloned().unwrap()
}

// ── A local RoostrRelay ─────────────────────────────────────────────

pub fn relay_binary() -> PathBuf {
    if let Some(bin) = std::env::var_os("ROOSTR_RELAY_BIN") {
        return bin.into();
    }
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../RoostrRelay/src");
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("roostr-relay");
    static BUILT: std::sync::Once = std::sync::Once::new();
    BUILT.call_once(|| {
        let status = Command::new(std::env::var("ODIN").unwrap_or_else(|_| "odin".into()))
            .arg("build")
            .arg(&source)
            .arg(format!("-out:{}", out.display()))
            .status()
            .expect("odin builds RoostrRelay (or set ROOSTR_RELAY_BIN)");
        assert!(
            status.success(),
            "building RoostrRelay from {}",
            source.display()
        );
    });
    out
}

pub struct LocalRelay {
    child: Option<Child>,
    pub port: u16,
    data: tempfile::TempDir,
    pub url: String,
}

impl LocalRelay {
    pub fn start() -> Self {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut relay = Self {
            child: None,
            port,
            data: tempfile::tempdir().unwrap(),
            url: format!("ws://127.0.0.1:{port}"),
        };
        relay.up();
        relay
    }

    pub fn up(&mut self) {
        let child = Command::new(relay_binary())
            .env("PORT", self.port.to_string())
            .env("DB_PATH", self.data.path().join("relay.db"))
            .env("RELAY_ALLOWED_PUBKEYS", "")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start roostr-relay");
        self.child = Some(child);
        for _ in 0..200 {
            if TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("roostr-relay did not listen on {}", self.port);
    }

    pub fn down(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn http(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for LocalRelay {
    fn drop(&mut self) {
        self.down();
    }
}

// ── Replicas ────────────────────────────────────────────────────────

pub async fn record_replica(
    dir: &Path,
    relays: &[&str],
    keys: &Keys,
) -> (ReplicaBackend, Arc<SqliteChangeStore>) {
    let store = Arc::new(
        SqliteChangeStore::open(dir.join("replica.sqlite"))
            .await
            .unwrap(),
    );
    let kv = Arc::new(FileLocalKv::open(dir.join("local.json")).unwrap());
    kv.set(RELAYS, Some(&serde_json::to_string(relays).unwrap()));
    kv.set(roostr_replica::records::RECORDS_FLAG, Some("1"));
    let backend = ReplicaBackend::new(ReplicaParts {
        engine: roostr_engine::Engine::native().unwrap(),
        store: store.clone(),
        legacy: Some(store.clone()),
        kv,
        label: "record test replica".into(),
    })
    .records_if_flagged(store.clone())
    .await
    .unwrap();
    assert!(backend.records().is_some(), "the flag turns record mode on");
    backend
        .mutate(
            "nostr_key_import",
            params(json!({ "key": keys.secret_hex() })),
        )
        .await
        .unwrap();
    backend.start().await.unwrap();
    (backend, store)
}

pub async fn journal_drains(store: &SqliteChangeStore) -> bool {
    eventually(WAIT, async || store.journal().await.unwrap().is_empty()).await
}

pub struct Nobody;

impl RecordHost for Nobody {
    fn on_records(&self, _: Vec<String>) {}
    fn space_of(&self, _: &str) -> Option<String> {
        None
    }
}

/// A bare record sync on an in-memory store (no backend, no engine).
pub async fn bare_sync(keys: &Keys, relay: &str) -> RecordSync {
    let store: Arc<dyn RecordStore> = Arc::new(SqliteChangeStore::in_memory().await.unwrap());
    let records = Arc::new(Records::open(store).await.unwrap());
    RecordSync::new(
        keys.clone(),
        vec![relay.to_string()],
        records,
        Arc::new(Nobody),
    )
    .unwrap()
}

/// The stream's head on the relay (EOSE `{head, oldest}`).
pub async fn heads(relay: &str, stream: &StreamKey, keys: &Keys) -> (u64, u64) {
    let relay = Relay::new(relay);
    let filter = Filter::new().kinds([PATCH_KIND]).after(0).limit(1);
    let filter = match &stream.s {
        Some(s) => filter.tag('s', [s.clone()]),
        None => filter.authors([keys.pubkey()]),
    };
    let mut sub = relay.subscribe(vec![filter]);
    loop {
        match sub.next().await {
            Some(Ok(SubscriptionItem::Cursor(value))) => {
                return (
                    value["head"].as_u64().unwrap(),
                    value["oldest"].as_u64().unwrap(),
                );
            }
            Some(Ok(_)) => {}
            other => panic!("no EOSE heads: {other:?}"),
        }
    }
}

/// What a pack builder does: pack `records` at `cursor`, upload the blob
/// to the relay's Blossom, announce it, delete the patches it covers.
pub async fn build_pack(
    relay: &LocalRelay,
    keys: &Keys,
    stream: &StreamKey,
    records: &[Record],
    cursor: u64,
) -> PackAnnouncement {
    let pack = pack_build(records, &stream.stream, cursor).unwrap();
    let blob = stream.pack_blob(&pack.plaintext, cursor);
    let sha = roostr_core::blossom::sha256_hex(&blob);
    let auth = keys.sign(roostr_nostr::blossom::upload_auth_template(
        &sha,
        "pack",
        roostr_nostr::now_s(),
    ));
    let url = roostr_core::blossom::upload_blob(
        &relay.http(),
        &blob,
        &sha,
        &roostr_nostr::blossom::authorization_header(&auth),
    )
    .await
    .unwrap();
    let announcement = PackAnnouncement {
        v: 1,
        stream: stream.stream.clone(),
        cursor,
        sha256: sha,
        size: blob.len() as u64,
        url,
        root: hex::encode(pack.root),
        buckets: pack
            .header
            .buckets
            .iter()
            .map(|b| hex::encode(&b.hash[..8]))
            .collect(),
        records: pack.header.records,
        built_at: 0,
        builder: keys.pubkey().to_string(),
        deleted_through: cursor,
    };
    let client = Relay::new(relay.url.as_str());
    let event = seal_pack(keys, stream, &announcement, roostr_nostr::now_s()).unwrap();
    client.publish(&event, T).await.unwrap();
    // Retention: the covered patches go (NIP-09).
    let patches = async || -> Vec<String> {
        let all = Filter::new().kinds([PATCH_KIND]).authors([keys.pubkey()]);
        let events = client.query(vec![all], T).await.unwrap();
        let of_stream = events.into_iter().filter(|e| e.tag("s") == stream.s.as_deref());
        of_stream.map(|e| e.id).collect()
    };
    let covered = patches().await;
    if !covered.is_empty() {
        let deletion = keys.sign(EventTemplate {
            kind: 5,
            created_at: roostr_nostr::now_s(),
            tags: covered.into_iter().map(|id| vec!["e".to_string(), id]).collect(),
            content: String::new(),
        });
        client.publish(&deletion, T).await.unwrap();
        assert!(patches().await.is_empty(), "the relay dropped the covered patches");
    }
    // The announcement is on the relay.
    let announced = client
        .query(
            vec![
                Filter::new()
                    .kinds([PACK_KIND])
                    .tag('d', [stream.d.clone()]),
            ],
            T,
        )
        .await
        .unwrap();
    assert_eq!(announced.len(), 1);
    announcement
}

