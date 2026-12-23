//! The window around a page, over a running store (`cargo test -- --ignored`): the columns
//! beside it folded, resized and hidden, the sidebar hidden, a link to join a space, and what
//! was opened lately. It writes nothing but throwaway objects.

mod store;

use std::time::Duration;

use nsh_core::geometry::{Point, px, size};
use nsh_testing::DragOptions;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

fn kept(id: &str) -> Value {
    let path = std::env::temp_dir().join(format!("roostr-test-{id}/ui-state.json"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
#[ignore = "needs a running store"]
fn columns_and_the_sidebar_fold_and_a_link_is_looked_at() {
    let (store, space) = Store::open();
    let page = store.make(&space, "Shell test (throwaway)", "page", json!({}));
    let talk = store.make(&space, "Talk test (throwaway)", "chat", json!({}));
    store.mutate(json!({ "action": "chat_post", "object_id": page, "text": "a word" }));
    store.with(&[&page, &talk], || {
        // An object that is a chat has its page for it, and no second one beside it.
        let mut app = store::app(&talk);
        app.wait_for("id:column-properties").unwrap();
        app.wait_for("label:Message").unwrap();
        app.wait_for_gone("id:column-chat", SOON).unwrap();
        assert!(!app.shows("label:Show chat"));
        drop(app);

        let mut app = store::app(&page);
        app.wait_for("id:column-chat").unwrap();
        app.wait_for("id:column-properties").unwrap();
        app.wait_for("label:/^Sync now/").unwrap();

        // One folded: the other offers it back.
        app.press("label:Hide chat").unwrap();
        app.wait_for_gone("id:column-chat", SOON).unwrap();
        app.wait_for("id:column-properties >> text:1").unwrap();
        app.press("id:column-properties >> label:Show chat").unwrap();
        app.wait_for("id:column-chat").unwrap();

        // What a sign does is said when the pointer rests on it.
        assert!(!app.shows("text:Attach files"));
        app.hover("label:Attach files").unwrap();
        app.wait_for_within("text:Attach files", SOON).unwrap();
        app.press("label:Finder").unwrap();
        app.wait_for("label:Hold to talk").unwrap();
        app.press("label:Finder").unwrap();
        app.wait_for_gone("label:Hold to talk", SOON).unwrap();

        // Dragged wider by its side, and kept.
        app.set_viewport(size(px(1800.0), px(900.0))).unwrap();
        app.wait(Duration::from_millis(200)).unwrap();
        let was = app.screen().layout("id:column-properties").unwrap().unwrap().bounds;
        let side = Point::new(px(-60.0), px(0.0));
        app.drag("id:column-properties >> label:Resize", side, DragOptions::default()).unwrap();
        let now = app.screen().layout("id:column-properties").unwrap().unwrap().bounds;
        assert!((now.size.width.0 - was.size.width.0 - 60.0).abs() < 2.0, "{was:?} -> {now:?}");
        assert_eq!(kept(&page)["pane-props-w"].as_f64().unwrap() as f32, now.size.width.0);

        // A window with no room for both keeps the one opened last, the other as a strip.
        app.set_viewport(size(px(1150.0), px(900.0))).unwrap();
        app.wait_for_gone("id:column-properties", SOON).unwrap();
        app.press("label:Show properties").unwrap();
        app.wait_for("id:column-properties").unwrap();
        app.wait_for_gone("id:column-chat", SOON).unwrap();
        app.set_viewport(size(px(1400.0), px(900.0))).unwrap();
        app.wait_for("id:column-chat").unwrap();

        app.press_keys(&["mod+shift+\\"]).unwrap();
        app.wait_for_gone("id:column-chat", SOON).unwrap();
        app.wait_for_gone("id:column-properties", SOON).unwrap();
        // The side of the page brings both back once the pointer rested on it.
        app.hover("label:Show chat and properties").unwrap();
        app.wait(Duration::from_millis(900)).unwrap();
        app.wait_for("id:column-chat").unwrap();

        app.press_keys(&["mod+\\"]).unwrap();
        app.wait_for_gone("label:Space settings", SOON).unwrap();
        assert_eq!(kept(&page)["nav-hidden"], json!("1"));
        app.press("label:Show sidebar").unwrap();
        app.wait_for("label:Space settings").unwrap();

        assert_eq!(kept(&page)["roostr-recent-opened"][0], json!(page));

        // Who a pasted link is from; nothing is sent.
        let link = "eyJ2IjoyLCJ0Ijoic3BhY2Utam9pbiIsInNwYWNlIjoic3AtMSIsIm5hbWUiOiJCYXJuIChub3QgcmVhbCkiLCJvd25lciI6Im5wdWIxbm90YXJlYWxwZXJzb25hdGFsbCIsInJlbGF5cyI6WyJ3c3M6Ly9yZWxheS5leGFtcGxlIl19";
        app.press_keys(&["mod+k"]).unwrap();
        app.type_text("label:Search this space", &format!("https://roostr.space/j#r2.{link}")).unwrap();
        app.press("Ask to join Barn (not real)").unwrap();
        app.wait_for("Barn (not real)").unwrap();
        app.wait_for("Asked over wss://relay.example").unwrap();
        app.wait_for("Ask to join").unwrap();
        app.press("Not now").unwrap();
        app.wait_for("Shell test (throwaway)").unwrap();
    });
}
