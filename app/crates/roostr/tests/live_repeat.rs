//! Setting a Repeat in the properties pane (`cargo test -- --ignored`). Its agent is a
//! throwaway no computer serves, and it first runs next year: nothing here ever runs.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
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
fn a_repeat_is_set_changed_and_turned_off() {
    let (store, space) = Store::open();
    let agent = store.make(&space, "Repeat agent (throwaway)", "agent", json!({ "served_by": { "stringValue": "nowhere" } }));
    let link = json!({ "valuesValue": { "items": [{ "linkValue": { "targetId": agent, "relationKey": "agent" } }] } });
    let id = store.make(&space, "Repeat test (throwaway)", "page", json!({ "agent": link }));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let next_year = now + 370 * 86_400_000;
    store.mutate(json!({ "action": "repeat_set", "object_id": id, "now_ms": now, "tz_offset_min": 0,
        "rule": { "freq": "day", "interval": 1, "weekdays": [], "monthly": "date", "times": [540],
            "tz": "America/Los_Angeles", "anchor_ms": next_year } }));
    // The agent goes last: a run could only start through it.
    store.with(&[&id, &agent], || run(&store, &id));
}

fn run(store: &Store, id: &str) {
    let mut app = store::app(id);
    let entry = |f: &Value, key: &str| f["repeat"]["mapValue"]["entries"][key].clone();
    app.wait_for("Repeat instructions").unwrap();
    press_row(&mut app, "Every day at 9:00 AM");
    app.wait_for("After the last message").unwrap();

    // Every two days: a line of times for each, the second given one.
    app.clear("label:How many").unwrap();
    app.type_text("label:How many", "2").unwrap();
    app.wait_for("Day 2").unwrap();
    app.press("label:Add time >> nth=1").unwrap();
    app.press("text:Save").unwrap();
    until(&mut app, store, id, "every two days", |f| {
        entry(f, "interval")["intValue"] == 2 && entry(f, "slots")["valuesValue"]["items"].as_array().is_some_and(|s| s.len() == 2)
    });

    press_row(&mut app, "Every 2 days");
    app.press("text:Turn off").unwrap();
    app.press("text:Stop repeating?").unwrap();
    until(&mut app, store, id, "off", |f| f.get("repeat").is_none_or(Value::is_null));
}

/// Presses the Repeat row once it starts with `says` (when it runs next comes after).
fn press_row(app: &mut Headless, says: &str) {
    for _ in 0..80 {
        let line = app.screen().texts().into_iter().find(|t| t.starts_with(says)).map(str::to_owned);
        if let Some(line) = line {
            return app.press(&format!("text:{line}")).unwrap();
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("no row says {says}");
}
