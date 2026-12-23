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
    store.with(&[&home, &lost], || {
        let mut app = store::app(&home);
        app.wait_for("Palette home (throwaway)").unwrap();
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
