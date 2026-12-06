//! A pinned query's sidebar widget follows the vault: records that sync in
//! (or change) after the widget first loaded show without the pinned object
//! itself changing. Field report: on a phone whose first history walk ran
//! under the open sidebar, a pinned widget kept the half-synced rows. A
//! gallery widget's cards show their objects' covers.
#![cfg(not(target_family = "wasm"))]

mod common;

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::Result;
use futures::channel::mpsc;
use parking_lot::Mutex;
use roostr_core::create::FileBytes;
use roostr_core::types::Fields;
use roostr_core::types::{
    Object, ObjectSummary, QueryResult, QueryRow, RelationDef, Settings, Space, Value,
};
use roostr_core::{Backend, BackendEvent, JsonMap, State};
use roostr_rt::{BoxFuture, BoxStream};
use serde_json::Value as Json;

use common::Harness;

/// One space with one pinned query; the query's records are `rows`.
struct Vault {
    rows: Mutex<Vec<QueryRow>>,
    /// The query shows as a gallery.
    gallery: bool,
    /// Queries the widget asked (`setId` of the pinned query).
    widget_queries: Mutex<usize>,
    /// The fields the widget's last query asked for.
    widget_fields: Mutex<Json>,
    events: Mutex<Option<mpsc::UnboundedReceiver<Result<BackendEvent>>>>,
}

fn ready<T: Send + 'static>(value: T) -> BoxFuture<T> {
    Box::pin(std::future::ready(value))
}

fn row(id: &str) -> QueryRow {
    QueryRow {
        id: id.into(),
        type_key: "agent".into(),
        name: Some(id.into()),
        ..QueryRow::default()
    }
}

/// The store's handle on the shared vault.
struct Shared(Arc<Vault>);

impl Backend for Shared {
    fn describe(&self) -> String {
        "one pinned query".into()
    }
    fn settings(&self) -> BoxFuture<Result<Settings>> {
        ready(Ok(Settings {
            has_key: true,
            ..Settings::default()
        }))
    }
    fn objects(&self) -> BoxFuture<Result<Vec<ObjectSummary>>> {
        ready(Ok(vec![ObjectSummary {
            id: "q-1".into(),
            type_key: "query".into(),
            name: "Agents".into(),
            channel_id: "sp-1".into(),
            updated_at: 1_000,
            ..ObjectSummary::default()
        }]))
    }
    fn object(&self, id: &str) -> BoxFuture<Result<Object>> {
        ready(if id == "q-1" {
            let mut fields: Fields = [
                ("name".to_string(), Value::string("Agents")),
                ("channel".to_string(), Value::string("sp-1")),
            ]
            .into();
            if self.0.gallery {
                fields.insert("viewType".into(), Value::string("gallery"));
            }
            Ok(Object {
                id: id.into(),
                type_key: "query".into(),
                fields,
                ..Object::default()
            })
        } else if id.starts_with("file-") {
            Ok(Object {
                id: id.into(),
                type_key: "file".into(),
                fields: [("file_mime".to_string(), Value::string("image/png"))].into(),
                ..Object::default()
            })
        } else {
            Err(anyhow::anyhow!("unknown object {id}"))
        })
    }
    fn channels(&self) -> BoxFuture<Result<Vec<Space>>> {
        ready(Ok(vec![Space {
            id: "sp-1".into(),
            name: "Personal".into(),
            pinned_ids: vec!["q-1".into()],
            created_at: 1,
            ..Space::default()
        }]))
    }
    fn relations(&self) -> BoxFuture<Result<Vec<RelationDef>>> {
        ready(Ok(Vec::new()))
    }
    fn query(&self, body: &Json) -> BoxFuture<Result<QueryResult>> {
        if body["setId"] != "q-1" {
            return ready(Ok(QueryResult::default()));
        }
        *self.0.widget_queries.lock() += 1;
        *self.0.widget_fields.lock() = body["fields"].clone();
        let records = self.0.rows.lock().clone();
        ready(Ok(QueryResult {
            total: records.len() as u64,
            records,
        }))
    }
    fn mutate(&self, _: &str, _: JsonMap) -> BoxFuture<Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }
    fn serving(&self, _: &[String]) -> BoxFuture<Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }
    fn sync_digest(&self) -> BoxFuture<Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }
    fn events(&self) -> BoxStream<Result<BackendEvent>> {
        match self.0.events.lock().take() {
            Some(rx) => Box::pin(rx),
            None => Box::pin(futures::stream::pending()),
        }
    }
}

/// Deliver what the backend sent, then run past the store's refresh throttle.
fn settle(h: &mut Harness) {
    h.settle();
    h.advance(Duration::from_secs(2));
}

