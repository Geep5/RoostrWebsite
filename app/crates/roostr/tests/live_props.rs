//! Changing properties on a page of a running store (`cargo test -- --ignored`): a text typed,
//! a box ticked, a property added from the menu, one removed.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

#[test]
#[ignore = "needs a running store"]
fn properties_change_in_the_pane() {
    let (store, space) = Store::open();
    let fields = json!({ "done": { "boolValue": true }, "description": { "stringValue": "Before" } });
    let page = store.make(&space, "Properties test (throwaway)", "task", fields);
    store.with(&[&page], || {
        let mut app = store::app(&page);
        app.wait_for("Description").unwrap();
        app.wait_for("label:Done").unwrap();
        let becomes = |app: &mut Headless, key: &str, want: Value| {
            let mut last = json!(null);
            for _ in 0..60 {
                last = store.call(&format!("/api/objects/{page}"), None)["fields"][key].clone();
                if last == want {
                    return;
                }
                app.wait(Duration::from_millis(100)).unwrap();
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_eq!(last, want, "{key}");
        };
        app.press("label:Done").unwrap();
        becomes(&mut app, "done", json!({ "boolValue": false }));

        app.type_text("label:Description", " and after").unwrap();
        // Leaving the field keeps what was typed.
        app.press("text:+ Add property").unwrap();
        becomes(&mut app, "description", json!({ "stringValue": "Before and after" }));

        app.type_text("label:Search", "url").unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.wait_for("label:Remove URL").unwrap();
        app.type_text("label:URL", "https://roostr.space").unwrap();
        app.press_keys(&["enter"]).unwrap();
        becomes(&mut app, "url", json!({ "stringValue": "https://roostr.space" }));

        app.press("label:Remove URL").unwrap();
        becomes(&mut app, "url", json!(null));
    });
}
