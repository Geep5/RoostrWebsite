//! A collection as a board, a month and a gallery over a running store
//! (`cargo test -- --ignored`), its layout and filters changed in the app.

mod store;

use std::time::Duration;

use nsh_core::geometry::{Point, px};
use nsh_testing::{DragOptions, Headless};
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn cards_move_between_columns_and_layouts_change() {
    let (store, space) = Store::open();
    let one = store.make(&space, "Card one (throwaway)", "task", json!({}));
    let two = store.make(&space, "Card two (throwaway)", "task", json!({ "done": { "boolValue": true } }));
    let members = json!({ "valuesValue": { "items": [{ "stringValue": one }, { "stringValue": two }] } });
    let view = store.make(&space, "Board test (throwaway)", "collection", json!({ "collectionIds": members,
        "viewType": { "stringValue": "kanban" }, "viewGroupKey": { "stringValue": "done" } }));
    store.with(&[&view, &one, &two], || {
        let mut app = store::app(&view);
        app.wait_for_within("Not done", SOON).unwrap();
        app.wait_for_within("Card one (throwaway)", SOON).unwrap();
        // Onto the other column's card.
        app.drag("id:page >> text:Card one (throwaway)", Point::new(px(260.0), px(10.0)), DragOptions::default()).unwrap();
        becomes(&mut app, &store, &one, "done", &json!({ "boolValue": true }));

        app.press("text:Layout").unwrap();
        app.press("text:🗓️  Calendar").unwrap();
        becomes(&mut app, &store, &view, "viewType", &json!({ "stringValue": "calendar" }));
        app.press_keys(&["escape"]).unwrap();
        app.wait_for_within("Today", SOON).unwrap();
        // Both were created today.
        app.wait_for_within("Card one (throwaway)", SOON).unwrap();

        // Only what is not done: neither.
        app.press("text:Filter").unwrap();
        app.press("text:+ Add filter").unwrap();
        app.type_text("label:Search", "done").unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.wait_for_within("is checked", SOON).unwrap();
        app.press("text:is checked").unwrap();
        app.press("text:is unchecked").unwrap();
        app.wait_for_within("0 objects", SOON).unwrap();
        let rules = store.call(&format!("/api/objects/{view}"), None)["fields"]["viewFilters"].to_string();
        assert!(rules.contains("notEqual"), "{rules}");
    });
}

fn becomes(app: &mut Headless, store: &Store, id: &str, key: &str, want: &Value) {
    let mut last = json!(null);
    for _ in 0..80 {
        last = store.call(&format!("/api/objects/{id}"), None)["fields"][key].clone();
        if last == *want {
            return;
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(last, *want, "{key}");
}
