//! What older versions kept elsewhere is moved once (`cargo test -- --ignored`), and an app with
//! its own copy needs no store.

mod store;

use std::time::Duration;

use serde_json::{Value, json};

use crate::store::Store;

#[test]
#[ignore = "needs a private store"]
fn folds_and_the_spaces_order_move_and_a_copy_of_its_own_opens() {
    let (store, space) = Store::open();
    let id = space.as_str().unwrap().to_owned();
    let pin = store.make(&space, "Folded pin (throwaway)", "page", json!({ "pin_order": { "stringValue": "00001" } }));
    store.mutate(json!({ "action": "set_field", "object_id": id, "key": "order", "value": { "floatValue": 7.0 } }));
    let home = std::env::temp_dir().join(format!("roostr-test-{pin}"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("ui-state.json"), json!({ "widget-collapsed": { &pin: true } }).to_string()).unwrap();
    store.with(&[&pin], || {
        let mut app = store::app(&pin);
        app.wait_for("Folded pin (throwaway)").unwrap();
        let field = |of: &str, key: &str| store.call(&format!("/api/objects/{of}"), None)["fields"][key].clone();
        let moved = || field(&pin, "pin_collapsed")["boolValue"] == json!(true) && field(&id, "order") == Value::Null;
        for _ in 0..80 {
            if moved() {
                break;
            }
            app.wait(Duration::from_millis(100)).unwrap();
        }
        assert!(moved(), "{} {}", field(&pin, "pin_collapsed"), field(&id, "order"));
        let kept: Value = serde_json::from_slice(&std::fs::read(home.join("ui-state.json")).unwrap()).unwrap();
        assert_eq!(kept.get("widget-collapsed"), None);
        drop(app);

        // No key and no store asked: the way in is signing in.
        // SAFETY: the app before is gone, and nothing else runs.
        unsafe {
            std::env::set_var("ROOSTR_BACKEND", "replica");
            std::env::set_var("ROOSTR_REPLICA_DIR", home.join("replica"));
        }
        let mut app = store::app(&pin);
        app.wait_for_within("Create a new account", Duration::from_secs(20)).unwrap();
        assert!(home.join("replica/replica.sqlite").exists());
    });
}
