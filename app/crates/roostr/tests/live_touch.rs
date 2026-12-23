//! What fingers need over a running store (`cargo test -- --ignored`): nothing hidden until a
//! pointer hovers, all of it on the smallest phone, and a page with room on an iPad held upright.

mod store;

use std::panic::AssertUnwindSafe;
use std::time::Duration;

use nsh_core::geometry::{Point, px, size};
use nsh_testing::{DragOptions, Headless};
use serde_json::json;

use crate::store::Store;

const SOON: Duration = Duration::from_secs(90);
const SMALL: f32 = 320.0;

#[test]
#[ignore = "needs a running store"]
fn fingers_reach_everything() {
    let (store, space) = Store::open();
    let id = store.make(&space, "Touch test (throwaway)", "task", json!({}));
    let friend = store.make(&space, "Touch friend (throwaway)", "page", json!({}));
    let linked = json!({ "valuesValue": { "items": [{ "linkValue": { "targetId": friend, "relationKey": "agent" } }] } });
    store.mutate(json!({ "action": "set_field", "object_id": id, "key": "agent", "value": linked }));
    store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0,
        "block": { "id": "line", "content": { "text": { "text": "A line to hold", "style": 0 } } } }));
    store.with(&[&id, &friend], AssertUnwindSafe(|| run(&id)));
}

/// No words go past the edge of the smallest phone.
fn fits(app: &mut Headless) {
    let texts = app.screen().layout_nodes().into_iter().filter(|n| n.text.is_some());
    let over: Vec<_> = texts.filter(|n| n.bounds.right().0 > SMALL).map(|n| (n.bounds, n.text.map(|t| t.text.text.clone()))).collect();
    assert!(over.is_empty(), "wider than the phone: {over:?}");
}

fn run(id: &str) {
    let mut app = store::phone(&format!("/app/object/{id}"), id);
    app.set_viewport(size(px(SMALL), px(568.0))).unwrap();
    app.wait_for_within("A line to hold", SOON).unwrap();

    // The handle of the line written in stands in the page's narrow margin.
    app.press("A line to hold").unwrap();
    app.wait_for_within("label:Block", SOON).unwrap();
    let handle = app.screen().layout("label:Block").unwrap().unwrap().bounds;
    assert!(handle.origin.x.0 >= 0.0 && handle.right().0 <= 16.0, "{handle:?}");
    // A finger that lands and lifts, as the handle listens to touches.
    app.drag("label:Block", Point::new(px(1.0), px(0.0)), DragOptions::default()).unwrap();
    app.wait_for_within("Duplicate", SOON).unwrap();
    fits(&mut app);
    app.back().unwrap();

    app.press("text:⋯ >> nth=0").unwrap();
    app.wait_for_within("Move to bin", SOON).unwrap();
    fits(&mut app);
    app.back().unwrap();

    // What takes a property or a link away is there to see.
    app.press("label:Properties").unwrap();
    app.wait_for_within("label:/^Unlink Touch friend/", SOON).unwrap();
    for sign in ["label:/^Unlink Touch friend/", "label:/^Remove / >> nth=0"] {
        let style = app.screen().view_style(sign).unwrap().unwrap();
        assert_eq!(style.opacity, 1.0, "{sign}");
    }
    fits(&mut app);

    // An iPad held upright: the sidebar or the chat beside the page, never both.
    app.set_viewport(size(px(820.0), px(1180.0))).unwrap();
    app.wait_for_within("label:Show chat and properties", SOON).unwrap();
    assert!(!app.screen().matches("id:column-chat").unwrap());
    app.press("label:Show chat and properties").unwrap();
    app.wait_for_within("id:column-chat", SOON).unwrap();
    app.wait_for_gone("label:Space settings", SOON).unwrap();
    let chat = app.screen().layout("id:column-chat").unwrap().unwrap().bounds;
    assert!(chat.origin.x.0 > 400.0, "the page keeps its room: {chat:?}");
    app.press("label:Show sidebar").unwrap();
    app.wait_for_gone("id:column-chat", SOON).unwrap();
}
