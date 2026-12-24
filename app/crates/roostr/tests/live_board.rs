//! A collection as a board, a month and a timeline over a running store (`cargo test -- --ignored`):
//! what dragging a record writes, and in what order hand-placed cards come back.

mod store;

use std::time::Duration;

use nsh_core::geometry::{Bounds, Point, Points, px};
use nsh_testing::{DragOptions, Headless};
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);
const DAY: i64 = 86_400_000;

fn text(s: &str) -> Value {
    json!({ "stringValue": s })
}

fn list(items: &[&str]) -> Value {
    json!({ "valuesValue": { "items": items.iter().map(|i| text(i)).collect::<Vec<_>>() } })
}

#[test]
#[ignore = "needs a running store"]
fn a_drag_writes_what_it_says_in_every_layout() {
    let (store, space) = Store::open();
    let mark = std::process::id();
    let (stage, from, to) = (format!("stage_{mark}"), format!("from_{mark}"), format!("to_{mark}"));
    let option = |o: &str| json!({ "mapValue": { "entries": { "id": text(&format!("{o}-{mark}")), "text": text(o), "color": text("blue") } } });
    let options = json!({ "valuesValue": { "items": [option("Todo"), option("Doing")] } });
    let rels = [
        store.make(&space, "Stage (throwaway)", "relation", json!({ "key": text(&stage), "format": text("status"), "options": options })),
        store.make(&space, "From (throwaway)", "relation", json!({ "key": text(&from), "format": text("date") })),
        store.make(&space, "To (throwaway)", "relation", json!({ "key": text(&to), "format": text("date") })),
    ];
    // Today at some time of the day, so the month and the timeline open on it.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let card = |n: i64, stage_is: &str| {
        let mut fields = json!({});
        fields[&from] = json!({ "intValue": now });
        fields[&to] = json!({ "intValue": now + 3 * DAY });
        fields[&stage] = list(&[stage_is]);
        store.make(&space, &format!("Card {n} (throwaway)"), "task", fields)
    };
    let cards = [card(1, "Todo"), card(2, "Doing"), card(3, "Doing")];
    let ids: Vec<&str> = cards.iter().map(String::as_str).collect();
    let view = store.make(&space, "Board test (throwaway)", "collection", json!({ "collectionIds": list(&ids),
        "viewType": text("kanban"), "viewGroupKey": text(&stage), "viewDateKey": text(&from), "viewEndKey": text(&to) }));
    let mut all = ids.clone();
    all.extend(rels.iter().map(String::as_str));
    all.push(&view);
    store.with(&all, || {
        let field = |id: &str, key: &str| store.call(&format!("/api/objects/{id}"), None)["fields"][key].clone();
        let int = |id: &str, key: &str| {
            let value = field(id, key)["intValue"].clone();
            value.as_i64().or_else(|| value.as_str()?.parse().ok()).unwrap_or_default()
        };
        let mut app = store::app(&view);
        app.wait_for_within("id:page >> text:Card 3 (throwaway)", SOON).unwrap();
        // Between the two cards of the other column.
        onto(&mut app, "id:page >> text:Card 1 (throwaway)", "id:page >> text:Card 3 (throwaway)", (20.0, -8.0));
        until(&mut app, "the value", || field(ids[0], &stage) == list(&["Doing"]));
        let order = || field(&view, "viewCardOrder")["valuesValue"]["items"][0]["mapValue"]["entries"].clone();
        until(&mut app, "the order", || order()["group"] == text("Doing"));
        assert_eq!(order()["ids"], list(&[ids[1], ids[0]]), "the last card is where the view sorts it");
        // Opened again it is as it was left.
        drop(app);
        let mut app = store::app(&view);
        app.wait_for_within("id:page >> text:Card 1 (throwaway)", SOON).unwrap();
        app.wait(Duration::from_millis(500)).unwrap();
        let top = |app: &Headless, n: usize| place(app, &format!("id:page >> text:Card {n} (throwaway)")).origin.y.0;
        assert!(top(&app, 2) < top(&app, 1) && top(&app, 1) < top(&app, 3));

        store.mutate(json!({ "action": "set_field", "object_id": view, "key": "viewType", "value": text("timeline") }));
        app.wait_for_within("id:page >> label:Card 1 (throwaway), end", SOON).unwrap();
        app.wait(Duration::from_millis(600)).unwrap();
        app.drag("id:page >> label:Card 1 (throwaway), end", Point::new(px(86.0), px(8.0)), DragOptions::default()).unwrap();
        until(&mut app, "a later end", || int(ids[0], &to) == now + 5 * DAY);
        assert_eq!(int(ids[0], &from), now);
        app.wait(Duration::from_millis(600)).unwrap();
        app.drag("id:page >> text:Card 1 (throwaway)", Point::new(px(-75.0), px(4.0)), DragOptions::default()).unwrap();
        until(&mut app, "both sooner", || int(ids[0], &from) == now - 2 * DAY && int(ids[0], &to) == now + 3 * DAY);

        store.mutate(json!({ "action": "set_field", "object_id": view, "key": "viewType", "value": text("calendar") }));
        app.wait_for_within("id:page >> text:Card 2 (throwaway)", SOON).unwrap();
        app.wait(Duration::from_millis(600)).unwrap();
        // To the week before or after, whichever the month has.
        let (tall, y) = (136.0, place(&app, "id:page >> text:Card 2 (throwaway)").origin.y.0);
        let by = if y > 500.0 { -1 } else { 1 };
        app.drag("id:page >> text:Card 2 (throwaway)", Point::new(px(5.0), px(by as f32 * tall)), DragOptions::default()).unwrap();
        until(&mut app, "another week", || int(ids[1], &from) == now + by * 7 * DAY);
    });
}

fn place(app: &Headless, what: &str) -> Bounds<Points> {
    app.screen().layout(what).unwrap().unwrap_or_else(|| panic!("no {what}")).bounds
}

/// Lets go of `what` over the point `at` of `onto`, from its top left corner.
fn onto(app: &mut Headless, what: &str, onto: &str, at: (f32, f32)) {
    let (from, to) = (place(app, what), place(app, onto));
    let by = Point::new(px(to.origin.x.0 + at.0 - from.origin.x.0), px(to.origin.y.0 + at.1 - from.origin.y.0));
    app.drag(what, by, DragOptions::default()).unwrap();
}

fn until(app: &mut Headless, what: &str, is: impl Fn() -> bool) {
    for _ in 0..80 {
        if is() {
            return;
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what} never came; on screen: {:?}", app.screen().texts());
}