#[test]
fn a_pinned_query_widget_reloads_when_other_objects_sync_in() {
    let (tx, rx) = mpsc::unbounded();
    let vault = Arc::new(Vault {
        rows: Mutex::new(vec![row("agent-1")]),
        gallery: false,
        widget_queries: Mutex::new(0),
        widget_fields: Mutex::new(Json::Null),
        events: Mutex::new(Some(rx)),
    });
    let mut h = Harness::new(Arc::new(Shared(vault.clone())), (1280., 800.));
    settle(&mut h);
    let loaded = *vault.widget_queries.lock();
    assert!(loaded > 0, "the sidebar shows the pinned query's widget");

    // A record the widget lists syncs in; the query object itself never changes.
    vault.rows.lock().push(row("agent-2"));
    tx.unbounded_send(Ok(BackendEvent::Committed("agent-2".into())))
        .unwrap();
    settle(&mut h);
    assert!(
        *vault.widget_queries.lock() > loaded,
        "the widget asked its query again"
    );

    // More rows than the old 4-row preview: every one is listed, none behind "+N more".
    for n in 3..=7 {
        vault.rows.lock().push(row(&format!("agent-{n}")));
    }
    tx.unbounded_send(Ok(BackendEvent::Committed("agent-7".into())))
        .unwrap();
    settle(&mut h);
    for key in [
        "w-row-agent-1",
        "w-row-agent-2",
        "w-row-agent-3",
        "w-row-agent-4",
        "w-row-agent-5",
        "w-row-agent-6",
        "w-row-agent-7",
    ] {
        assert!(h.has(key), "the widget lists {key}");
    }
}

/// A 4×2 red PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x02, 0x08, 0x02, 0x00, 0x00, 0x00, 0xf0, 0xca, 0xea,
    0x34, 0x00, 0x00, 0x00, 0x10, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x38, 0x61, 0xa3, 0x01,
    0x47, 0x0c, 0xc8, 0x1c, 0x00, 0x7e, 0xfa, 0x09, 0x61, 0xce, 0x46, 0x60, 0x27, 0x00, 0x00, 0x00,
    0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[test]
fn a_pinned_gallery_card_shows_its_objects_cover() {
    let (tx, rx) = mpsc::unbounded();
    let mut covered = row("covered");
    covered.type_key = "page".into();
    covered.fields = [
        ("name".to_string(), Value::string("Covered page")),
        ("cover".to_string(), Value::string("file-1")),
        ("cover_y".to_string(), Value::float(0.2)),
    ]
    .into();
    let mut plain = row("plain");
    plain.type_key = "page".into();
    plain.fields = [("name".to_string(), Value::string("Plain page"))].into();
    let vault = Arc::new(Vault {
        rows: Mutex::new(vec![covered, plain]),
        gallery: true,
        widget_queries: Mutex::new(0),
        widget_fields: Mutex::new(Json::Null),
        events: Mutex::new(Some(rx)),
    });
    // The File loader the editor installs in the app: here, the PNG, counted.
    let loads = Arc::new(AtomicUsize::new(0));
    let counted = loads.clone();
    let mut h = Harness::with_setup(
        Arc::new(Shared(vault.clone())),
        (1280., 800.),
        move |s: &mut State| {
            s.file_bytes = Some(FileBytes(Rc::new(move |_: Fields, s: &State| {
                counted.fetch_add(1, Ordering::SeqCst);
                s.rt.spawn(async move |_| Ok((PNG.to_vec(), "image/png".to_string())))
            })));
        },
    );
    settle(&mut h);

    let fields = vault.widget_fields.lock().clone();
    for key in ["cover", "cover_y"] {
        assert!(
            fields
                .as_array()
                .is_some_and(|f| f.iter().any(|k| k == key)),
            "the gallery's query asks for {key}: {fields}"
        );
    }
    assert!(h.has("w-cover:covered"), "the covered card draws its cover");
    assert!(!h.has("w-cover:plain"), "the plain card has no cover");
    let texts = h.texts();
    for name in ["Covered page", "Plain page"] {
        assert!(texts.iter().any(|t| t == name), "{name} still shows");
    }
    let card = h.rect("w-card:covered").expect("covered card");
    let art = h.rect("w-cover:covered").expect("cover art");
    assert_eq!(art, card, "the art fills its card");
    assert_eq!(card[3], 56., "a covered card is taller");
    let plain = h.rect("w-card:plain").expect("plain card");
    assert!(plain[3] < card[3], "the plain card keeps its height");

    // The widget reloads (a record changed): the cover is not loaded again.
    let asked = *vault.widget_queries.lock();
    tx.unbounded_send(Ok(BackendEvent::Committed("covered".into())))
        .unwrap();
    settle(&mut h);
    assert!(*vault.widget_queries.lock() > asked, "the widget reloaded");
    assert!(h.has("w-cover:covered"), "the cover still shows");
    assert_eq!(loads.load(Ordering::SeqCst), 1, "the File loaded once");
}
