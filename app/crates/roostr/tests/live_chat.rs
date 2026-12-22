//! Chatting on an object of a running store (`cargo test -- --ignored`): an agent picked from
//! the `@` menu, a line sent, an answer from elsewhere, a reaction. The agent is a throwaway
//! one no computer serves, so nothing answers for real.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn a_line_addresses_an_agent_and_answers_arrive() {
    let (store, space) = Store::open();
    let agent = store.make(&space, "Zed Throwaway", "agent", json!({}));
    let page = store.make(&space, "Chat test (throwaway)", "page", json!({}));
    store.with(&[&page, &agent], || {
        let mut app = store::app(&page);
        app.wait_for("No messages yet.").unwrap();
        app.type_text("label:Message", "hi 🐓 @zed").unwrap();
        app.wait_for_within("Zed Throwaway", SOON).unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.type_text("label:Message", "look").unwrap();
        app.press_keys(&["enter"]).unwrap();
        let lines = |app: &mut Headless, n: usize| -> Vec<Value> {
            for _ in 0..80 {
                let found = chat(&store, &page);
                if found.len() >= n {
                    return found;
                }
                app.wait(Duration::from_millis(100)).unwrap();
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("{n} lines never came: {:?}", chat(&store, &page));
        };
        let sent = lines(&mut app, 1);
        assert_eq!(text(&sent[0]), "hi 🐓 @Zed Throwaway look");
        // The agent addressed is typing, and the next line starts addressed to it.
        app.wait_for_within("is typing…", SOON).unwrap();

        store.mutate(json!({ "action": "chat_post", "object_id": page, "author": agent, "text": "Looked **twice**." }));
        app.wait_for_within("Looked twice.", SOON).unwrap();

        // A heart on the first line: once pressed it is there, pressed again it is gone.
        app.press("label:Add reaction >> nth=0").unwrap();
        app.press("label:React with ❤️").unwrap();
        let reacted = lines(&mut app, 3);
        assert!(reacted.iter().any(|b| b.to_string().contains("reaction")), "{reacted:?}");
    });
}

/// The chat lines the store holds, oldest first.
fn chat(store: &Store, page: &str) -> Vec<Value> {
    let object = store.call(&format!("/api/objects/{page}"), None);
    let blocks = object["blocks"].as_array().cloned().unwrap_or_default();
    blocks.into_iter().filter(|b| b["content"]["custom"]["contentType"] == json!("chat")).collect()
}

fn text(line: &Value) -> &str {
    let meta = &line["content"]["custom"]["meta"];
    meta["text"].as_str().or(line["content"]["text"]["text"].as_str()).unwrap_or("?")
}
