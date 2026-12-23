//! A page's cover and its place in the graph (`cargo test -- --ignored`). Nothing is painted:
//! the failed run shown is written by the test.

mod store;

use std::time::Duration;

use serde_json::json;

use crate::store::Store;

#[test]
#[ignore = "needs a running store"]
fn a_failed_cover_is_said_and_dismissed_and_the_graph_shows_the_page() {
    let (store, space) = Store::open();
    let failed = json!({ "mapValue": { "entries": {
        "at": { "intValue": 1 }, "status": { "stringValue": "failed" }, "error": { "stringValue": "out of paint" } } } });
    let id = store.make(&space, "Cover test (throwaway)", "page", json!({ "cover_generation": failed }));
    let login = store.make(&space, "Login test (throwaway)", "page", json!({}));
    let keyless = json!({ "mapValue": { "entries": {
        "at": { "intValue": 1 }, "status": { "stringValue": "failed" }, "needs_key": { "boolValue": true },
        "credential": { "stringValue": login } } } });
    let locked = store.make(&space, "Keyless test (throwaway)", "page", json!({ "cover_generation": keyless }));
    store.with(&[&id, &login, &locked], || {
        // Without a key, the login that lacks it is one press away.
        let mut app = store::app(&locked);
        app.wait_for("Open the OpenAI credential").unwrap();
        app.press("Open the OpenAI credential").unwrap();
        app.wait_until("the login opens", Duration::from_secs(20), |s| s.input_text("label:Name").ok().flatten() == Some("Login test (throwaway)")).unwrap();
        // A page without a cover offers one over its name.
        app.press("Add a cover").unwrap();
        app.wait_for("Paste a picture").unwrap();
        drop(app);

        let mut app = store::app(&id);
        app.wait_for("No cover was made: out of paint").unwrap();
        app.press("text:Dismiss").unwrap();
        for _ in 0..60 {
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            if store.call(&format!("/api/objects/{id}"), None)["fields"].get("cover_generation").is_none() {
                break;
            }
        }
        assert!(store.call(&format!("/api/objects/{id}"), None)["fields"].get("cover_generation").is_none());

        app.press("id:page >> text:⋯").unwrap();
        app.wait_for("Show in graph").unwrap();
        app.press("text:Show in graph").unwrap();
        // Its panel, with the page pinned.
        app.wait_for("Open").unwrap();
        app.press("text:Open").unwrap();
        app.wait_for("Write a comment…").unwrap();
    });
}
