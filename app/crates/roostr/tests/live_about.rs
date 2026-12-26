//! The line under a title, and the ⋯ menu's lists (`cargo test -- --ignored`): what links here
//! opens, the object goes into a collection and becomes another type. Its repeat outlives its
//! agent and can still be turned off.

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
fn what_links_here_and_what_the_menu_does() {
    let (store, space) = Store::open();
    let page = store.make(&space, "About test (throwaway)", "note", json!({}));
    let link = json!({ "valuesValue": { "items": [{ "linkValue": { "targetId": page, "relationKey": "links" } }] } });
    let from = store.make(&space, "Links to it (throwaway)", "page", json!({ "related": link }));
    let shelf = store.make(&space, "Shelf (throwaway)", "collection", json!({}));
    let object = |id: &str| -> Value { store.call(&format!("/api/objects/{id}"), None) };
    // It first runs next year, and nobody runs it: nothing here ever runs.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    store.mutate(json!({ "action": "repeat_set", "object_id": page, "now_ms": now, "tz_offset_min": 0,
        "rule": { "freq": "day", "interval": 1, "weekdays": [], "monthly": "date", "times": [540],
            "tz": "America/Los_Angeles", "anchor_ms": now + 370 * 86_400_000 } }));
    store.with(&[&page, &from, &shelf], || {
        let mut app = store::app(&page);
        app.wait_for_within("1 backlink", SOON).unwrap();
        app.wait_for("id:page >> text:Note").unwrap();
        app.wait_for("id:page >> text:Repeats").unwrap();

        // Without an agent the rule can still go.
        let line = app.screen().texts().into_iter().find(|t| t.starts_with("Every day at")).unwrap().to_owned();
        app.press(&format!("text:{line}")).unwrap();
        app.press("text:Turn off").unwrap();
        app.press("text:Stop repeating?").unwrap();
        until(&mut app, "the repeat is off", || object(&page)["fields"]["repeat"].is_null());

        app.press("id:page >> text:⋯").unwrap();
        app.press("text:Add to collection…").unwrap();
        app.type_text("label:Search", "Shelf (throwaway)").unwrap();
        app.press_keys(&["enter"]).unwrap();
        until(&mut app, "on the shelf", || object(&shelf)["fields"]["collectionIds"]["valuesValue"]["items"] == json!([{ "stringValue": page }]));

        app.press("id:page >> text:⋯").unwrap();
        app.press("text:Change type…").unwrap();
        app.type_text("label:Search", "Page").unwrap();
        app.press_keys(&["enter"]).unwrap();
        until(&mut app, "a page now", || object(&page)["typeKey"] == "page");

        // The list that was shut fades out first.
        app.wait(Duration::from_millis(300)).unwrap();
        // The shelf holds it too now.
        app.wait_for_within("2 backlinks", SOON).unwrap();
        app.press("text:2 backlinks").unwrap();
        app.wait_for("Linked from").unwrap();
        app.type_text("label:Search", "Links to it").unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.wait_for_within("About test (throwaway)", SOON).unwrap();
        app.wait_for_gone("2 backlinks", SOON).unwrap();
    });
    a_space_s_menu_only_opens_and_copies_it();
}

fn a_space_s_menu_only_opens_and_copies_it() {
    let (_, space) = Store::open();
    let id = space.as_str().unwrap();
    let mut app = store::app(id);
    app.wait_for_within("New things are", SOON).unwrap();
    app.press("id:page >> text:⋯").unwrap();
    app.wait_for("Copy ID").unwrap();
    for never in ["Move to bin", "Delete property…", "Change type…", "Duplicate", "Pin to space"] {
        assert!(!app.screen().shows(never), "{never}");
    }
    app.press("text:Copy ID").unwrap();
    assert_eq!(app.screen().clipboard(), Some(id));
}
