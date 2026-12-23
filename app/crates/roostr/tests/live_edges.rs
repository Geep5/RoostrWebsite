//! Edits that are easy to lose, in the app over a running store: a page left while it is saved,
//! lines taken under a shut toggle, files with no line of their own, long lines made objects,
//! and rows changed while their table is left.

mod store;

use std::panic::AssertUnwindSafe;
use std::time::Duration;

use nsh_core::{PasteEvent, PastedFile};
use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const PAGE: &str = "label:Page";
const FIND: &str = "label:Find an action";
const SOON: Duration = Duration::from_secs(20);

fn blocks(store: &Store, id: &str) -> Vec<Value> {
    store.call(&format!("/api/objects/{id}"), None)["blocks"].as_array().unwrap().clone()
}

fn says(b: &Value) -> &str {
    b["content"]["text"]["text"].as_str().unwrap_or("")
}

#[track_caller]
fn until(app: &mut Headless, what: &str, mut is: impl FnMut(&mut Headless) -> bool) {
    for _ in 0..100 {
        if is(app) {
            return;
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what} never happened; on screen: {:?}", app.screen().texts());
}

fn page(store: &Store, space: &Value, name: &str, lines: &[(&str, u32)]) -> String {
    let id = store.make(space, name, "page", json!({}));
    for (text, style) in lines {
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
            "block": { "id": text, "content": { "text": { "text": text, "style": style } } } }));
    }
    id
}

/// The caret at the end of the line `text`.
fn caret(app: &mut Headless, text: &str) {
    app.wait_for_within(text, SOON).unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    app.press(text).unwrap();
    app.press_keys(&["mod+right"]).unwrap();
}

fn picture() -> PasteEvent {
    let mut paste = PasteEvent::default();
    paste.files = vec![PastedFile::new("dot.png", "image/png", vec![1, 2, 3])];
    paste
}

#[test]
#[ignore = "needs a running store"]
fn nothing_is_lost_at_the_edges() {
    let (store, space) = Store::open();
    let left = page(&store, &space, "Left test (throwaway)", &[("Start", 0)]);
    let folded = page(&store, &space, "Folded test (throwaway)", &[("Shut", 10), ("Hidden", 0), ("After", 0), ("Last", 0)]);
    store.mutate(json!({ "action": "block_move", "object_id": folded, "block_id": "Hidden", "target_id": "Shut", "position": 5 }));
    let files = page(&store, &space, "Files test (throwaway)", &[("Words", 0)]);
    let long = "word ".repeat(40) + "end";
    let lines = page(&store, &space, "Long test (throwaway)", &[(&long, 0), ("Tail", 0)]);
    let rows: Vec<String> = (0..20).map(|n| store.make(&space, &format!("Edge row {n} (throwaway)"), "task", json!({}))).collect();
    let members: Vec<Value> = rows.iter().map(|id| json!({ "stringValue": id })).collect();
    let view = store.make(&space, "Edge rows (throwaway)", "collection", json!({ "collectionIds": { "valuesValue": { "items": members } } }));
    let mut all: Vec<&str> = vec![&left, &folded, &files, &lines, &view];
    all.extend(rows.iter().map(String::as_str));
    store.with(&all, AssertUnwindSafe(|| {
        leaving(&store, &left);
        toggles(&store, &folded);
        placing(&store, &files);
        naming(&store, &lines, &long);
        table(&store, &view, &rows);
    }));
}

/// A page left while many lines of it are being written: all of them are.
fn leaving(store: &Store, id: &str) {
    let mut app = store::app(id);
    caret(&mut app, "Start");
    let mut paste = PasteEvent::default();
    paste.text = (0..80).map(|n| format!("\nLine {n}")).collect();
    app.paste(PAGE, &paste).unwrap();
    let lines = || blocks(store, id).iter().filter(|b| says(b).starts_with("Line ")).count();
    // Until the first ones are there.
    for _ in 0..2000 {
        if lines() > 0 {
            break;
        }
        app.wait(Duration::from_millis(5)).unwrap();
    }
    app.press("label:Graph").unwrap();
    until(&mut app, "all lines saved", |_| lines() == 80);
}

