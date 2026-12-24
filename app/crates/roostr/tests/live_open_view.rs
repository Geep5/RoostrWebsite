//! Several views of one collection over a running store (`cargo test -- --ignored`): one is made
//! and set, and is still the open one when the app starts again.

mod store;

use std::time::Duration;

use nsh_core::geometry::{px, size};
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
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("{what} never happened; on screen: {:?}", app.screen().texts());
}

#[test]
#[ignore = "needs a running store"]
fn the_view_left_open_is_open_when_the_app_starts_again() {
    let (store, space) = Store::open();
    let text = |t: &str| json!({ "stringValue": t });
    let task = store.make(&space, "Seen (throwaway)", "task", json!({}));
    let members = json!({ "valuesValue": { "items": [text(&task)] } });
    let view = store.make(&space, "Views (throwaway)", "collection", json!({ "collectionIds": members }));
    let views = || -> Vec<Value> {
        let fields = store.call(&format!("/api/objects/{view}"), None)["fields"].clone();
        fields["views"]["valuesValue"]["items"].as_array().cloned().unwrap_or_default()
    };
    let second = |key: &str| views().get(1).map_or(Value::Null, |v| v["mapValue"]["entries"][key].clone());
    store.with(&[&view, &task], || {
        {
            let mut app = store::app(&view);
            app.wait_for_within("label:Create new view", SOON).unwrap();
            app.press("label:Create new view").unwrap();
            app.press("text:List").unwrap();
            app.wait_for_within("label:View name", SOON).unwrap();
            app.type_text("label:View name", "Mine\n").unwrap();
            until(&mut app, "named", |_| second("name") == text("Mine"));
            assert_eq!(second("viewType"), text("list"));
            // Quick changes one after another: none undoes the one before.
            app.press("label:View settings").unwrap();
            // The menu is drawn last; the sidebar has one, too.
            let last = app.screen().count("text:Properties").unwrap() - 1;
            app.press(&format!("text:Properties >> nth={last}")).unwrap();
            app.press("role:switch[Type]").unwrap();
            app.press("role:switch[Created]").unwrap();
            app.press("role:switch[Updated]").unwrap();
            until(&mut app, "all three", |_| {
                let columns = second("viewRelations").to_string();
                ["type", "createdAt", "updatedAt"].iter().all(|key| columns.contains(&format!("\"{key}\"")))
            });
        }
        let mut again = store::app(&view);
        again.wait_for_within("label:View: Mine", SOON).unwrap();
        // Room for both names beside the chat and the properties.
        again.set_viewport(size(px(1900.0), px(900.0))).unwrap();
        until(&mut again, "the same view", |app| {
            app.screen().selected("role:tab[Mine]").is_ok_and(|on| on)
        });
        again.press("role:tab[Table]").unwrap();
        again.wait_for_within("Updated", SOON).unwrap();
    });
}
