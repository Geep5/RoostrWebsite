//! Where the sidebar and the tabs show which object tags the person, on a running store
//! (`cargo test -- --ignored`).

mod store;

use std::time::Duration;

use nsh_testing::Headless;
use serde_json::{Value, json};

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

fn count(app: &Headless, what: &str) -> usize {
    app.screen().count(what).unwrap()
}

#[test]
#[ignore = "needs a running store"]
fn the_sidebar_and_the_tabs_show_which_object_tags() {
    let (store, space) = Store::open();
    let me = store.call("/api/settings", None)["authorId"].as_str().unwrap().to_owned();
    let tag = |id: &str| {
        let value = json!({ "mapValue": { "entries": { &me: { "intValue": 1_000 } } } });
        store.mutate(json!({ "action": "set_field", "object_id": id, "key": "tagged_people", "value": value }));
    };
    // What a repeat makes: it is in no list of the sidebar.
    let run = store.make(&space, "Some run (throwaway)", "run", json!({}));
    let held: Vec<String> = (1..=8).map(|n| store.make(&space, &format!("Held {n} (throwaway)"), "page", json!({}))).collect();
    let members: Vec<Value> = held.iter().map(|id| json!({ "stringValue": id })).collect();
    let fields = json!({ "collectionIds": { "valuesValue": { "items": members } }, "pin_order": { "stringValue": "00001" } });
    let pin = store.make(&space, "Pin (throwaway)", "collection", fields);
    // The last made, to be among those edited lately.
    let here = store.make(&space, "Here (throwaway)", "page", json!({}));
    let mut ids = vec![here.as_str(), &run, &pin];
    ids.extend(held.iter().map(String::as_str));
    store.with(&ids, || {
        let mut app = store::app(&here);
        app.wait_for_within("id:sidebar >> Held 1 (throwaway) >> nth=0", SOON).unwrap();
        app.wait_for_within("See all 8", SOON).unwrap();
        assert_eq!(count(&app, "Waiting for you"), 0);

        // The run is in no pin, so it has a line of its own, by its name.
        tag(&run);
        app.wait_for_within("Waiting for you", SOON).unwrap();
        app.wait_for_within("id:sidebar >> Some run (throwaway) >> nth=0", SOON).unwrap();
        assert_eq!(count(&app, "id:sidebar >> label:Holds a tag"), 0);
        app.press("id:sidebar >> Some run (throwaway) >> nth=0").unwrap();
        app.wait_for_gone("Waiting for you", SOON).unwrap();

        // Past the first ones of its pin, it shows there all the same; folded, the pin is marked.
        tag(&held[7]);
        app.wait_for_within("id:sidebar >> label:Tags you", SOON).unwrap();
        assert_eq!(count(&app, "Waiting for you"), 0);
        assert_eq!(count(&app, "id:sidebar >> label:Holds a tag"), 0);
        app.press("id:sidebar >> label:Fold >> nth=0").unwrap();
        app.wait_for_within("id:sidebar >> label:Holds a tag", SOON).unwrap();
        app.press("id:sidebar >> label:Unfold >> nth=0").unwrap();
        app.wait_for_gone("id:sidebar >> label:Holds a tag", SOON).unwrap();

        // A tab that isn't shown has the mark until its chat is.
        app.press("id:sidebar >> Here (throwaway) >> nth=0").unwrap();
        app.wait_for_within("No messages yet.", SOON).unwrap();
        app.press("label:More >> ⋯").unwrap();
        app.wait_for("Open in new tab").unwrap();
        app.press("text:Open in new tab").unwrap();
        app.wait_for_within("role:tab >> nth=1", SOON).unwrap();
        app.press("role:tab >> nth=0").unwrap();
        tag(&here);
        app.wait_for_within("role:tab >> nth=1 >> label:Tags you", SOON).unwrap();
        assert_eq!(count(&app, "role:tab >> label:Tags you"), 1);
        app.press("role:tab >> nth=1").unwrap();
        app.wait_for_gone("role:tab >> nth=1 >> label:Tags you", SOON).unwrap();
    });
}
