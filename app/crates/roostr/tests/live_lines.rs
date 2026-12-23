//! Working on whole lines with a finger, in the app as an iPhone over a running store.

mod store;

use std::panic::AssertUnwindSafe;
use std::time::Duration;

use nsh_core::geometry::{Point, px};
use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

fn saved(app: &mut Headless, store: &Store, id: &str, want: &[&str]) {
    let mut last = Vec::new();
    for _ in 0..80 {
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let object = store.call(&format!("/api/objects/{id}"), None);
        let text = |b: &Value| b["content"]["text"]["text"].as_str().unwrap_or("?").to_owned();
        last = object["blocks"].as_array().unwrap().iter().map(text).collect();
        if last == want {
            return;
        }
    }
    assert_eq!(last, want);
}

#[test]
#[ignore = "needs a running store"]
fn lines_are_held_and_worked_on() {
    let (store, space) = Store::open();
    let id = store.make(&space, "Lines test (throwaway)", "page", json!({}));
    for text in ["Hens", "Eggs", "Feed", "Water"] {
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
            "block": { "id": text, "content": { "text": { "text": text, "style": 0 } } } }));
    }
    store.with(&[&id], AssertUnwindSafe(|| {
        let mut app = store::phone(&format!("/app/object/{id}"), &id);
        app.wait_for_within("Water", Duration::from_secs(20)).unwrap();
        app.wait(Duration::from_millis(500)).unwrap();
        app.long_press_at("Eggs", Point::new(px(20.0), px(10.0))).unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        app.wait_for("Select all").unwrap();
        // With one picked, a tap picks more, or takes one out.
        app.press("Feed").unwrap();
        app.press("Hens").unwrap();
        app.press("Hens").unwrap();
        app.press("Cut").unwrap();
        saved(&mut app, &store, &id, &["Hens", "Water"]);
        app.long_press_at("Hens", Point::new(px(20.0), px(10.0))).unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        app.wait_for("Select all").unwrap();
        app.press("Paste").unwrap();
        saved(&mut app, &store, &id, &["Hens", "Eggs", "Feed", "Water"]);
        app.long_press_at("Feed", Point::new(px(20.0), px(10.0))).unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        app.wait_for("Select all").unwrap();
        app.press("Duplicate").unwrap();
        saved(&mut app, &store, &id, &["Hens", "Eggs", "Feed", "Feed", "Water"]);
        // The rest a block's menu has is there too.
        app.wait(Duration::from_millis(500)).unwrap();
        app.press("text:More").unwrap();
        app.wait_for("label:Find an action").unwrap();
        app.type_text("label:Find an action", "bulleted").unwrap();
        app.press_keys(&["enter"]).unwrap();
        let bullets = || {
            let object = store.call(&format!("/api/objects/{id}"), None);
            object["blocks"].as_array().unwrap().iter().filter(|b| b["content"]["text"]["style"] == 6).count()
        };
        for _ in 0..80 {
            if bullets() == 1 {
                break;
            }
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(bullets(), 1);
        app.press("Done").unwrap();
        app.wait_for_gone("Select all", Duration::from_secs(5)).unwrap();
        app.long_press_at("Water", Point::new(px(20.0), px(10.0))).unwrap();
        app.wait(Duration::from_millis(300)).unwrap();
        app.wait_for("Select all").unwrap();
        app.press("Select all").unwrap();
        app.press("Delete").unwrap();
        saved(&mut app, &store, &id, &[]);
    }));
}
