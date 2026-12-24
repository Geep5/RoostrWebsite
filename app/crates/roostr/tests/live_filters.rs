//! Filters over a running store (`cargo test -- --ignored`): those saved before chips show and
//! change as they are, one without a value filters nothing, and groups bring the right records.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(60);

fn text(t: &str) -> Value {
    json!({ "stringValue": t })
}

fn list(items: Vec<Value>) -> Value {
    json!({ "valuesValue": { "items": items } })
}

fn rule(key: &str, condition: &str, quick: Option<&str>, value: &[&str]) -> Value {
    let mut entries = json!({ "key": text(key), "condition": text(condition), "value": list(value.iter().map(|v| text(v)).collect()) });
    if let Some(quick) = quick {
        entries["quickOption"] = text(quick);
    }
    json!({ "mapValue": { "entries": entries } })
}

/// Waits until the records shown are those of `names` that `are`.
fn rows(app: &mut Headless, names: &[&str], are: &[&str]) {
    let mut shown = Vec::new();
    for _ in 0..200 {
        shown = names.iter().copied().filter(|n| app.screen().count(&format!("label:Pick {n}")).unwrap() > 0).collect();
        if shown == are {
            return;
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{shown:?} are shown, not {are:?}; on screen: {:?}", app.screen().texts());
}

#[test]
#[ignore = "needs a running store"]
fn filters_bring_the_right_records() {
    let (store, space) = Store::open();
    let key = format!("throwaway_{}", std::process::id());
    let prop = |name: &str, format: &str| {
        let own = format!("{key}_{name}");
        let id = store.make(&space, name, "relation", json!({
            "key": text(&own), "name": text(name), "format": text(format), "options": list(vec![]),
            "hidden": { "boolValue": false }, "readOnly": { "boolValue": false }, "maxCount": { "intValue": 0 },
        }));
        (id, own)
    };
    let (cost_id, cost) = prop("Cost", "number");
    let (due_id, due) = prop("Due", "date");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let names = ["Ant", "Bee", "Cat", "Dog"];
    let made: Vec<String> = names
        .iter()
        .zip([(1, 40), (5, 20), (9, 3), (7, 1)])
        .map(|(name, (price, days))| {
            let mut fields = json!({});
            fields[&cost] = json!({ "intValue": price });
            fields[&due] = json!({ "intValue": now - days * 86_400_000 });
            store.make(&space, name, &key, fields)
        })
        .collect();
    let kind = store.make(&space, "Beast (throwaway)", "type", json!({ "key": text(&key) }));
    // As every Roostr before views wrote them: a count of days, and a text left empty.
    let saved = list(vec![rule(&due, "less", Some("numberOfDaysAgo"), &["10"]), rule("name", "like", None, &[])]);
    let query = store.make(&space, "Beasts (throwaway)", "query", json!({ "setOf": list(vec![text(&key)]), "viewFilters": saved.clone() }));
    let filters = || store.call(&format!("/api/objects/{query}"), None)["fields"]["viewFilters"].clone();

    let all: Vec<&str> = made.iter().map(String::as_str).chain([kind.as_str(), &query, &cost_id, &due_id]).collect();
    store.with(&all, || {
        let mut app = store::app(&query);
        app.wait_for_within("label:Filters", SOON).unwrap();
        rows(&mut app, &names, &["Ant", "Bee"]);
        app.press("label:Filters").unwrap();
        app.wait_for("10 days ago").unwrap();
        app.press("text:Due:").unwrap();
        app.wait_for("label:Filter value").unwrap();
        assert_eq!(filters(), saved, "looking at a filter doesn't write it");
        app.press("label:Clear value").unwrap();
        rows(&mut app, &names, &names);
        app.type_text("label:Filter value", "30").unwrap();
        rows(&mut app, &names, &["Ant"]);
        let changed = list(vec![rule(&due, "less", Some("numberOfDaysAgo"), &["30"]), rule("name", "like", None, &[])]);
        assert_eq!(filters(), changed);
        app.press_key("escape").unwrap();
        app.press("text:Clear").unwrap();
        rows(&mut app, &names, &names);

        // Its name has an "n", or it costs over 6 and is called Dog.
        app.press("label:Filters").unwrap();
        app.press("text:Add advanced filter").unwrap();
        app.wait_for_within("Where", SOON).unwrap();
        app.type_text("label:Filter value", "n").unwrap();
        rows(&mut app, &names, &["Ant"]);
        app.press("text:Add group").unwrap();
        app.wait_for("text:And").unwrap();
        app.press("text:And").unwrap();
        app.press("text:Or").unwrap();
        rows(&mut app, &names, &["Ant"]);
        // The property of the rule in the new group.
        let last = app.screen().count("text:Name").unwrap() - 1;
        app.press(&format!("text:Name >> nth={last}")).unwrap();
        app.type_text("label:Search", "Cost\n").unwrap();
        app.wait_for("text:=").unwrap();
        app.press("text:=").unwrap();
        app.press("text:>").unwrap();
        app.type_text("label:Filter value >> nth=1", "6").unwrap();
        rows(&mut app, &names, &["Ant", "Cat", "Dog"]);
        app.press("text:Add rule >> nth=0").unwrap();
        app.wait_for("label:Filter value >> nth=2").unwrap();
        app.type_text("label:Filter value >> nth=2", "Dog").unwrap();
        rows(&mut app, &names, &["Ant", "Dog"]);
        let group = &filters()["valuesValue"]["items"][0]["mapValue"]["entries"];
        assert_eq!(group["operator"], text("or"));
        assert_eq!(group["nested"]["valuesValue"]["items"][1]["mapValue"]["entries"]["operator"], text("and"));
    });
}
