//! Settings and a space's page over a private store (`cargo test -- --ignored`), with no harness.

mod store;

use std::time::Duration;

use serde_json::json;

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn settings_show_the_account_and_a_space_its_people() {
    let (store, space) = Store::open();
    let page = store.make(&space, "Settings test (throwaway)", "page", json!({}));
    let binned = store.make(&space, "Binned test (throwaway)", "page", json!({}));
    store.mutate(json!({ "action": "delete", "object_id": binned }));
    store.with(&[&page, &binned], || {
        let mut app = store::app(&page);
        app.wait_for("Settings test (throwaway)").unwrap();
        app.press_keys(&["mod+,"]).unwrap();
        app.wait_for("Choose a picture").unwrap();
        app.wait_for("text:/^Built 20/").unwrap();
        for (section, shows) in [
            ("Account", "Public key"),
            ("This device", "This computer holds your whole account."),
            ("Relays", "text:wss://roostr-relay.fly.dev"),
            ("Dictionary", "No words added yet."),
            ("OpenAI", "sk-…"),
            ("Export", "As Markdown"),
        ] {
            app.press(&format!("id:settings >> text:{section}")).unwrap();
            // Asked of the store and the harness.
            app.wait_for_within(shows, SOON).unwrap_or_else(|why| panic!("{section}: {why}"));
        }
        app.press("id:settings >> text:Appearance").unwrap();
        app.press("id:settings >> text:Light").unwrap();
        // A font picked is set, and kept on this device.
        app.press("id:settings >> text:IBM Plex Sans ▾").unwrap();
        app.press("text:Geist").unwrap();
        app.wait_for("text:Geist ▾").unwrap();
        // The chat color, and the way back to the usual one.
        app.clear("id:settings >> label:Color").unwrap();
        app.type_text("id:settings >> label:Color", "#112233").unwrap();
        app.press("id:settings >> text:Save").unwrap();
        app.wait_for_within("id:settings >> text:Reset", SOON).unwrap();
        app.press("id:settings >> text:Reset").unwrap();
        app.wait_for_gone("id:settings >> text:Reset", SOON).unwrap();
        app.press("id:settings >> text:Done").unwrap();

        app.press("label:Space settings").unwrap();
        app.wait_for_within("People", SOON).unwrap();
        app.wait_for_within("Binned test (throwaway)", SOON).unwrap();
        app.wait_for("text:/^This is key 1\\./").unwrap();
        // The account's only space stays; with another it can go.
        app.wait_for("This is your only space, so it can't be deleted.").unwrap();
        // No computer runs Roostr for this account.
        app.wait_for_within("Install a computer", SOON).unwrap();
        app.press("label:Hide for now").unwrap();
        app.wait_for_gone("Install a computer", SOON).unwrap();
    });
}
