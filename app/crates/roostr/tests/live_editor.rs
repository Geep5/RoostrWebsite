//! Working on a page's blocks in the app over a running store: columns, links, the block menu,
//! copying, tables, spelling and more, each read back from the store.

mod store;

use std::panic::AssertUnwindSafe;
use std::time::Duration;

use nsh_core::PasteEvent;
use nsh_core::geometry::{Point, px};
use nsh_testing::{DragOptions, Headless};
use serde_json::{Value, json};

use crate::store::Store;

const PAGE: &str = "label:Page";
const FIND: &str = "label:Find an action";
/// The kind of the mark that names an object.
const MENTION: u32 = 8;

struct Page<'a> {
    app: Headless,
    store: &'a Store,
    id: String,
}

impl Page<'_> {
    fn blocks(&self) -> Vec<Value> {
        self.store.call(&format!("/api/objects/{}", self.id), None)["blocks"].as_array().unwrap().clone()
    }

    /// Waits until the store's page looks like `want`: its texts, with what is under each in
    /// brackets.
    fn saved(&mut self, want: &str) {
        let mut last = String::new();
        for _ in 0..80 {
            self.app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            last = drawn(&self.blocks());
            if last == want {
                return;
            }
        }
        assert_eq!(last, want);
    }

    fn saved_start(&mut self, want: &str) {
        for _ in 0..80 {
            self.app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            if drawn(&self.blocks()).starts_with(want) {
                return;
            }
        }
        panic!("{want}: {}", drawn(&self.blocks()));
    }

    fn has_not(&mut self, text: &str) {
        for _ in 0..80 {
            self.app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            if !self.blocks().iter().any(|b| says(b, text)) {
                return;
            }
        }
        panic!("{text} is still there: {}", drawn(&self.blocks()));
    }

    /// Waits until the store has a block that passes `is`.
    fn has(&mut self, what: &str, is: impl Fn(&Value) -> bool) {
        for _ in 0..80 {
            self.app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            if self.blocks().iter().any(&is) {
                return;
            }
        }
        panic!("{what}: {:#?}", self.blocks());
    }

    /// Lets what works on its own threads finish.
    fn while_working(&mut self) {
        for _ in 0..40 {
            self.app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Does an action of the menu of the block `text` is in.
    fn menu(&mut self, text: &str, action: &str) {
        self.app.right_click(text).unwrap();
        self.app.wait_for(FIND).unwrap();
        self.app.type_text(FIND, action).unwrap();
        self.app.press_keys(&["enter"]).unwrap();
        self.app.wait(Duration::from_millis(100)).unwrap();
    }

    /// Carries the block `text` is in by its handle.
    fn carry(&mut self, text: &str, x: f32, y: f32) {
        self.app.hover(text).unwrap();
        self.app.wait(Duration::from_millis(200)).unwrap();
        self.app.drag("label:Block", Point::new(px(x), px(y)), DragOptions::default()).unwrap();
    }

    /// The caret goes to the end of the page.
    fn end(&mut self) {
        self.app.type_text(PAGE, "").unwrap();
        self.app.press_keys(&["mod+down"]).unwrap();
    }
}

fn drawn(blocks: &[Value]) -> String {
    let kids = |b: &Value| b["childrenIds"].as_array().cloned().unwrap_or_default();
    let listed: Vec<Value> = blocks.iter().flat_map(kids).collect();
    fn draw(blocks: &[Value], ids: &[Value]) -> String {
        let one = |id: &Value| {
            let b = blocks.iter().find(|b| b["id"] == *id).unwrap();
            let content = &b["content"];
            let name = match content["layout"]["style"].as_u64() {
                Some(0) => "row".to_owned(),
                Some(1) => "column".to_owned(),
                Some(_) => "-".to_owned(),
                None if content["table"].is_object() => "table".to_owned(),
                None if content["tableRow"].is_object() => "tr".to_owned(),
                None if content["tableColumn"].is_object() => "td".to_owned(),
                None => match content["custom"]["contentType"].as_str() {
                    Some(kind) => format!("<{kind}>"),
                    None => content["text"]["text"].as_str().unwrap_or("?").to_owned(),
                },
            };
            let under = b["childrenIds"].as_array().filter(|c| !c.is_empty());
            match under {
                Some(under) => format!("{name}[{}]", draw(blocks, under)),
                None => name,
            }
        };
        ids.iter().map(one).collect::<Vec<_>>().join(", ")
    }
    let roots: Vec<Value> = blocks.iter().map(|b| b["id"].clone()).filter(|id| !listed.contains(id)).collect();
    draw(blocks, &roots)
}

fn style(b: &Value) -> u64 {
    b["content"]["text"]["style"].as_u64().unwrap_or(0)
}

fn says(b: &Value, text: &str) -> bool {
    b["content"]["text"]["text"] == text
}

#[test]
#[ignore = "needs a running store"]
fn the_blocks_of_a_page_are_worked_on() {
    let (store, space) = Store::open();
    let id = store.make(&space, "Editor test (throwaway)", "page", json!({}));
    let friend = store.make(&space, "Editor friend (throwaway)", "note", json!({}));
    for text in ["Alpha", "Beta", "Gamma", "Delta"] {
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
            "block": { "id": text, "content": { "text": { "text": text, "style": 0 } } } }));
    }
    store.with(&[&id, &friend], AssertUnwindSafe(|| {
        let mut page = Page { app: store::app(&id), store: &store, id: id.clone() };
        page.app.wait_for_within("Delta", Duration::from_secs(20)).unwrap();
        columns(&mut page);
        copying(&mut page);
        menus(&mut page);
        tables(&mut page);
        links(&mut page, &friend);
        title(&mut page);
        objects(&mut page);
        moving(&mut page);
        toggles(&mut page);
        dictionary(&mut page);
        presses(&mut page, &friend);
    }));
    boxes(&store, &space);
}

