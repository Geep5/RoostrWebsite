//! A login's and a computer's software's Status in the properties pane (`cargo test -- --ignored`).
//! Both are throwaways no computer serves, so nothing is signed in, checked or installed.

mod store;

use serde_json::json;

use crate::store::Store;

#[test]
#[ignore = "needs a running store"]
fn a_status_says_its_state_and_what_is_missing() {
    let (store, space) = Store::open();
    let login = store.make(&space, "Status login (throwaway)", "credential", json!({
        "service": { "stringValue": "throwaway" }, "status": { "stringValue": "needs_auth" } }));
    let software = store.make(&space, "Status software (throwaway)", "capability", json!({
        "key": { "stringValue": "throwaway" }, "status": { "stringValue": "missing" } }));
    store.with(&[&login, &software], || {
        let mut app = store::app(&login);
        app.wait_for("Signed out - reconnect").unwrap();
        app.press("text:Signed out - reconnect").unwrap();
        app.wait_for("Set Served by to a computer first.").unwrap();
        drop(app);

        let mut app = store::app(&software);
        app.wait_for("Not installed").unwrap();
        app.press("text:Not installed").unwrap();
        app.wait_for("Set Served by to a computer first.").unwrap();
    });
}
