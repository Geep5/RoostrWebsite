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
    store.with(&[&id], || {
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