/// Boxes dragged from beside the text, and lines carried as copies or into another object.
fn boxes(store: &Store, space: &Value) {
    let id = store.make(space, "Box test (throwaway)", "page", json!({}));
    let other = store.make(space, "Box shelf (throwaway)", "note", json!({}));
    for text in ["Hens", "Eggs", "Feed", "Water"] {
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
            "block": { "id": text, "content": { "text": { "text": text, "style": 0 } } } }));
    }
    store.with(&[&id, &other], AssertUnwindSafe(|| {
        let mut page = Page { app: store::app(&id), store, id: id.clone() };
        page.app.wait_for_within("Water", Duration::from_secs(20)).unwrap();
        page.app.wait(Duration::from_millis(500)).unwrap();
        // Up from under the page, over the last two lines. The box shows while it is dragged.
        let up = |page: &mut Page, text: &str, by: f32| {
            page.app.hover(text).unwrap();
            page.app.wait(Duration::from_millis(200)).unwrap();
            let strip = page.app.screen().layout("label:Under the page").unwrap().unwrap().bounds;
            let line = page.app.screen().layout("label:Block").unwrap().unwrap().bounds;
            let from = strip.origin.y.0 + strip.size.height.0 / 2.0;
            let to = Point::new(px(by), px(line.origin.y.0 + line.size.height.0 / 2.0 - from));
            page.app.drag_and_hold("label:Under the page", to, DragOptions::default()).unwrap();
            page.app.wait(Duration::from_millis(100)).unwrap();
            assert!(page.app.screen().layout("label:Selection box").unwrap().is_some());
            page.app.drop_held().unwrap();
            page.app.wait(Duration::from_millis(100)).unwrap();
            assert!(page.app.screen().layout("label:Selection box").unwrap().is_none());
        };
        let picked = |page: &mut Page, want: &str| {
            page.app.press_keys(&["mod+c"]).unwrap();
            assert_eq!(page.app.screen().clipboard(), Some(want));
        };
        up(&mut page, "Feed", 40.0);
        picked(&mut page, "Feed\nWater");
        // With Option what it touches is let go, with Shift more is picked.
        page.app.hold_keys("alt", true).unwrap();
        up(&mut page, "Water", 40.0);
        page.app.hold_keys("alt", false).unwrap();
        picked(&mut page, "Feed");
        page.app.hold_keys("shift", true).unwrap();
        up(&mut page, "Water", 40.0);
        page.app.hold_keys("shift", false).unwrap();
        picked(&mut page, "Feed\nWater");
        // The keyboard goes on from there: a line more, and back.
        page.app.press_keys(&["shift+up"]).unwrap();
        picked(&mut page, "Eggs\nFeed\nWater");
        page.app.press_keys(&["shift+down", "escape"]).unwrap();
        // From inside a line: to its end, then the line, then the next.
        page.app.press("Eggs").unwrap();
        page.app.press_keys(&["home", "right", "shift+down"]).unwrap();
        picked(&mut page, "ggs");
        page.app.press_keys(&["shift+down"]).unwrap();
        picked(&mut page, "Eggs");
        page.app.press_keys(&["shift+down"]).unwrap();
        picked(&mut page, "Eggs\nFeed");
        page.app.press("Hens").unwrap();
        page.app.press_keys(&["mod+a"]).unwrap();
        picked(&mut page, "Hens");
        page.app.press_keys(&["mod+a"]).unwrap();
        picked(&mut page, "Hens\nEggs\nFeed\nWater");
        page.app.press_keys(&["escape"]).unwrap();
        // Carried with Option, a copy goes and it stays.
        page.app.hold_keys("alt", true).unwrap();
        page.carry("Hens", 20.0, 400.0);
        page.app.hold_keys("alt", false).unwrap();
        page.saved("Hens, Eggs, Feed, Water, Hens");
        page.app.press_keys(&["mod+z"]).unwrap();
        page.saved("Hens, Eggs, Feed, Water");
        // Onto the middle of a link: into that object, after what it has.
        store.mutate(json!({ "action": "block_add", "object_id": other, "target_id": "", "position": 0,
            "block": { "id": "had", "content": { "text": { "text": "Had", "style": 0 } } } }));
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
            "block": { "id": "link", "content": { "custom": { "contentType": "link", "meta": { "target": other } } } } }));
        let link = "role:link >> text:Box shelf (throwaway)";
        page.app.wait_for_within(link, Duration::from_secs(20)).unwrap();
        page.app.wait(Duration::from_millis(500)).unwrap();
        page.app.hold_keys("cmd", true).unwrap();
        page.app.press("Hens").unwrap();
        page.app.press("Feed").unwrap();
        page.app.hold_keys("cmd", false).unwrap();
        page.app.hover("Hens").unwrap();
        page.app.wait(Duration::from_millis(200)).unwrap();
        let middle = |page: &Page, what: &str| {
            let b = page.app.screen().layout(what).unwrap().unwrap().bounds;
            b.origin.y.0 + b.size.height.0 / 2.0
        };
        let down = middle(&page, link) - middle(&page, "label:Block");
        page.app.drag("label:Block", Point::new(px(80.0), px(down)), DragOptions::default()).unwrap();
        page.saved("Eggs, Water, <link>");
        let there = store.call(&format!("/api/objects/{other}"), None);
        assert_eq!(drawn(there["blocks"].as_array().unwrap()), "Had, Hens, Feed");
    }));
}

