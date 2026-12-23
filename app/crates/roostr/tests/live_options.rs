//! An option renamed, recolored and deleted from a property's menu (`cargo test -- --ignored`):
//! every object that has it follows, and keeps its other options.

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

fn until(app: &mut Headless, what: &str, is: impl Fn() -> bool) {
    for _ in 0..100 {
        if is() {
            return;
        }
        app.wait(Duration::from_millis(100)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what} never happened");
}

fn list(items: &[&str]) -> Value {
    json!({ "valuesValue": { "items": items.iter().map(|i| json!({ "stringValue": i })).collect::<Vec<_>>() } })
}

#[test]
#[ignore = "needs a running store"]
fn an_option_changes_on_every_object_that_has_it() {
    let (store, space) = Store::open();
    let key = format!("throwaway_{}", std::process::id());
    let option = |id: &str, text: &str| json!({ "mapValue": { "entries": { "id": { "stringValue": id }, "text": { "stringValue": text },
        "color": { "stringValue": "blue" }, "orderId": { "stringValue": id } } } });
    let rel = store.make(&space, "Mood (throwaway)", "relation", json!({
        "key": { "stringValue": key }, "format": { "stringValue": "tag" },
        "options": { "valuesValue": { "items": [option("1", "Calm"), option("2", "Loud")] } } }));
    let one = store.make(&space, "Options one (throwaway)", "page", json!({ &key: list(&["Calm"]) }));
    let two = store.make(&space, "Options two (throwaway)", "page", json!({ &key: list(&["Loud", "Calm"]) }));
    let field = |id: &str, key: &str| store.call(&format!("/api/objects/{id}"), None)["fields"][key].clone();
    let first = || field(&rel, "options")["valuesValue"]["items"][0]["mapValue"]["entries"].clone();
    store.with(&[&rel, &one, &two], || {
        let mut app = store::app(&one);
        app.wait_for_within("text:Calm", Duration::from_secs(20)).unwrap();
        app.press("text:Calm").unwrap();
        app.press("label:Edit Calm").unwrap();
        app.clear("label:Option name").unwrap();
        app.type_text("label:Option name", "Quiet").unwrap();
        app.press_keys(&["enter"]).unwrap();
        until(&mut app, "renamed", || first()["text"]["stringValue"] == "Quiet");
        assert_eq!(field(&one, &key), list(&["Quiet"]));
        assert_eq!(field(&two, &key), list(&["Loud", "Quiet"]));

        app.press("label:red").unwrap();
        until(&mut app, "recolored", || first()["color"]["stringValue"] == "red");
        assert_eq!(first()["text"]["stringValue"], "Quiet");

        app.clear("label:Option name").unwrap();
        app.type_text("label:Option name", "Loud").unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.wait_for("There is already an option called Loud.").unwrap();

        app.press("text:Delete option").unwrap();
        app.press("text:Delete it from every object?").unwrap();
        until(&mut app, "deleted", || first()["text"]["stringValue"] == "Loud");
        assert_eq!(field(&one, &key), list(&[]));
        assert_eq!(field(&two, &key), list(&["Loud"]));
    });
}
