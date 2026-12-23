//! Changing rows from their table (`cargo test -- --ignored`): one cell in place, then one
//! property on several rows at once.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

fn until(app: &mut Headless, what: &str, is: impl Fn() -> bool) {
    for _ in 0..80 {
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
fn a_cell_and_several_rows_are_changed_from_the_table() {
    let (store, space) = Store::open();
    let make = |name: &str| store.make(&space, name, "task", json!({}));
    let (one, two) = (make("Rows one (throwaway)"), make("Rows two (throwaway)"));
    let members = json!({ "valuesValue": { "items": [{ "stringValue": one }, { "stringValue": two }] } });
    let columns = json!({ "valuesValue": { "items": [{ "stringValue": "description" }] } });
    let view = store.make(&space, "Rows test (throwaway)", "collection",
        json!({ "collectionIds": members, "viewRelations": columns }));
    let field = |id: &str, key: &str| -> Value { store.call(&format!("/api/objects/{id}"), None)["fields"][key].clone() };
    store.with(&[&view, &one, &two], || {
        let mut app = store::app(&view);
        app.wait_for("2 objects").unwrap();
        app.press("label:Description of Rows one (throwaway)").unwrap();
        app.type_text("id:editing >> label:Description", "typed here").unwrap();
        app.press("label:Description of Rows two (throwaway)").unwrap();
        until(&mut app, "the cell saved", || field(&one, "description")["stringValue"] == "typed here");

        app.press("label:Pick Rows one (throwaway)").unwrap();
        app.press("label:Pick Rows two (throwaway)").unwrap();
        app.wait_for("2 picked").unwrap();
        app.press("text:Change…").unwrap();
        app.wait_for("Edit a property (2)").unwrap();
        app.press("text:Edit a property (2)").unwrap();
        app.type_text("label:Search", "Done").unwrap();
        app.press_key("Enter").unwrap();
        app.wait_for("‹ Done").unwrap();
        for _ in 0..50 {
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            if app.press("label:Done").is_ok() {
                break;
            }
        }
        for id in [&one, &two] {
            until(&mut app, "both rows done", || field(id, "done")["boolValue"] == true);
        }
    });
}
