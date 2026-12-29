//! The phone over a running store (`cargo test -- --ignored`): its ways in, a space's home with
//! what its pins hold, the open tabs, going back, and the count on the chat button.

mod store;

use std::time::Duration;

use nsh_core::geometry::{Point, px, size};
use nsh_testing::{DragOptions, Headless};
use serde_json::{Value, json};

use crate::store::{Store, heard};

/// The store can be busy with other tests.
const SOON: Duration = Duration::from_secs(90);

fn until(app: &mut Headless, store: &Store, id: &str, what: &str, is: impl Fn(&Value) -> bool) {
    let mut fields = Value::Null;
    let began = std::time::Instant::now();
    while began.elapsed() < SOON {
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        fields = store.call(&format!("/api/objects/{id}"), None)["fields"].clone();
        if is(&fields) {
            return;
        }
    }
    panic!("{what}: {fields:#}");
}

#[test]
#[ignore = "needs a running store"]
fn a_phone_finds_its_way() {
    let (store, space) = Store::open();
    let one = store.make(&space, "Phone one (throwaway)", "task", json!({}));
    let two = store.make(&space, "Phone two (throwaway)", "page", json!({}));
    let members = json!({ "valuesValue": { "items": [{ "stringValue": one }, { "stringValue": two }] } });
    let held = json!({ "collectionIds": members, "pin_order": { "stringValue": "00001" } });
    let pin = store.make(&space, "Phone pin (throwaway)", "collection", held);
    store.with(&[&pin, &one, &two], || run(&store, &pin, &one, &two));
}

fn run(store: &Store, pin: &str, one: &str, two: &str) {
    store.mutate(json!({ "action": "chat_post", "object_id": two, "text": "A line (throwaway)" }));
    let mut app = store::phone(&format!("/app/object/{pin}"), pin);
    // The page asked for at launch is over its space's home.
    app.wait_for_within("label:Properties", SOON).unwrap();
    app.back().unwrap();
    app.wait_for_within("label:New object", SOON).unwrap();
    app.wait_for_within("Phone two (throwaway)", SOON).unwrap();
    let (first, second) = ("Phone one (throwaway) >> nth=0", "Phone two (throwaway) >> nth=0");

    // A line's tick, and held it moves among the others.
    app.press("label:Phone one (throwaway) is done >> nth=0").unwrap();
    until(&mut app, store, one, "the tick", |f| f["done"]["boolValue"] == json!(true));
    let held = DragOptions::default().hold(Duration::from_millis(700));
    app.drag(first, Point::new(px(0.0), px(56.0)), held).unwrap();
    until(&mut app, store, pin, "the records' order", |f| {
        let items = &f["collectionIds"]["valuesValue"]["items"];
        items[0]["stringValue"] == two && items[1]["stringValue"] == one
    });

    // The ways in: finding, making, the space's settings.
    app.press("label:Search").unwrap();
    app.wait_for_within("label:Search this space", SOON).unwrap();
    app.back().unwrap();
    app.wait_for_gone("label:Search this space", SOON).unwrap();
    app.press("label:New object").unwrap();
    app.wait_for_within("label:What to create", SOON).unwrap();
    app.back().unwrap();
    app.wait_for_gone("label:What to create", SOON).unwrap();
    app.press("label:Space settings").unwrap();
    app.wait_for_within("New things are", SOON).unwrap();
    app.back().unwrap();
    app.wait_for_gone("New things are", SOON).unwrap();

    // A page opened from the list has its chat's count, and stays open as a tab.
    let quiet = heard(&app).len();
    app.press(second).unwrap();
    app.wait_for_within("label:Chat, 1 message", SOON).unwrap();
    assert_eq!(heard(&app)[quiet..], ["go"]);
    app.press("label:More >> ⋯").unwrap();
    app.wait_for_within("Open in new tab", SOON).unwrap();
    app.press("Open in new tab").unwrap();
    app.wait_for_within("label:Close tab", SOON).unwrap();
    app.press("label:Chat, 1 message").unwrap();
    app.wait_for_within("A line (throwaway)", SOON).unwrap();
    app.press("role:tab[Phone two (throwaway)] >> nth=0").unwrap();
    app.wait_for_gone("A line (throwaway)", SOON).unwrap();
    app.back().unwrap();
    app.wait_for_within("label:New object", SOON).unwrap();
    app.wait_for_gone("label:Properties", SOON).unwrap();

    // Its line folds with its pin, on every device.
    app.press("label:Fold >> nth=0").unwrap();
    until(&mut app, store, pin, "the fold", |f| f["pin_collapsed"]["boolValue"] == json!(true));

    // Over the list, the spaces: what changed last in each, a new one, and the settings.
    app.back().unwrap();
    app.wait_for_within("label:New space", SOON).unwrap();
    app.press("label:New space").unwrap();
    app.wait_for_within("label:Space name", SOON).unwrap();
    app.back().unwrap();
    app.wait_for_gone("label:Space name", SOON).unwrap();
    // Opening one of them sounds, and so does going back to them.
    let spaces = store.call("/api/channels", None);
    let space = spaces.as_array().or(spaces["channels"].as_array()).unwrap()[0]["name"].as_str().unwrap().to_owned();
    let quiet = heard(&app).len();
    app.press(&format!("label:{space} >> nth=0")).unwrap();
    app.wait_for_within("label:New object", SOON).unwrap();
    assert_eq!(heard(&app)[quiet..], ["go"]);
    app.back().unwrap();
    app.wait_for_within("label:New space", SOON).unwrap();
    assert_eq!(heard(&app)[quiet..], ["go", "go"]);
    app.press("label:Settings").unwrap();
    app.wait_for_within("id:settings", SOON).unwrap();

    // A wide window made as narrow as Roostr Ext's side panel keeps its page, under a header of
    // ours, and everything fits.
    let mut app = store::app(two);
    app.wait_for_within("label:Page", SOON).unwrap();
    app.set_viewport(size(px(340.0), px(700.0))).unwrap();
    app.wait_for_within("label:Chat, 1 message", SOON).unwrap();
    app.press("label:Back").unwrap();
    app.wait_for_within("label:New object", SOON).unwrap();
    let wide = app.screen().layout_nodes().into_iter().filter(|n| n.text.is_some());
    let over: Vec<_> = wide.filter(|n| n.bounds.right().0 > 340.0).map(|n| n.text).collect();
    assert!(over.is_empty(), "wider than the window: {over:?}");
    app.press_keys(&["mod+k"]).unwrap();
    app.wait_for_within("label:Search this space", SOON).unwrap();
}