fn columns(page: &mut Page) {
    // Beta carried to the right side of Alpha: two columns.
    page.carry("Beta", 640.0, -25.0);
    page.saved("row[column[Alpha], column[Beta]], Gamma, Delta");
    // Typing in a column stays in it.
    page.app.press("Beta").unwrap();
    page.app.press_keys(&["mod+right"]).unwrap();
    page.app.type_text(PAGE, "!").unwrap();
    page.app.press_keys(&["enter"]).unwrap();
    page.app.type_text(PAGE, "Extra").unwrap();
    page.saved("row[column[Alpha], column[Beta!, Extra]], Gamma, Delta");
    // Carried out again, the last one leaves no empty column.
    page.carry("Alpha", 20.0, 400.0);
    page.saved("Beta!, Extra, Gamma, Delta, Alpha");
}

fn copying(page: &mut Page) {
    page.app.press("Extra").unwrap();
    page.app.press_keys(&["tab"]).unwrap();
    page.saved("Beta![Extra], Gamma, Delta, Alpha");
    // ⌘-click picks blocks; what is under one goes with it.
    page.app.hold_keys("cmd", true).unwrap();
    page.app.press("Beta!").unwrap();
    page.app.press("Gamma").unwrap();
    page.app.hold_keys("cmd", false).unwrap();
    page.app.press_keys(&["mod+c"]).unwrap();
    assert_eq!(page.app.screen().clipboard(), Some("Beta!\n  Extra\nGamma"));
    page.end();
    page.app.press_keys(&["enter"]).unwrap();
    let copied = page.app.screen().clipboard_item().unwrap().clone();
    let mut pasted = PasteEvent::default();
    pasted.text = copied.text;
    pasted.html = copied.html.unwrap();
    page.app.paste(PAGE, &pasted).unwrap();
    page.saved("Beta![Extra], Gamma, Delta, Alpha, Beta![Extra], Gamma");
    page.app.press_keys(&["mod+z"]).unwrap();
    page.saved("Beta![Extra], Gamma, Delta, Alpha");
}

