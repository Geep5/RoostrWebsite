//! Finding and making objects in a running store (`cargo test -- --ignored`).

mod store;

use std::time::Duration;

use serde_json::json;

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn an_object_is_found_and_binned() {
    let (store, space) = Store::open();
    let home = store.make(&space, "Palette home (throwaway)", "page", json!({}));
    let lost = store.make(&space, "Zanzibar ledger (throwaway)", "page", json!({}));
    store.mutate(json!({ "action": "block_add", "object_id": lost, "target_id": "", "position": 0,
        "block": { "id": "p1", "content": { "text": { "text": "Cloves and marmalade in the hold", "style": 0 } } } }));
    let task = store.make(&space, "Marmalade task (throwaway)", "task", json!({}));
    store.with(&[&home, &lost, &task], || {
        let mut app = store::app(&home);
        app.wait_for("Palette home (throwaway)").unwrap();
        // Two types match; one picked leaves its own, found by what it says, and is what is made.
        app.press_keys(&["mod+k"]).unwrap();
        app.type_text("label:Search this space", "marmalade").unwrap();
        app.wait_for_within("Task 1", SOON).unwrap();
        app.wait_for("text:/Cloves and marmalade in the hold/").unwrap();
        app.press("Page 1").unwrap();
        app.wait_for_gone("Create task “marmalade”", SOON).unwrap();
        app.press("Page 1").unwrap();
        app.press("Task 1").unwrap();
        app.wait_for_within("Create task “marmalade”", SOON).unwrap();
        app.wait_for_gone("text:/Cloves and marmalade in the hold/", SOON).unwrap();
        app.press("label:Clear").unwrap();
        app.press("id:search-types >> Task").unwrap();
        // A type is a result too.
        app.type_text("label:Search this space", "bookm").unwrap();
        app.wait_for_within("Type", SOON).unwrap();
        app.press_keys(&["escape"]).unwrap();

        // What can be made: the usual type marked, a type found by its key, and none.
        app.press_keys(&["mod+n"]).unwrap();
        app.wait_for_within("Default", SOON).unwrap();
        app.type_text("label:What to create", "nothing like it").unwrap();
        app.wait_for("No matching type").unwrap();
        app.press_keys(&["escape"]).unwrap();

        app.press_keys(&["mod+k"]).unwrap();
        app.type_text("label:Search this space", "zanzibar led").unwrap();
        app.wait_for_within("Create page “zanzibar led”", SOON).unwrap();
        app.wait_for_within("Zanzibar ledger (throwaway)", SOON).unwrap();
        app.press_keys(&["enter"]).unwrap();
        // The page found, not the sidebar's own ⋯.
        for _ in 0..80 {
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            if app.press("id:page >> text:⋯").is_ok() {
                break;
            }
        }
        app.press("text:Move to bin").unwrap();
        for _ in 0..60 {
            app.wait(Duration::from_millis(100)).unwrap();
            if store.call(&format!("/api/objects/{lost}"), None)["deleted"] == json!(true) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the page found was not binned");
    });
}
