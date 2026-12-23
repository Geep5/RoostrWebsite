//! The `/` menu of a page of a running store (`cargo test -- --ignored`): what it puts in is
//! what the store holds.

mod store;

use std::time::Duration;

use nsh_core::PasteEvent;
use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const PAGE: &str = "label:Page";

#[test]
#[ignore = "needs a running store"]
fn the_slash_menu_puts_blocks_in_the_page() {
    let (store, space) = Store::open();
    let id = store.make(&space, "Slash test (throwaway)", "page", json!({}));
    store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
        "block": { "id": "t1", "content": { "text": { "text": "First", "style": 0 } } } }));
    store.with(&[&id], || run(&store, &id));
}

/// Waits until the store's blocks of the page pass `is`.
fn until(app: &mut Headless, store: &Store, id: &str, what: &str, is: impl Fn(&[Value]) -> bool) {
    let mut blocks = Vec::new();
    for _ in 0..80 {
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        blocks = store.call(&format!("/api/objects/{id}"), None)["blocks"].as_array().unwrap().clone();
        if is(&blocks) {
            return;
        }
    }
    panic!("{what}: {blocks:#?}");
}

fn styled(blocks: &[Value], text: &str, style: u64) -> bool {
    let is = |t: &Value| t["text"] == text && t["style"].as_u64().unwrap_or(0) == style;
    blocks.iter().any(|b| is(&b["content"]["text"]))
}

fn custom(blocks: &[Value], kind: &str, key: &str, value: &str) -> bool {
    let is = |c: &Value| c["contentType"] == kind && c["meta"][key] == value;
    blocks.iter().any(|b| is(&b["content"]["custom"]))
}

fn run(store: &Store, id: &str) {
    let mut app = store::app(id);
    app.wait_for("First").unwrap();
    app.type_text(PAGE, "").unwrap();
    app.press_keys(&["mod+down"]).unwrap();

    // A line with words in it becomes a heading, its words kept.
    app.type_text(PAGE, " /head").unwrap();
    app.wait_for("Heading 2").unwrap();
    app.press_keys(&["down", "enter"]).unwrap();
    until(&mut app, store, id, "a heading", |b| styled(b, "First ", 2));

    // It opens after a bracket too, and what is chosen goes into the words.
    app.type_text(PAGE, "(/head").unwrap();
    app.wait_for("Heading 2").unwrap();
    app.press_keys(&["escape"]).unwrap();
    app.press_keys(&["backspace", "backspace", "backspace", "backspace", "backspace", "backspace"]).unwrap();

    // A date is no menu: Return is a new line.
    app.type_text(PAGE, "/zzz").unwrap();
    app.press_keys(&["enter"]).unwrap();
    app.type_text(PAGE, "/dots").unwrap();
    app.wait_for("Dots divider").unwrap();
    app.press_keys(&["enter"]).unwrap();
    until(&mut app, store, id, "a divider", |b| custom(b, "divider", "style", "dots"));

    // The caret went on under it.
    app.type_text(PAGE, "/table").unwrap();
    app.wait_for("Table").unwrap();
    app.press_keys(&["enter"]).unwrap();
    until(&mut app, store, id, "a table", |b| {
        b.iter().filter(|b| b["content"].get("tableRow").is_some()).count() == 3
    });
    app.type_text(PAGE, "Eggs").unwrap();
    until(&mut app, store, id, "a cell", |b| styled(b, "Eggs", 0));

    app.type_text(PAGE, "").unwrap();
    app.press_keys(&["mod+down"]).unwrap();
    app.type_text(PAGE, "/property").unwrap();
    app.wait_for("text:Property").unwrap();
    app.press_keys(&["enter"]).unwrap();
    app.type_text("label:Search", "Done").unwrap();
    app.press_keys(&["enter"]).unwrap();
    until(&mut app, store, id, "a property", |b| custom(b, "relation", "key", "done"));

    // One that isn't there yet is made: its name, then what it holds.
    let name = format!("Coop {}", std::process::id());
    let key = name.to_lowercase().replace(' ', "_");
    app.type_text(PAGE, "/property").unwrap();
    app.wait_for("text:Property").unwrap();
    app.press_keys(&["enter"]).unwrap();
    app.type_text("label:Search", &name).unwrap();
    app.press_keys(&["enter"]).unwrap();
    app.wait_for(&format!("{name} holds")).unwrap();
    app.press("text:Number").unwrap();
    until(&mut app, store, id, "a new property", |b| custom(b, "relation", "key", &key));
    let relations = store.call("/api/relations", None);
    let relations = relations.as_array().or(relations["relations"].as_array()).unwrap();
    let made = relations.iter().find(|r| r["key"] == key.as_str()).unwrap();
    assert_eq!(made["format"], "number");
    store.mutate(json!({ "action": "vanish", "object_ids": [made["id"]] }));

    // A link pasted on an empty line is a card; within words it is a link.
    let mut link = PasteEvent::default();
    link.text = "https://roostr.space/guide".to_owned();
    app.paste(PAGE, &link).unwrap();
    until(&mut app, store, id, "a bookmark", |b| custom(b, "bookmark", "url", "https://roostr.space/guide"));
    app.type_text(PAGE, "See ").unwrap();
    app.paste(PAGE, &link).unwrap();
    until(&mut app, store, id, "a link", |b| {
        b.iter().any(|b| b["content"]["text"]["marks"][0]["param"] == "https://roostr.space/guide")
    });

    // Words picked out: the bar over them makes them bold.
    app.press_keys(&["enter"]).unwrap();
    app.type_text(PAGE, "Loud").unwrap();
    app.press_keys(&["shift+left", "shift+left", "shift+left", "shift+left"]).unwrap();
    app.wait_for("label:Bold").unwrap();
    app.press("label:Bold").unwrap();
    until(&mut app, store, id, "bold", |b| {
        b.iter().any(|b| {
            let t = &b["content"]["text"];
            t["text"] == "Loud" && t["marks"][0]["type"].as_u64().unwrap_or(0) == 0 && t["marks"][0]["to"] == 4
        })
    });
}
