//! Making and arranging records over a running store (`cargo test -- --ignored`): named in a
//! type's table, started from its template, and ordered with the empty ones first.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(60);

fn until(app: &mut Headless, what: &str, mut is: impl FnMut(&mut Headless) -> bool) {
    for _ in 0..200 {
        if is(app) {
            return;
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("{what} never happened; on screen: {:?}", app.screen().texts());
}

#[test]
#[ignore = "needs a running store"]
fn a_type_s_records_are_named_in_place_and_start_from_a_template() {
    let (store, space) = Store::open();
    let text = |t: &str| json!({ "stringValue": t });
    let key = format!("throwaway_{}", std::process::id());
    let kind = store.make(&space, "Gizmo (throwaway)", "type", json!({ "key": text(&key), "layout": text("task") }));
    let template = store.make(&space, "Gizmo start (throwaway)", "template",
        json!({ "target_type": text(&kind), "description": text("from the template") }));
    let sort = json!({ "valuesValue": { "items": [{ "mapValue": { "entries": {
        "key": text("description"), "type": text("asc"), "empty": text("start") } } }] } });
    store.mutate(json!({ "action": "set_field", "object_id": kind, "key": "viewSorts", "value": sort }));
    let made = || -> Vec<Value> {
        store.call("/api/query", Some(json!({ "type": key })))["records"].as_array().unwrap().clone()
    };
    store.with(&[&template, &kind], || {
        let result = std::panic::catch_unwind(|| {
            let mut app = store::app(&kind);
            app.wait_for_within("Templates 1", SOON).unwrap();
            app.press("text:New").unwrap();
            app.type_text("label:New object's name", "Named here (throwaway)\n").unwrap();
            until(&mut app, "named", |_| made().len() == 1);
            assert_eq!(made()[0]["fields"]["name"], text("Named here (throwaway)"));
            app.press_key("escape").unwrap();

            until(&mut app, "its template known", |app| {
                app.press("label:New from a template").unwrap();
                let known = app.screen().count("text:Gizmo start (throwaway)").unwrap() > 1;
                if !known {
                    app.press_key("escape").unwrap();
                }
                known
            });
            // The menu is drawn last; the sidebar lists it too.
            let last = app.screen().count("text:Gizmo start (throwaway)").unwrap() - 1;
            app.press(&format!("text:Gizmo start (throwaway) >> nth={last}")).unwrap();
            until(&mut app, "started from the template", |_| {
                made().iter().any(|r| r["fields"]["description"] == text("from the template"))
            });
        });
        let gone: Vec<String> = made().iter().map(|r| r["id"].as_str().unwrap().to_owned()).collect();
        let asked = json!({ "type": key, "sorts": [{ "key": "description", "type": "asc", "emptyPlacement": "start" }] });
        let first = store.call("/api/query", Some(asked))["records"][0]["fields"]["name"].clone();
        store.mutate(json!({ "action": "vanish", "object_ids": gone }));
        if let Err(failed) = result {
            std::panic::resume_unwind(failed);
        }
        assert_eq!(first, text("Named here (throwaway)"), "the one without a description comes first");
    });
}