fn menus(page: &mut Page) {
    page.menu("Gamma", "heading 1");
    page.has("a heading", |b| says(b, "Gamma") && style(b) == 1);
    page.menu("Gamma", "center");
    page.has("in the middle", |b| says(b, "Gamma") && b["align"] == 1);
    page.menu("Gamma", "strike");
    page.has("struck", |b| says(b, "Gamma") && b["content"]["text"]["marks"][0]["to"] == 5);
    page.menu("Gamma", "clear style");
    page.has("plain", |b| {
        says(b, "Gamma") && b["align"].as_u64().unwrap_or(0) == 0 && b["content"]["text"]["marks"].as_array().is_none_or(Vec::is_empty)
    });
    page.menu("Delta", "duplicate");
    page.saved("Beta![Extra], Gamma, Delta, Delta, Alpha");
    page.app.press_keys(&["mod+z"]).unwrap();
    page.saved("Beta![Extra], Gamma, Delta, Alpha");
    page.menu("Delta", "callout");
    page.has("a callout", |b| says(b, "Delta") && style(b) == 11);
    // A misspelled word: what it may be, and learning it.
    page.end();
    page.app.press_keys(&["enter"]).unwrap();
    page.app.type_text(PAGE, "chickn").unwrap();
    page.while_working();
    page.app.right_click("chickn").unwrap();
    page.app.wait_for("Add “chickn” to dictionary").unwrap();
    page.app.press("label:chicken").unwrap();
    page.saved("Beta![Extra], Gamma, Delta, Alpha, chicken");
}

