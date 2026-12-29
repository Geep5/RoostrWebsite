//! Objects that tag the person, on a running store (`cargo test -- --ignored`): the number on
//! their space, what a press on it opens, and when it goes. An agent's computer tags them; here
//! the test writes what it would.

mod store;

use std::time::Duration;

use nsh_core::platform::Lifecycle;
use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);
/// Longer than the app takes to read a change of the store.
const WHILE: Duration = Duration::from_secs(3);
const SOMEONE: &str = "5eed00c0ffee0042";
const THERE: &str = "Tagged space (throwaway)";

struct Tags<'a> {
    store: &'a Store,
    me: String,
}

impl Tags<'_> {
    /// Tags the person on `object`, and someone else too with `other`.
    fn tag(&self, object: &str, at: i64, other: bool) {
        let mut entries = json!({ &self.me: { "intValue": at } });
        if other {
            entries[SOMEONE] = json!({ "intValue": 5 });
        }
        let value = json!({ "mapValue": { "entries": entries } });
        self.store.mutate(json!({ "action": "set_field", "object_id": object, "key": "tagged_people", "value": value }));
    }

    fn field(&self, object: &str) -> Value {
        self.store.call(&format!("/api/objects/{object}"), None)["fields"]["tagged_people"].clone()
    }

    /// Waits until the store has `wanted` on `object`.
    fn becomes(&self, app: &mut Headless, object: &str, wanted: &Value) {
        for _ in 0..100 {
            if self.field(object) == *wanted {
                return;
            }
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{wanted} never came: {}", self.field(object));
    }
}

