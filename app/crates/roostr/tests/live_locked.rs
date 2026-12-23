//! A page that is only read, in the app over a running store: nothing in it can be changed.

mod store;

use std::time::Duration;

use nsh_core::geometry::{Point, px};
use serde_json::json;

use crate::store::Store;

#[test]
#[ignore = "needs a running store"]
fn a_built_in_tool_of_an_older_roostr_is_only_read() {
    let (store, space) = Store::open();
    let fields = json!({ "tool_builtin": { "boolValue": true } });
    let id = store.make(&space, "Locked test (throwaway)", "tool", fields);
    for (block, text, style) in [("a", "Words here", 0), ("b", "To do", 8), ("c", "Folded", 10)] {
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
            "block": { "id": block, "content": { "text": { "text": text, "style": style } } } }));
    }
    let blocks = || store.call(&format!("/api/objects/{id}"), None)["blocks"].clone();
    let before = blocks();
    store.with(&[&id], || {
        let mut app = store::app(&id);
        app.wait_for_within("Words here", Duration::from_secs(20)).unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        app.press("label:Done").unwrap();
        app.press("label:Show or hide").unwrap();
        app.press_at("Words here", Point::new(px(10.0), px(10.0))).unwrap();
        // Refused, one way or another: what counts is the page.
        let _ = app.type_text("label:Page", "more");
        let _ = app.press_keys(&["enter", "backspace", "mod+x"]);
        for _ in 0..30 {
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(blocks(), before);
        assert!(!app.shows("Empty toggle. Click or drop a block inside."));
        assert_eq!(app.screen().count("label:Block").unwrap(), 0);
    });
}
