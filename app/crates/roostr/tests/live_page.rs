//! Typing in a page of a running store (`cargo test -- --ignored`): makes a page, edits it in
//! the app and from outside, reads it back from the store, and removes it.

mod store;

use std::time::Duration;

use nsh_core::geometry::{Point, px};
use nsh_testing::{DragOptions, Headless};
use serde_json::{Value, json};

use crate::store::Store;

/// The page as lines: its kind, its text, a `*` when ticked, indented under its parent.
fn page(store: &Store, id: &str) -> Vec<String> {
    let object = store.call(&format!("/api/objects/{id}"), None);
    let blocks = object["blocks"].as_array().unwrap().clone();
    let kids = |b: &Value| b["childrenIds"].as_array().cloned().unwrap_or_default();
    let listed: Vec<Value> = blocks.iter().flat_map(kids).collect();
    fn draw(blocks: &[Value], b: &Value, depth: usize, out: &mut Vec<String>) {
        let text = &b["content"]["text"];
        let tick = if text["checked"] == json!(true) { "*" } else { "" };
        out.push(format!(
            "{}{}{tick} {}",
            "  ".repeat(depth),
            text["style"].as_u64().unwrap_or(0),
            text["text"].as_str().unwrap_or("?")
        ));
        for kid in b["childrenIds"].as_array().into_iter().flatten() {
            draw(blocks, blocks.iter().find(|x| x["id"] == *kid).unwrap(), depth + 1, out);
        }
    }
    let mut out = Vec::new();
    for b in blocks.iter().filter(|b| !listed.contains(&b["id"])) {
        draw(&blocks, b, 0, &mut out);
    }
    out
}

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn typing_is_saved_and_another_device_s_edit_shows() {
    let (store, space) = Store::open();
    let id = store.make(&space, "Typing test (throwaway)", "page", json!({}));
    for (block, text, style) in [("t1", "One", 0), ("t2", "Two", 6), ("t3", "Task", 8)] {
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
            "block": { "id": block, "content": { "text": { "text": text, "style": style } } } }));
    }
    store.with(&[&id], || edit(&store, &id));
}

fn edit(store: &Store, id: &str) {
    let mut app = store::app(id);
    app.wait_for("Two").unwrap();
    let saved = |app: &mut Headless, want: &[&str]| {
        let mut last = Vec::new();
        for _ in 0..80 {
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            last = page(store, id);
            if last == want {
                return;
            }
        }
        assert_eq!(last, want);
    };

    app.type_text("label:Page", "").unwrap();
    app.press_keys(&["mod+down"]).unwrap();
    app.type_text("label:Page", " done 🐓").unwrap();
    saved(&mut app, &["0 One", "6 Two", "8 Task done 🐓"]);

    // Two edits in one go: a new item, put under the one before.
    app.press_keys(&["enter"]).unwrap();
    app.type_text("label:Page", "Sub").unwrap();
    app.press_keys(&["tab"]).unwrap();
    saved(&mut app, &["0 One", "6 Two", "8 Task done 🐓", "  8 Sub"]);

    // Another device writes a line while this one has the page open.
    store.mutate(json!({ "action": "block_update", "object_id": id, "block_id": "t1",
        "content": { "text": { "text": "One, from the phone", "style": 0 } } }));
    app.wait_for_within("One, from the phone", SOON).unwrap();
    app.type_text("label:Page", " here").unwrap();
    saved(&mut app, &["0 One, from the phone", "6 Two", "8 Task done 🐓", "  8 Sub here"]);

    app.press_keys(&["mod+z"]).unwrap();
    saved(&mut app, &["0 One, from the phone", "6 Two", "8 Task done 🐓", "  8 Sub"]);

    // The handle at a line's side carries it.
    app.hover("Two").unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    app.drag("label:Block", Point::new(px(20.0), px(200.0)), DragOptions::default()).unwrap();
    saved(&mut app, &["0 One, from the phone", "8 Task done 🐓", "  8 Sub", "6 Two"]);
}