/// Lets the app hear of what changed, and see to it.
fn a_while(app: &mut Headless) {
    let until = std::time::Instant::now() + WHILE;
    while std::time::Instant::now() < until {
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How often an answer sounded; `sound.rs` loads it fourth.
fn answers(app: &Headless) -> usize {
    let calls = app.audio_calls();
    let reply = calls.iter().filter(|c| c.command == "load").nth(3).expect("the sounds are loaded").src.clone();
    calls.iter().filter(|c| c.command == "play" && c.src == reply).count()
}

fn lifecycle(app: &mut Headless, to: Lifecycle) {
    app.set_environment("the window's focus", |e| e.lifecycle = to).unwrap();
}

#[test]
#[ignore = "needs a running store"]
fn a_tag_counts_on_its_space_until_the_chat_was_seen() {
    let (store, home) = Store::open();
    let me = store.call("/api/settings", None)["authorId"].as_str().unwrap().to_owned();
    let made = store.mutate(json!({ "action": "channel_create", "name": THERE, "icon": "🏷" }));
    let there = json!(made["id"].as_str().unwrap());
    let here = store.make(&home, "Untagged (throwaway)", "page", json!({}));
    let older = store.make(&there, "Older tag (throwaway)", "page", json!({}));
    let newer = store.make(&there, "Newer tag (throwaway)", "page", json!({}));
    let binned = store.make(&there, "Binned tag (throwaway)", "page", json!({}));
    let ids = [here.as_str(), &older, &newer, &binned, there.as_str().unwrap()];
    store.with(&ids, || {
        for id in [&older, &newer] {
            store.mutate(json!({ "action": "chat_post", "object_id": id, "text": format!("Line on {id}") }));
        }
        let tags = Tags { store: &store, me };
        tags.tag(&older, 1_000, false);
        tags.tag(&newer, 2_000, true);
        tags.tag(&binned, 3_000, false);
        store.mutate(json!({ "action": "delete", "object_id": binned }));
        on_a_desktop(&tags, &here, &older, &newer);
        on_a_phone(&tags, &here, &older, &newer);
    });
}

fn on_a_desktop(tags: &Tags, here: &str, older: &str, newer: &str) {
    let mut app = store::app(here);
    app.wait_for_within("No messages yet.", SOON).unwrap();
    // On the right space only, the binned object left out.
    let tile = format!("label:{THERE}");
    app.wait_for_within(&format!("{tile} >> label:2 tags"), SOON).unwrap();
    assert_eq!(app.screen().count("label:2 tags").unwrap(), 1);
    assert_eq!(app.screen().count("label:1 tag").unwrap(), 0);
    app.hover(&tile).unwrap();
    app.wait_for_within(&format!("{THERE} · 2 tags"), SOON).unwrap();
    assert_eq!(answers(&app), 0, "what was there at the start is quiet");

    // A press opens the newest with its chat, folded until then; someone else's tag stays.
    app.press("label:Hide chat").unwrap();
    app.wait_for_gone("label:Message", SOON).unwrap();
    app.press("label:2 tags").unwrap();
    app.wait_for_within(&format!("Line on {newer}"), SOON).unwrap();
    app.wait_for_within("label:Message", SOON).unwrap();
    app.wait_for_within("label:1 tag", SOON).unwrap();
    tags.becomes(&mut app, newer, &json!({ "mapValue": { "entries": { SOMEONE: { "intValue": 5 } } } }));
    // The other's lines in the sidebar are marked, on top and where it is, this one's no more.
    app.wait_for_within("Waiting for you", SOON).unwrap();
    assert_eq!(app.screen().count("id:sidebar >> label:Tags you").unwrap(), 2);

    // The last one: the whole field goes.
    app.press("label:1 tag").unwrap();
    app.wait_for_within(&format!("Line on {older}"), SOON).unwrap();
    app.wait_for_gone("label:1 tag", SOON).unwrap();
    tags.becomes(&mut app, older, &Value::Null);
    assert_eq!(app.screen().count("label:Tags you").unwrap(), 0);

    // One that comes while the chat is open waits until the person does something.
    a_while(&mut app);
    assert_eq!(answers(&app), 0);
    tags.tag(older, 4_000, false);
    app.wait_for_within("label:1 tag", SOON).unwrap();
    a_while(&mut app);
    assert_eq!(app.screen().count("label:1 tag").unwrap(), 1, "nobody was there to see it");
    assert_eq!(answers(&app), 1);
    app.press("label:Hide properties").unwrap();
    app.wait_for_gone("label:1 tag", SOON).unwrap();
    tags.becomes(&mut app, older, &Value::Null);

    // Typing does as well, with nothing focused and in a field.
    tags.tag(older, 5_000, false);
    app.wait_for_within("label:1 tag", SOON).unwrap();
    app.press_char("a").unwrap();
    app.wait_for_gone("label:1 tag", SOON).unwrap();
    tags.becomes(&mut app, older, &Value::Null);
    tags.tag(older, 5_500, false);
    app.wait_for_within("label:1 tag", SOON).unwrap();
    app.type_text("label:Message", "a").unwrap();
    app.wait_for_gone("label:1 tag", SOON).unwrap();
    tags.becomes(&mut app, older, &Value::Null);

    // So does coming back to the window.
    lifecycle(&mut app, Lifecycle::Inactive);
    tags.tag(older, 6_000, false);
    app.wait_for_within("label:1 tag", SOON).unwrap();
    a_while(&mut app);
    assert_eq!(app.screen().count("label:1 tag").unwrap(), 1, "the window is behind another");
    lifecycle(&mut app, Lifecycle::Active);
    app.wait_for_gone("label:1 tag", SOON).unwrap();
    tags.becomes(&mut app, older, &Value::Null);

    // A folded chat shows nobody anything.
    app.press("label:Hide chat").unwrap();
    app.wait_for_gone("label:Message", SOON).unwrap();
    tags.tag(older, 7_000, false);
    app.wait_for_within("label:1 tag", SOON).unwrap();
    app.press("label:Search >> nth=0").unwrap();
    app.press_keys(&["escape"]).unwrap();
    a_while(&mut app);
    assert_eq!(app.screen().count("label:1 tag").unwrap(), 1, "the chat was folded");
    assert_ne!(tags.field(older), Value::Null);
}

fn on_a_phone(tags: &Tags, here: &str, older: &str, newer: &str) {
    let mut app = store::phone("/app", here);
    let card = format!("label:{THERE}");
    app.wait_for_within(&format!("{card} >> label:1 tag"), SOON).unwrap();
    app.press("label:1 tag").unwrap();
    app.wait_for_within(&format!("Line on {older}"), SOON).unwrap();
    app.wait_for_within("label:Message", SOON).unwrap();
    tags.becomes(&mut app, older, &Value::Null);

    // Back among the spaces. The rest of the card opens the space, and nothing there is read.
    app.back().unwrap();
    app.back().unwrap();
    app.back().unwrap();
    app.wait_for_gone(&format!("Line on {older}"), SOON).unwrap();
    tags.tag(newer, 8_000, false);
    app.wait_for_within(&format!("{card} >> label:1 tag"), SOON).unwrap();
    app.press(&card).unwrap();
    app.wait_for_within("label:New object", SOON).unwrap();
    app.wait_for_within("label:Tags you >> nth=0", SOON).unwrap();
    a_while(&mut app);
    assert_ne!(tags.field(newer), Value::Null);
}
