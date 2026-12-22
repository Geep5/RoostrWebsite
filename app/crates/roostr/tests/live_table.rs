//! A collection's table over a running store (`cargo test -- --ignored`): its rows, a box ticked
//! in it, and another device's changes.

mod store;

use std::time::Duration;

use serde_json::json;

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn a_table_shows_its_rows_ticks_a_box_and_follows_other_devices() {
    let (store, space) = Store::open();
    let make = |name: &str| store.make(&space, name, "task", json!({}));
    let (one, two) = (make("Row one (throwaway)"), make("Row two (throwaway)"));
    let members = json!({ "valuesValue": { "items": [{ "stringValue": two }, { "stringValue": one }] } });
    let columns = json!({ "valuesValue": { "items": [{ "stringValue": "done" }] } });
    let view = store.make(&space, "Table test (throwaway)", "collection",
        json!({ "collectionIds": members, "viewRelations": columns }));
    store.with(&[&view, &one, &two], || {
        let mut app = store::app(&view);
        app.wait_for("Row two (throwaway)").unwrap();
        app.wait_for("2 objects").unwrap();
        let rows: Vec<String> =
            app.screen().texts().into_iter().filter(|t| t.starts_with("Row ")).map(str::to_owned).collect();
        // The sidebar's come first: these were just edited.
        assert_eq!(rows[rows.len() - 2..], ["Row two (throwaway)", "Row one (throwaway)"]);

        // The first row's box.
        app.press("label:done >> nth=0").unwrap();
        let done = || store.call(&format!("/api/objects/{two}"), None)["fields"]["done"]["boolValue"] == json!(true);
        for _ in 0..60 {
            if done() {
                break;
            }
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(done(), "the box ticked in the table is ticked in the store");

        store.mutate(json!({ "action": "set_field", "object_id": one, "key": "name",
            "value": { "stringValue": "Row renamed (throwaway)" } }));
        app.wait_for_within("Row renamed (throwaway)", SOON).unwrap();
        store.mutate(json!({ "action": "set_field", "object_id": view, "key": "collectionIds",
            "value": { "valuesValue": { "items": [{ "stringValue": one }] } } }));
        app.wait_for_within("1 object", SOON).unwrap();
    });
}
