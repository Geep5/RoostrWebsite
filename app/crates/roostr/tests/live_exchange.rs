//! An exchange between two throwaway objects of a running store (`cargo test -- --ignored`):
//! a private answer to it, an answer to everyone, and what became of them. No agent is in it.

mod store;

use std::time::Duration;

use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn an_exchange_is_answered_privately_and_to_all() {
    let (store, space) = Store::open();
    let desk = store.make(&space, "Desk throwaway", "page", json!({}));
    let home = store.make(&space, "Home throwaway", "page", json!({}));
    // An object that is a chat shows its chat for a page.
    let talk = store.make(&space, "Talk throwaway", "chat", json!({}));
    store.with(&[&desk, &home, &talk], || {
        let end = |id: &str| json!({ "objectId": id, "agentId": "" });
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        store.mutate(json!({ "action": "message_send", "object_id": desk, "message": {
            "id": format!("ask-{desk}"), "exchangeId": format!("plan-{desk}"), "sender": end(&desk),
            "recipients": [end(&home)], "text": "Shall we?", "replyTo": "", "sentAt": now,
            "title": "Plan", "requestReply": false } }));
        store.mutate(json!({ "action": "message_deliver", "sender_object_id": desk,
            "message_id": format!("ask-{desk}"), "recipient_object_id": home }));

        let mut app = store::app(&home);
        app.wait_for_within("Shall we?", SOON).unwrap();
        app.wait_for("↔ 1 exchange with other objects").unwrap();
        app.press("label:Add reaction").unwrap();
        app.press("text:Reply privately").unwrap();
        app.wait_for("Only Desk throwaway ▾").unwrap();
        app.press("label:Ask agents to answer").unwrap();
        app.type_text("label:Message", "Just us").unwrap();
        app.press_keys(&["enter"]).unwrap();
        // It is an exchange of its own, which shows now.
        app.wait_for_within("Private: Plan", SOON).unwrap();
        app.wait_for_within("Just us", SOON).unwrap();
        let sent = message(&store, &home, "Just us");
        assert_ne!(sent["message"]["exchangeId"], json!(format!("plan-{desk}")));
        assert_eq!(sent["message"]["recipients"], json!([end(&desk)]));
        assert_eq!(sent["message"]["requestReply"], json!(false));

        app.press("label:Back to the chat").unwrap();
        app.press("text:↔ 2 exchanges with other objects").unwrap();
        app.press("text:Plan").unwrap();
        app.wait_for("Everyone (1) ▾").unwrap();
        app.type_text("label:Message", "All of us").unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.wait_for_within("All of us", SOON).unwrap();
        // The store says it couldn't be delivered, as a computer's harness would.
        let id = message(&store, &home, "All of us")["message"]["id"].clone();
        store.mutate(json!({ "action": "message_delivery_error", "object_id": home, "message_id": id,
            "recipient_object_id": desk, "error": "asleep" }));
        app.wait_for_within("Not delivered to Desk throwaway · asleep", SOON).unwrap();
        app.wait_for("Retry").unwrap();
        let sent = message(&store, &home, "All of us");
        assert_eq!(sent["message"]["exchangeId"], json!(format!("plan-{desk}")));
        drop(app);

        let mut app = store::app(&talk);
        app.wait_for_within("No messages yet.", SOON).unwrap();
        assert_eq!(app.screen().count("label:Message").unwrap(), 1, "its chat is not at its side too");
        assert!(!app.shows("Write something, or / for more…"));
        drop(app);

        // An iPhone goes straight to it; nothing hovers there, so a message's button shows.
        let mut app = store::phone(&format!("/app/object/{talk}"), &talk);
        app.wait_for_within("0 messages", SOON).unwrap();
        app.wait_for("No messages yet.").unwrap();
        store.mutate(json!({ "action": "chat_post", "object_id": talk, "text": "Hold to select" }));
        app.wait_for_within("Hold to select", SOON).unwrap();
        app.wait_for("1 message").unwrap();
        assert!(app.screen().in_selectable_view("Hold to select").unwrap());
        app.press("label:More").unwrap();
        app.press("text:Reply").unwrap();
        app.wait_for("label:Don't reply").unwrap();
        drop(app);

        let gone = "00000000-0000-4000-8000-000000000000";
        let mut app = store::open(&format!("/app/chat/{gone}"), gone);
        app.wait_for_within("Refresh", SOON).unwrap();
    });
}

/// The message `text` as `object` keeps it.
fn message(store: &Store, object: &str, text: &str) -> Value {
    for _ in 0..100 {
        let kept = store.call(&format!("/api/objects/{object}"), None);
        let found = kept["mailbox"].as_array().and_then(|m| m.iter().find(|e| e["message"]["text"] == json!(text)));
        if let Some(found) = found {
            return found.clone();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("{text:?} was never sent");
}
