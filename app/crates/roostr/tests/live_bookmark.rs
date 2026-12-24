//! A bookmark in a page opens its address, in the app over a running store.

mod store;

use std::panic::AssertUnwindSafe;
use std::time::Duration;

use nsh_testing::Headless;
use serde_json::json;

use crate::store::Store;

const SOON: Duration = Duration::from_secs(20);

#[test]
#[ignore = "needs a running store"]
fn a_bookmark_opens_its_address() {
    let (store, space) = Store::open();
    let id = store.make(&space, "Bookmarks (throwaway)", "page", json!({}));
    for (block, title) in [("b2", "Last card"), ("b1", "A card")] {
        store.mutate(json!({ "action": "block_add", "object_id": id, "target_id": "", "position": 0, "block": { "id": block,
            "content": { "custom": { "contentType": "bookmark", "meta": { "url": format!("https://{block}.example/x"), "title": title } } } } }));
    }
    store.with(&[&id], AssertUnwindSafe(|| {
        let mut app = store::app(&id);
        app.wait_for_within("A card", SOON).unwrap();
        let press = |app: &mut Headless, press: &str, url: &str| {
            app.hover(press).unwrap();
            app.wait(Duration::from_millis(50)).unwrap();
            app.press(press).unwrap();
            app.wait(Duration::from_millis(300)).unwrap();
            assert_eq!(app.screen().opened_urls().last().map(String::as_str), Some(url));
        };
        press(&mut app, "text:A card", "https://b1.example/x");
        // The name grows over several lines: the cards move down without an edit.
        let tall = |app: &Headless| app.screen().layout("label:Name").unwrap().unwrap().bounds.size.height.0;
        let was = tall(&app);
        store.mutate(json!({ "action": "set_field", "object_id": id, "key": "name", "value": { "stringValue": "A long name ".repeat(12) } }));
        for _ in 0..100 {
            app.wait(Duration::from_millis(100)).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            if tall(&app) > was + 40.0 {
                break;
            }
        }
        assert!(tall(&app) > was + 40.0, "the name grew");
        press(&mut app, "text:Last card", "https://b2.example/x");
    }));
}