fn toggles(store: &Store, id: &str) {
    let mut app = store::app(id);
    caret(&mut app, "After");
    assert!(!app.shows("Hidden"));
    app.press_keys(&["tab"]).unwrap();
    let under = || blocks(store, id).iter().find(|b| b["id"] == "Shut").unwrap()["childrenIds"].clone();
    until(&mut app, "under the toggle", |_| under() == json!(["Hidden", "After"]));
    assert!(app.shows("After") && app.shows("Hidden"), "the toggle opened");
    // Shut again, Backspace joins a line to one in it: that shows too.
    app.press("label:Show or hide").unwrap();
    app.wait_for_gone("Hidden", SOON).unwrap();
    app.press("Last").unwrap();
    app.press_keys(&["mod+left", "backspace"]).unwrap();
    app.wait_for_within("AfterLast", SOON).unwrap();
}

/// A file pasted where no line can take it goes under what is there.
fn placing(store: &Store, id: &str) {
    let mut app = store::app(id);
    caret(&mut app, "Words");
    let files = |store: &Store| blocks(store, id).iter().filter(|b| b["content"]["custom"]["contentType"] == "file").count();
    app.press_keys(&["mod+shift+left"]).unwrap();
    app.paste(PAGE, &picture()).unwrap();
    until(&mut app, "a file after the words", |_| files(store) == 1);
    assert!(blocks(store, id).iter().any(|b| says(b) == "Words"));

    app.type_text(PAGE, "").unwrap();
    app.press_keys(&["mod+down", "enter"]).unwrap();
    app.type_text(PAGE, "/table").unwrap();
    app.wait_for("Table").unwrap();
    app.press_keys(&["enter"]).unwrap();
    app.type_text(PAGE, "/ hens").unwrap();
    until(&mut app, "a cell's words", |_| blocks(store, id).iter().any(|b| says(b) == "/ hens"));
    app.paste(PAGE, &picture()).unwrap();
    until(&mut app, "a file under the table", |_| files(store) == 2);
}

/// A line too long for a name is in its object whole.
fn naming(store: &Store, id: &str, long: &str) {
    let mut app = store::app(id);
    app.wait_for_within("Tail", SOON).unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    app.right_click(long).unwrap();
    app.wait_for(FIND).unwrap();
    app.type_text(FIND, "project").unwrap();
    app.press_keys(&["enter"]).unwrap();
    let link = |store: &Store| {
        let all = blocks(store, id);
        all.iter().find_map(|b| b["content"]["custom"]["meta"]["target"].as_str().map(str::to_owned))
    };
    until(&mut app, "a link in its place", |_| link(store).is_some());
    let made = link(store).unwrap();
    let whole = blocks(store, &made).iter().any(|b| says(b) == long);
    store.mutate(json!({ "action": "vanish", "object_ids": [made] }));
    assert!(whole, "the words are in the object");
}

/// Rows on their way to the bin while the table is left: all of them go, and the app goes on.
fn table(store: &Store, id: &str, rows: &[String]) {
    let mut app = store::app(id);
    app.wait_for_within("20 objects", SOON).unwrap();
    app.press("label:Pick Edge row 0 (throwaway)").unwrap();
    app.hold_keys("shift", true).unwrap();
    app.press("label:Pick Edge row 9 (throwaway)").unwrap();
    app.hold_keys("shift", false).unwrap();
    app.wait_for("10 picked").unwrap();
    app.press("text:Change…").unwrap();
    until(&mut app, "the bin", |app| app.shows("Move to bin (10)"));
    app.press("text:Move to bin (10)").unwrap();
    app.press("label:Graph").unwrap();
    let gone = |id: &String| store.call(&format!("/api/objects/{id}"), None)["deleted"] == true;
    until(&mut app, "ten in the bin", |_| rows[..10].iter().all(gone));
    assert!(!rows[10..].iter().any(gone));
    app.wait(Duration::from_secs(1)).unwrap();
    app.press("label:Graph").unwrap();
}