fn tables(page: &mut Page) {
    page.app.press_keys(&["enter"]).unwrap();
    page.app.type_text(PAGE, "/table").unwrap();
    page.app.wait_for("Table").unwrap();
    page.app.press_keys(&["enter"]).unwrap();
    page.app.type_text(PAGE, "One").unwrap();
    page.app.press_keys(&["tab"]).unwrap();
    page.app.type_text(PAGE, "Two").unwrap();
    page.app.press_keys(&["mod+b"]).unwrap();
    page.app.type_text(PAGE, " bold").unwrap();
    page.has("bold in a cell", |b| says(b, "Two bold") && b["content"]["text"]["marks"][0]["from"] == 3);
    page.app.press_keys(&["shift+tab"]).unwrap();
    page.app.press("label:Add column").unwrap();
    let columns = |p: &Page| p.blocks().iter().filter(|b| b["content"]["tableColumn"].is_object()).count();
    page.while_working();
    let made = columns(page);
    page.menu("One", "delete column");
    page.app.wait(Duration::from_secs(1)).unwrap();
    for _ in 0..40 {
        page.app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        if columns(page) + 1 == made {
            return;
        }
    }
    panic!("{made} columns, then {}", columns(page));
}

fn links(page: &mut Page, friend: &str) {
    page.store.mutate(json!({ "action": "block_add", "object_id": page.id, "target_id": "", "position": 0,
        "block": { "id": "link", "content": { "custom": { "contentType": "link", "meta": { "target": friend } } } } }));
    let link = "role:link >> text:Editor friend (throwaway)";
    page.app.wait_for_within(link, Duration::from_secs(20)).unwrap();
    page.menu(link, "card");
    page.has("a card", |b| b["content"]["custom"]["meta"]["style"] == "card");
    let starts = |page: &Page| page.app.screen().layout(link).unwrap().unwrap().bounds.origin.x.0;
    let left = starts(page);
    page.menu(link, "center");
    page.has("in the middle", |b| b["content"]["custom"]["contentType"] == "link" && b["align"] == 1);
    page.app.wait(Duration::from_millis(300)).unwrap();
    assert!(starts(page) > left + 20.0, "{left} then {}", starts(page));
    // ⌘-click: a tab of its own, this page stays.
    let tabs = page.app.screen().count("Editor friend (throwaway)").unwrap();
    page.app.hold_keys("cmd", true).unwrap();
    page.app.press(link).unwrap();
    page.app.hold_keys("cmd", false).unwrap();
    page.app.wait(Duration::from_millis(500)).unwrap();
    assert_eq!(page.app.screen().count("Editor friend (throwaway)").unwrap(), tabs + 1);
    assert!(page.app.screen().shows("chicken"));
}

/// Return in the title goes into the page, on a line of its own.
fn title(page: &mut Page) {
    page.app.type_text("label:Name", "").unwrap();
    page.app.press_keys(&["enter"]).unwrap();
    page.app.type_text(PAGE, "First").unwrap();
    page.has("a first line", |b| says(b, "First"));
    assert!(drawn(&page.blocks()).starts_with("First, Beta!"));
}

fn objects(page: &mut Page) {
    // A block with one under it: the object has that, the page a link.
    page.menu("Beta!", "project");
    page.app.wait_for_within("role:link >> text:Beta!", Duration::from_secs(20)).unwrap();
    page.saved_start("First, <link>, Gamma");
    let link = page.blocks().iter().find(|b| b["content"]["custom"].is_object()).unwrap()["content"]["custom"]["meta"]["target"].clone();
    let made = page.store.call(&format!("/api/objects/{}", link.as_str().unwrap()), None);
    assert_eq!(made["fields"]["name"]["stringValue"], "Beta!");
    assert!(drawn(made["blocks"].as_array().unwrap()).ends_with("Extra"));
    // Words of a line: a mention of it.
    page.app.press("Gamma").unwrap();
    page.app.press_keys(&["end", "mod+shift+left"]).unwrap();
    page.app.wait_for("label:Turn into object").unwrap();
    page.app.press("label:Turn into object").unwrap();
    page.app.wait_for("label:Search").unwrap();
    page.app.type_text("label:Search", "project").unwrap();
    page.app.press_keys(&["enter"]).unwrap();
    page.has("a mention", |b| says(b, "Gamma") && b["content"]["text"]["marks"][0]["param"].as_str().is_some_and(|p| !p.is_empty()));
    let mention = page.blocks().iter().find(|b| says(b, "Gamma")).unwrap()["content"]["text"]["marks"][0]["param"].clone();
    page.store.mutate(json!({ "action": "vanish", "object_ids": [link, mention] }));
}

