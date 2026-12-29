//! What sounds, on a running store (`cargo test -- --ignored`): each thing its own sound, an
//! answer once, and nothing once sounds are off.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::json;

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);
/// As `sound.rs` loads them.
const NAMES: [&str; 8] = ["done", "tick", "sent", "reply", "open", "close", "go", "failed"];

/// The sounds played so far.
fn heard(app: &Headless) -> Vec<&'static str> {
    let calls = app.audio_calls();
    let loaded: Vec<&str> = calls.iter().filter(|c| c.command == "load").map(|c| c.src.as_str()).collect();
    assert_eq!(loaded.len(), NAMES.len(), "{calls:?}");
    let name = |src: &str| NAMES[loaded.iter().position(|l| *l == src).unwrap()];
    calls.iter().filter(|c| c.command == "play").map(|c| name(&c.src)).collect()
}

#[test]
#[ignore = "needs a running store"]
fn what_is_done_sent_answered_and_opened_sounds_until_it_is_turned_off() {
    let (store, space) = Store::open();
    let agent = store.make(&space, "Sound agent (throwaway)", "agent", json!({}));
    let task = store.make(&space, "Sound test (throwaway)", "task", json!({}));
    let pin = store.make(&space, "Sound pin (throwaway)", "page", json!({ "pin_order": { "stringValue": "00001" } }));
    store.with(&[&task, &agent, &pin], || {
        let mut app = store::app(&task);
        app.wait_for_within("No messages yet.", SOON).unwrap();
        assert!(heard(&app).is_empty(), "opening a page is quiet: {:?}", heard(&app));

        app.press("label:Mark as done").unwrap();
        app.wait_for_within("label:Mark as not done", SOON).unwrap();
        assert_eq!(heard(&app), ["done"]);
        // Taking it back is quiet.
        app.press("label:Mark as not done").unwrap();
        app.wait_for_within("label:Mark as done", SOON).unwrap();
        assert_eq!(heard(&app), ["done"]);

        app.type_text("label:Message", "hello").unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.wait_for_gone("Sending…", SOON).unwrap();
        assert_eq!(heard(&app), ["done", "sent"]);
        store.mutate(json!({ "action": "chat_post", "object_id": task, "as_author": agent, "text": "An answer" }));
        app.wait_for_within("An answer", SOON).unwrap();
        app.wait(Duration::from_millis(500)).unwrap();
        assert_eq!(heard(&app), ["done", "sent", "reply"]);

        // From the sidebar, and once more on what is open already.
        for _ in 0..2 {
            app.press("id:sidebar >> Sound pin (throwaway) >> nth=0").unwrap();
            app.wait_for_gone("An answer", SOON).unwrap();
        }
        assert_eq!(heard(&app), ["done", "sent", "reply", "go"]);
        app.press("id:sidebar >> Sound test (throwaway) >> nth=0").unwrap();
        app.wait_for_within("An answer", SOON).unwrap();
        assert_eq!(heard(&app), ["done", "sent", "reply", "go", "go"]);

        // Back and forward, and once more forward, where there is nothing.
        app.press("label:Back").unwrap();
        app.wait_for_gone("An answer", SOON).unwrap();
        assert_eq!(heard(&app), ["done", "sent", "reply", "go", "go", "go"]);
        for _ in 0..2 {
            app.press("label:Forward").unwrap();
            app.wait_for_within("An answer", SOON).unwrap();
        }
        assert_eq!(heard(&app), ["done", "sent", "reply", "go", "go", "go", "go"]);

        // The page has a tab of its own now, and the first shows the space's home.
        app.press("label:More >> ⋯").unwrap();
        app.wait_for("Open in new tab").unwrap();
        app.press("text:Open in new tab").unwrap();
        app.wait_for_within("role:tab >> nth=1", SOON).unwrap();
        for _ in 0..2 {
            app.press("role:tab >> nth=0").unwrap();
            app.wait_for_gone("An answer", SOON).unwrap();
        }
        assert_eq!(heard(&app).iter().filter(|c| **c == "go").count(), 5, "{:?}", heard(&app));
        app.press("role:tab >> nth=1").unwrap();
        app.wait_for_within("An answer", SOON).unwrap();
        let before = heard(&app);

        app.press("label:Settings").unwrap();
        app.wait_for_within("id:settings", SOON).unwrap();
        app.press("id:settings >> text:Appearance").unwrap();
        assert_eq!(heard(&app), [&before[..], &["open"]].concat());
        app.press("label:Sounds off").unwrap();
        app.press("id:settings >> text:Done").unwrap();
        app.wait_for_gone("id:settings", SOON).unwrap();
        app.press("label:Mark as done").unwrap();
        app.wait_for_within("label:Mark as not done", SOON).unwrap();
        assert_eq!(heard(&app), [&before[..], &["open"]].concat());
    });
}
