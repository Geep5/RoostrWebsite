//! A property's page and a type's settings (`cargo test -- --ignored`): what a property is for,
//! where it shows, what it links, who has a value; then the property deleted with its values.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

fn until(app: &mut Headless, what: &str, is: impl Fn() -> bool) {
    for _ in 0..100 {
        if is() {
            return;
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what} never happened");
}

#[test]
#[ignore = "needs a running store"]
fn a_property_s_page_changes_it_and_deletes_it_with_its_values() {
    let (store, space) = Store::open();
    let key = format!("throwaway_link_{}", std::process::id());
    let text = |t: &str| json!({ "stringValue": t });
    let rel = store.make(&space, "Belongs to (throwaway)", "relation", json!({ "key": text(&key), "format": text("object") }));
    let kind = store.make(&space, "Gadget (throwaway)", "type", json!({ "key": text(&format!("{key}_type")) }));
    let to = store.make(&space, "Target (throwaway)", "page", json!({}));
    let link = json!({ "valuesValue": { "items": [{ "linkValue": { "targetId": to, "relationKey": key } }] } });
    let from = store.make(&space, "Holder (throwaway)", "page", json!({ &key: link }));
    let field = |id: &str, key: &str| -> Value { store.call(&format!("/api/objects/{id}"), None)["fields"][key].clone() };
    store.with(&[&from, &to, &kind, &rel], || {
        let mut app = store::app(&rel);
        app.wait_for_within("Object · 1 object with a value", SOON).unwrap();
        app.wait_for("id:page >> text:Holder (throwaway)").unwrap();
        app.wait_for("id:page >> text:Target (throwaway)").unwrap();

        app.type_text("id:page >> label:What it is for", "The gadget it is part of").unwrap();
        app.press("id:page >> text:Who").unwrap();
        until(&mut app, "shows under Who", || field(&rel, "role") == text("who"));

        app.press("text:Any object ▾").unwrap();
        until(&mut app, "said what it is for", || field(&rel, "description") == text("The gadget it is part of"));
        app.type_text("label:Search", "Gadget (throwaway)").unwrap();
        app.press_keys(&["enter"]).unwrap();
        until(&mut app, "links gadgets only", || field(&rel, "object_types")["valuesValue"]["items"] == json!([text(&kind)]));
        app.wait_for("Only these types can be linked.").unwrap();
        app.press_keys(&["escape"]).unwrap();

        app.press("id:page >> text:⋯").unwrap();
        app.press("text:Delete property…").unwrap();
        app.wait_for_within("Delete “Belongs to (throwaway)”?", SOON).unwrap();
        for _ in 0..50 {
            if app.screen().texts().iter().any(|t| t.contains("from 1 object —")) {
                break;
            }
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(30));
        }
        app.press("text:Delete property").unwrap();
        until(&mut app, "its value is gone", || field(&from, &key).is_null());
        app.wait_for_gone("Delete “Belongs to (throwaway)”?", SOON).unwrap();
        let left = store.call("/api/query", Some(json!({ "filters": [{ "key": "id", "condition": "equal", "value": rel }] })));
        assert_eq!(left["total"], 0);

        // The type it linked: its objects become tasks.
        drop(app);
        let mut app = store::app(&kind);
        app.wait_for_within("Checkbox bound to Done", SOON).unwrap();
        app.press("text:✅ Task").unwrap();
        until(&mut app, "tasks", || field(&kind, "layout") == text("task"));
    });
}
