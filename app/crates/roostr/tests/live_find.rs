//! Finding text in a page over a running store (`cargo test -- --ignored`): in its name, its
//! body, a closed toggle, a page's table and its properties; and in a collection's rows.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

fn add(store: &Store, id: &str, under: &str, block: Value) {
    let position = if under.is_empty() { 0 } else { 5 };
    store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": under, "position": position, "block": block }));
}

fn line(id: &str, text: &str, style: u32) -> Value {
    json!({ "id": id, "content": { "text": { "text": text, "style": style } } })
}

/// Waits for the bar to say `count`.
fn counts(app: &mut Headless, count: &str) {
    app.wait_for_within(&format!("id:find >> text:{count}"), SOON).unwrap_or_else(|why| {
        panic!("{count}: {why}\n{:?}", app.screen().texts().iter().filter(|t| t.contains(" of ") || t.contains("No res")).collect::<Vec<_>>())
    });
}

#[test]
#[ignore = "needs a running store"]
fn text_is_found_across_a_page_and_in_a_table() {
    let (store, space) = Store::open();
    let page = store.make(&space, "Quokka plan (throwaway)", "page", json!({ "quote": { "stringValue": "" } }));
    add(&store, &page, "", line("f1", "Feed the QUOKKA, then the other quokka", 0));
    add(&store, &page, "", line("f2", "Closed", 10));
    add(&store, &page, "f2", line("f3", "A hidden quokka", 0));
    let row = store.make(&space, "Quokka row (throwaway)", "task", json!({}));
    let other = store.make(&space, "Wombat row (throwaway)", "task", json!({}));
    let members = json!({ "valuesValue": { "items": [{ "stringValue": other }, { "stringValue": row }] } });
    let view = store.make(&space, "Find in table (throwaway)", "collection", json!({ "collectionIds": members }));
    store.with(&[&page, &row, &other, &view], || {
        let mut app = store::app(&page);
        app.wait_for("Closed").unwrap();
        assert!(!app.shows("A hidden quokka"), "the toggle starts closed");
        app.press_keys(&["mod+f"]).unwrap();
        app.type_text("id:find >> label:Find in page", "quokka").unwrap();
        // The name, the line's two, and the one in the closed toggle.
        counts(&mut app, "1 of 4");
        app.press_keys(&["enter"]).unwrap();
        counts(&mut app, "2 of 4");
        app.press_keys(&["shift+enter"]).unwrap();
        app.press_keys(&["shift+enter"]).unwrap();
        // Back past the first: the last, whose toggle opens.
        counts(&mut app, "4 of 4");
        app.wait_for("A hidden quokka").unwrap();
        // The matches follow an edit from elsewhere.
        store.mutate(json!({ "action": "block_update", "object_id": page, "block_id": "f1",
            "content": { "text": { "text": "Feed the quokka", "style": 0 } } }));
        counts(&mut app, "3 of 3");
        app.press_keys(&["escape"]).unwrap();
        app.wait_for_gone("id:find", SOON).unwrap();

        // Asked for again it keeps what was typed, and it is gone on another page.
        app.press_keys(&["mod+f"]).unwrap();
        counts(&mut app, "1 of 3");
        app.press_keys(&["mod+k"]).unwrap();
        app.type_text("label:Search this space", "Find in table (throwaway)").unwrap();
        app.wait_for_within("text:/Find in table \\(throwaway\\)/ >> nth=1", SOON).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        app.wait(Duration::from_millis(600)).unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.wait_for_within("2 objects", SOON).unwrap();
        assert!(!app.shows("id:find"));
        app.press_keys(&["mod+f"]).unwrap();
        counts(&mut app, "1 of 1");
        app.clear("id:find >> label:Find in page").unwrap();
        app.type_text("id:find >> label:Find in page", "platypus").unwrap();
        counts(&mut app, "No results");
    });
}
