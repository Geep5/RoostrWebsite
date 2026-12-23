//! Settings and a space's page over a running store (`cargo test -- --ignored`). They show the
//! real account, so this only reads: nothing pressed here writes.

mod store;

use std::time::Duration;

use serde_json::json;

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn settings_show_the_account_and_a_space_its_people() {
    let (store, space) = Store::open();
    let npub = store.call("/api/settings", None)["npub"].as_str().unwrap().to_owned();
    let page = store.make(&space, "Settings test (throwaway)", "page", json!({}));
    let binned = store.make(&space, "Binned test (throwaway)", "page", json!({}));
    store.mutate(json!({ "action": "delete", "object_id": binned }));
    store.with(&[&page, &binned], || {
        let mut app = store::app(&page);
        app.wait_for("Settings test (throwaway)").unwrap();
        app.press_keys(&["mod+,"]).unwrap();
        app.wait_for("Choose a picture").unwrap();
        for (section, shows) in [
            ("Account", npub.as_str()),
            ("This device", "This computer holds your whole account."),
            ("Relays", "text:wss://roostr-relay.fly.dev"),
            ("Claude plan", "Kept fresh by"),
            ("OpenAI", "sk-…"),
            ("Export", "As Markdown"),
        ] {
            app.press(&format!("id:settings >> text:{section}")).unwrap();
            // Asked of the store and the harness.
            app.wait_for_within(shows, SOON).unwrap_or_else(|why| panic!("{section}: {why}"));
        }
        app.press("id:settings >> text:Appearance").unwrap();
        app.press("id:settings >> text:Light").unwrap();
        app.press("id:settings >> text:Done").unwrap();

        app.press("label:Space settings").unwrap();
        app.wait_for_within("People", SOON).unwrap();
        app.wait_for_within("Binned test (throwaway)", SOON).unwrap();
        app.wait_for("Delete this space for good").unwrap();
    });
}
