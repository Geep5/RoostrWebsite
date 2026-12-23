//! The sidebar over a running store (`cargo test -- --ignored`): what a pin holds, its order,
//! its fold, and the pins' own order.

mod store;

use std::time::Duration;

use nsh_core::geometry::{Point, px};
use nsh_testing::{DragOptions, Headless};
use serde_json::{Value, json};

use crate::store::Store;

fn until(app: &mut Headless, store: &Store, id: &str, what: &str, is: impl Fn(&Value) -> bool) {
    let mut fields = Value::Null;
    for _ in 0..80 {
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
fn pins_show_what_they_hold_and_move() {
    let (store, space) = Store::open();
    let one = store.make(&space, "Sidebar one (throwaway)", "page", json!({}));
    let two = store.make(&space, "Sidebar two (throwaway)", "page", json!({}));
    let members = json!({ "valuesValue": { "items": [{ "stringValue": one }, { "stringValue": two }] } });
    // First among the space's pins, for as long as the test runs.
    let held = json!({ "collectionIds": members, "pin_order": { "stringValue": "00001" } });
    let pin = store.make(&space, "Sidebar pin (throwaway)", "collection", held);
    let other = store.make(&space, "Sidebar other (throwaway)", "page", json!({ "pin_order": { "stringValue": "00002" } }));
    store.with(&[&pin, &other, &one, &two], || run(&store, &pin, &other, &one, &two));
}

fn run(store: &Store, pin: &str, other: &str, one: &str, two: &str) {
    let mut app = store::app(other);
    app.wait_for("Sidebar pin (throwaway)").unwrap();
    // Under its pin, over the one among those lately edited.
    app.wait_for("label:Fold >> nth=0").unwrap();
    app.wait_for("Sidebar one (throwaway) >> nth=1").unwrap();

    // A record dragged under the next: the collection keeps the new order.
    app.drag("Sidebar one (throwaway) >> nth=0", Point::new(px(0.0), px(38.0)), DragOptions::default()).unwrap();
    until(&mut app, store, pin, "the records' order", |f| {
        let items = &f["collectionIds"]["valuesValue"]["items"];
        items[0]["stringValue"] == two && items[1]["stringValue"] == one
    });

    // The last pin dragged over the one before it. (Its name is on its tab and page too.)
    let last = "id:sidebar >> Sidebar other (throwaway) >> nth=0";
    app.drag(last, Point::new(px(0.0), px(-102.0)), DragOptions::default()).unwrap();
    until(&mut app, store, other, "the pins' order", |f| {
        f["pin_order"]["stringValue"].as_str().is_some_and(|k| k < "00001")
    });

    app.press("label:Fold >> nth=0").unwrap();
    until(&mut app, store, pin, "the fold", |f| f["pin_collapsed"]["boolValue"] == json!(true));
    app.wait_for_gone("Sidebar two (throwaway) >> nth=1", Duration::from_secs(5)).unwrap();
}
