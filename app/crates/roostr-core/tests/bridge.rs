//! Bridge mode end to end: the store over the daemon API over a bridge to a
//! fake Roostr Ext that answers each request as the serving computer's store
//! would. Nothing goes out before the extension is ready; then the store
//! loads (spaces, objects, types and agents from queries), follows the
//! commit stream the extension forwards, and counts as bootstrapped.
#![cfg(not(target_family = "wasm"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use roostr_core::bridge::{Bridge, Parent};
use roostr_core::daemon_api::DaemonApi;
use roostr_core::store::USER_PREFS_ID;
use roostr_core::{Connection, State, StoreEvent};
use serde_json::{Value as Json, json};

const EXT: &str = "chrome-extension://roostrextensionid";

/// What the app posted to its parent window, with the target origin.
#[derive(Clone, Default)]
struct Panel(Arc<Mutex<Vec<(Json, String)>>>);

impl Parent for Panel {
    fn post(&self, message: &Json, target_origin: &str) {
        self.0
            .lock()
            .push((message.clone(), target_origin.to_string()));
    }
}

/// The store events the app saw.
#[derive(Default)]
struct Seen(Vec<StoreEvent>);

/// The serving computer's store, as the extension relays it.
fn store_answer(path: &str, body: Option<&str>) -> (u16, Json) {
    let body: Json = body.map_or(Json::Null, |b| serde_json::from_str(b).expect("json body"));
    match path {
        "/api/settings" => (200, json!({ "hasKey": true, "authorId": "me" })),
        "/api/channels" => (200, json!([{ "id": "space-1", "name": "Home" }])),
        "/api/objects" => (
            200,
            json!([{ "id": "doc-1", "typeKey": "page", "name": "Plan", "channelId": "space-1" }]),
        ),
        "/api/relations" => (200, json!([])),
        "/api/query" if body["type"] == "agent" => (
            200,
            json!({ "total": 1, "records": [{ "id": "agent-1", "typeKey": "agent",
                "fields": { "name": { "stringValue": "Helper" } } }] }),
        ),
        "/api/query" => (
            200,
            json!({ "total": 1, "records": [{ "id": "type-note", "typeKey": "type",
                "fields": { "key": { "stringValue": "note" }, "name": { "stringValue": "Note" } } }] }),
        ),
        "/api/mutate" => (200, json!({ "ok": true })),
        path if path == format!("/api/objects/{USER_PREFS_ID}") => {
            (404, json!({ "error": "not found" }))
        }
        _ => (200, json!({})),
    }
}

/// Poll the app, answering every request the panel has not answered yet,
/// until `done` holds.
fn run_until(
    s: &mut State,
    bridge: &Bridge<Panel>,
    panel: &Panel,
    answered: &mut usize,
    what: &str,
    done: impl Fn(&State) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(s) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        s.poll();
        let posted: Vec<(Json, String)> = panel.0.lock()[*answered..].to_vec();
        *answered += posted.len();
        for (message, origin) in posted {
            assert_eq!(origin, EXT, "posted only to the extension: {message}");
            if message["roostr"] != "bridge-req" {
                continue;
            }
            let (status, body) = store_answer(
                message["path"].as_str().expect("a path"),
                message["body"].as_str(),
            );
            bridge.receive(
                EXT,
                &json!({ "roostr": "bridge-res", "id": message["id"], "status": status,
                    "body": body.to_string() }),
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_panel_answering_requests_loads_the_store_and_feeds_its_events() {
    let dir = std::env::temp_dir().join(format!("roostr-bridge-{}", uuid::Uuid::new_v4()));
    // SAFETY: this test binary's only test, before the state reads it.
    unsafe { std::env::set_var("ROOSTR_UI_STATE", dir.join("ui-state.json")) };
    let panel = Panel::default();
    let bridge = Bridge::new(panel.clone());
    bridge.hello();
    let mut s = State::new(Arc::new(DaemonApi::over(bridge.clone())), None);
    s.on_store(|s, event| s.slot::<Seen>().0.push(event.clone()));

    // Until the extension is ready, the app has said hello and nothing else.
    for _ in 0..20 {
        s.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    let posted = panel.0.lock().clone();
    assert_eq!(
        posted,
        vec![(json!({ "roostr": "bridge-hello" }), "*".to_string())]
    );
    assert_eq!(s.store.connection, Connection::Connecting);
    bridge.receive(
        "https://evil.example",
        &json!({ "roostr": "bridge-ready", "host": "Evil" }),
    );
    s.poll();
    assert_eq!(panel.0.lock().len(), 1, "a web page can't open the bridge");

    bridge.receive(
        EXT,
        &json!({ "roostr": "bridge-ready", "host": "Mac Studio" }),
    );
    let mut answered = 1;
    run_until(
        &mut s,
        &bridge,
        &panel,
        &mut answered,
        "the first load",
        |s| s.store.loaded && s.store.status.bootstrapped,
    );
    assert_eq!(s.store.connection, Connection::Ready);
    assert_eq!(
        s.store.backend().describe(),
        "Mac Studio through Roostr Ext"
    );
    assert_eq!(
        s.store.space("space-1").map(|c| c.name.as_str()),
        Some("Home")
    );
    assert_eq!(
        s.store.summary("doc-1").map(|o| o.name.as_str()),
        Some("Plan")
    );
    assert!(
        s.store
            .types
            .iter()
            .any(|t| t.key == "note" && t.name == "Note")
    );
    assert_eq!(
        s.store.agent("agent-1").map(|a| a.name.as_str()),
        Some("Helper")
    );
    assert!(
        panel
            .0
            .lock()
            .iter()
            .any(|(m, _)| m["roostr"] == "bridge-events-open"),
        "the store asked for the commit stream"
    );
    assert!(s.slot::<Seen>().0.contains(&StoreEvent::Reconnected));

    bridge.receive(
        EXT,
        &json!({ "roostr": "bridge-event", "data": r#"{"objectId":"doc-1"}"# }),
    );
    run_until(&mut s, &bridge, &panel, &mut answered, "the commit", |s| {
        s.get::<Seen>()
            .is_some_and(|seen| seen.0.contains(&StoreEvent::Committed("doc-1".into())))
    });
}
