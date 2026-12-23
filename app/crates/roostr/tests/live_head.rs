//! What is over a page: its name, its icon, a task's tick, notes, and an object that arrives
//! late (`cargo test -- --ignored`).

mod store;

use std::panic::AssertUnwindSafe;
use std::time::Duration;

use nsh_core::PasteEvent;
use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(60);

fn object(store: &Store, id: &str) -> Value {
    store.call(&format!("/api/objects/{id}"), None)
}

/// Waits until `field` of the stored object is as `want` says.
fn until(app: &mut Headless, store: &Store, id: &str, what: &str, want: impl Fn(&Value) -> bool) {
    for _ in 0..80 {
        if want(&object(store, id)) {
            return;
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what}: {}", object(store, id));
}

fn field<'a>(o: &'a Value, key: &str) -> &'a str {
    o["fields"][key]["stringValue"].as_str().unwrap_or_default()
}

#[test]
#[ignore = "needs a running store"]
fn names_icons_ticks_notes_and_late_arrivals() {
    let (store, space) = Store::open();
    let page = store.make(&space, "Head test (throwaway)", "page", json!({}));
    let task = store.make(&space, "Tick test (throwaway)", "task", json!({}));
    let tool = store.make(&space, "Fixed test (throwaway)", "page", json!({ "tool_builtin": { "boolValue": true } }));
    let template = store.make(&space, "Template test (throwaway)", "template", json!({}));
    let late = format!("late-{}", std::process::id());
    let picture = std::env::temp_dir().join(format!("roostr-icon-{}.svg", std::process::id()));
    std::fs::write(&picture, "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><rect width='8' height='8' fill='red'/></svg>").unwrap();
    store.with(&[&page, &task, &tool, &template, &late], AssertUnwindSafe(|| {
        name(&store, &page);
        icon(&store, &page, &picture);
        // A space's is changed the same way.
        icon(&store, space.as_str().unwrap(), &picture);

        let mut app = store::app(&task);
        app.wait_for_within("label:Mark as done", SOON).unwrap();
        // Its tab has the tick too.
        app.wait_for("☐").unwrap();
        app.press("label:Mark as done").unwrap();
        until(&mut app, &store, &task, "never done", |o| o["fields"]["done"]["boolValue"] == true);
        app.wait_for_within("☑", SOON).unwrap();
        app.wait_for_within("label:Mark as not done", SOON).unwrap();
        drop(app);

        let mut app = store::app(&tool);
        app.wait_for_within("A built-in tool of an older Roostr, which runs it from its own code: it can't be changed here. A computer with a newer Roostr makes it one you can change.", SOON).unwrap();
        assert_eq!(app.screen().count("label:Name").unwrap(), 0, "a built-in tool's name is fixed");
        assert_eq!(app.screen().count("label:Change icon").unwrap(), 0);
        let _ = app.type_text("label:Page", "changed");
        app.wait(Duration::from_secs(1)).unwrap();
        assert!(!object(&store, &tool)["blocks"].to_string().contains("changed"), "it is read-only");
        drop(app);

        let mut app = store::app(&template);
        app.wait_for_within("A template. New ones start with what is written here, and with its properties where they have none of their own.", SOON).unwrap();
        drop(app);

        let mut app = store::app(&late);
        app.wait_for_within("It isn't on this device yet, and opens as soon as it arrives.", SOON).unwrap();
        store.mutate(json!({ "action": "create", "id": late, "name": "Late test (throwaway)", "type_key": "page",
            "fields": { "channel": { "stringValue": space } } }));
        app.wait_for_within("label:Name", SOON).unwrap();
        assert_eq!(app.screen().input_text("label:Name").unwrap(), Some("Late test (throwaway)"));
    }));
    let _ = std::fs::remove_file(picture);
}

fn name(store: &Store, id: &str) {
    let mut app = store::app(id);
    app.wait_for_within("label:Name", SOON).unwrap();
    app.wait_for_within("label:Page", SOON).unwrap();
    let tall = |app: &Headless| app.screen().layout("label:Name").unwrap().unwrap().bounds.size.height.0;
    let one = tall(&app);
    app.clear("label:Name").unwrap();
    app.type_text("label:Name", "").unwrap();
    let mut pasted = PasteEvent::default();
    pasted.text = "A long name\nin two lines, ".to_owned() + &"on and on ".repeat(12);
    app.paste("label:Name", &pasted).unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    assert!(tall(&app) > one * 1.5, "a long name wraps: {} was {one}", tall(&app));
    app.press_keys(&["enter"]).unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    // Return went on into the page: another one starts its second line.
    app.press_keys(&["enter"]).unwrap();
    until(&mut app, store, id, "Return never reached the page", |o| o["blocks"].as_array().is_some_and(|b| !b.is_empty()));
    let name = object(store, id)["fields"]["name"]["stringValue"].as_str().unwrap().to_owned();
    assert!(name.starts_with("A long name in two lines, on and on") && !name.contains('\n'), "{name}");
}

fn icon(store: &Store, id: &str, picture: &std::path::Path) {
    let mut app = store::app(id);
    let open = |app: &mut Headless| {
        app.wait_for_within("label:Change icon", SOON).unwrap();
        app.press("label:Change icon").unwrap();
        app.wait_for("Random").unwrap();
    };
    open(&mut app);
    // A word only Roostr knows it by.
    app.type_text("label:Search emoji", "boba").unwrap();
    app.wait_for("🧋").unwrap();
    app.press("🧋").unwrap();
    until(&mut app, store, id, "an emoji", |o| field(o, "iconEmoji") == "🧋");
    open(&mut app);
    app.type_text("label:Search emoji", "🦀").unwrap();
    until(&mut app, store, id, "a pasted emoji", |o| field(o, "iconEmoji") == "🦀");
    app.on_pick_paths(vec![picture.to_owned()]).unwrap();
    open(&mut app);
    app.press("Choose a picture").unwrap();
    until(&mut app, store, id, "a picture", |o| {
        field(o, "iconImage").starts_with("data:image/svg+xml;base64,") && field(o, "iconEmoji").is_empty()
    });
    open(&mut app);
    app.press("Remove").unwrap();
    until(&mut app, store, id, "no icon", |o| field(o, "iconImage").is_empty() && field(o, "iconEmoji").is_empty());
}
