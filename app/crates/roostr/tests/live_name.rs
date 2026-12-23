//! A page's name typed and left without Return, then typed and the page closed (`cargo test --
//! --ignored`): both are kept.

mod store;

use std::time::Duration;

use serde_json::json;

use crate::store::Store;

#[test]
#[ignore = "needs a running store"]
fn a_name_is_kept_without_return() {
    let (store, space) = Store::open();
    let id = store.make(&space, "Name test (throwaway)", "page", json!({}));
    let named = |app: &mut nsh_testing::Headless, want: &str| {
        for _ in 0..80 {
            if store.call(&format!("/api/objects/{id}"), None)["fields"]["name"]["stringValue"] == want {
                return;
            }
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        let now = store.call(&format!("/api/objects/{id}"), None)["fields"]["name"]["stringValue"].clone();
        panic!("the name never became {want}: {now}");
    };
    store.with(&[&id], std::panic::AssertUnwindSafe(|| {
        let mut app = store::app(&id);
        app.wait_for("Write a comment…").unwrap();
        for _ in 0..50 {
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            if app.type_text("label:Name", " left").is_ok() {
                break;
            }
        }
        app.type_text("label:Page", "").unwrap();
        named(&mut app, "Name test (throwaway) left");
        app.type_text("label:Name", " closed").unwrap();
        app.press("label:Graph").unwrap();
        named(&mut app, "Name test (throwaway) left closed");
        drop(app);

        // So is a space's, left for another field.
        let of = space.as_str().unwrap();
        let name = || store.call(&format!("/api/objects/{of}"), None)["fields"]["name"]["stringValue"].as_str().unwrap().to_owned();
        let was = name();
        let mut app = store::app(of);
        app.wait_for_within("label:Space name", Duration::from_secs(20)).unwrap();
        app.type_text("label:Space name", " farm").unwrap();
        app.press_keys(&["mod+k"]).unwrap();
        for _ in 0..80 {
            if name() != was {
                break;
            }
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        let now = name();
        store.mutate(json!({ "action": "set_field", "object_id": of, "key": "name", "value": { "stringValue": was } }));
        assert_eq!(now, format!("{was} farm"));
    }));
}