/// The menu's own Cut and Paste, for a mouse alone.
fn moving(page: &mut Page) {
    page.menu("Delta", "cut");
    page.has_not("Delta");
    page.menu("First", "paste");
    page.saved_start("First, Delta");
}

/// A toggle that is open and empty says what to do with it.
fn toggles(page: &mut Page) {
    page.menu("Delta", "toggle");
    page.app.press("label:Show or hide").unwrap();
    page.app.press("Empty toggle. Click or drop a block inside.").unwrap();
    page.app.wait_for("Type / for commands").unwrap();
    page.app.type_text(PAGE, "Inside").unwrap();
    page.saved_start("First, Delta[Inside]");
}

/// A link or a mention in the text opens; a box dragged from beside the text picks blocks.
fn presses(page: &mut Page, friend: &str) {
    let inside = Point::new(px(12.0), px(10.0));
    page.store.mutate(json!({ "action": "block_add", "object_id": page.id, "target_id": "", "position": 0, "block": { "id": "web",
        "content": { "text": { "text": "Website", "style": 0, "marks": [{ "from": 0, "to": 7, "type": 5, "param": "roostr.space/guide" }] } } } }));
    page.app.wait_for_within("Website", Duration::from_secs(20)).unwrap();
    page.app.wait(Duration::from_millis(300)).unwrap();
    page.app.press_at("Website", inside).unwrap();
    page.app.wait(Duration::from_millis(300)).unwrap();
    assert_eq!(page.app.screen().opened_urls(), ["https://roostr.space/guide"]);

    page.app.drag("label:Under the page", Point::new(px(0.0), px(-1200.0)), DragOptions::default()).unwrap();
    page.app.press_keys(&["mod+c"]).unwrap();
    let copied = page.app.screen().clipboard().unwrap().to_owned();
    assert!(copied.starts_with("First\n") && copied.ends_with("Website"), "{copied}");

    // A mention opens its object, here instead of this page.
    page.store.mutate(json!({ "action": "block_add", "object_id": page.id, "target_id": "", "position": 0, "block": { "id": "who",
        "content": { "text": { "text": "Somebody", "style": 0, "marks": [{ "from": 0, "to": 8, "type": MENTION, "param": friend }] } } } }));
    page.app.wait_for_within("Somebody", Duration::from_secs(20)).unwrap();
    page.app.wait(Duration::from_millis(300)).unwrap();
    page.app.press_at("Somebody", inside).unwrap();
    page.app.wait_for_gone("Somebody", Duration::from_secs(20)).unwrap();
    assert_eq!(page.app.screen().input_text("label:Name").unwrap(), Some("Editor friend (throwaway)"));
}

/// A word that is learned is no longer wrong.
fn dictionary(page: &mut Page) {
    page.store.mutate(json!({ "action": "block_add", "object_id": page.id, "target_id": "", "position": 0,
        "block": { "id": "odd", "content": { "text": { "text": "Zorblatt", "style": 0 } } } }));
    page.app.wait_for_within("Zorblatt", Duration::from_secs(20)).unwrap();
    page.while_working();
    page.app.right_click("Zorblatt").unwrap();
    page.app.wait_for("Add “Zorblatt” to dictionary").unwrap();
    page.app.press("Add “Zorblatt” to dictionary").unwrap();
    page.while_working();
    page.app.right_click("Zorblatt").unwrap();
    page.app.wait_for(FIND).unwrap();
    assert!(!page.app.shows("Add “Zorblatt” to dictionary"));
    page.app.press_keys(&["escape"]).unwrap();
    page.app.wait_for_gone(FIND, Duration::from_secs(5)).unwrap();
}
