//! An app with a copy of its own (`cargo test -- --ignored`): a new account and its first space,
//! and signing out. `ROOSTR_TEST_RELAY` names a relay on this computer; without one, what was
//! made stays unsent and signing out is refused.

use std::time::Duration;

use nsh_core::geometry::{px, size};
use nsh_core::platform::Os;
use nsh_engine::{EngineConfig, Root};
use nsh_testing::Headless;
use serde_json::{Value, json};

const SOON: Duration = Duration::from_secs(30);

fn start() -> Headless {
    let mut config = EngineConfig { viewport: size(px(1400.0), px(900.0)), ..EngineConfig::new(Root::of::<roostr::App>()) };
    config.environment.os = Os::MacOs;
    Headless::start(config).unwrap()
}

fn sign_up(app: &mut Headless) {
    app.wait_for_within("Create a new account", SOON).unwrap();
    app.press("Create a new account").unwrap();
    app.press("label:I saved my key").unwrap();
    app.press("Open my spaces").unwrap();
    app.wait_for_within("Make your first space", SOON).unwrap();
}

fn make_space(app: &mut Headless, name: &str) {
    app.type_text("label:Space name", name).unwrap();
    app.press("Create space").unwrap();
    app.wait_for_within("label:Space settings", SOON).unwrap();
    app.wait_for_within(&format!("id:sidebar >> text:{name}"), SOON).unwrap();
}

fn sign_out(app: &mut Headless) {
    app.press_keys(&["mod+,"]).unwrap();
    app.press("id:settings >> text:Account").unwrap();
    app.press("Log out on this device").unwrap();
    app.press("Erase the copy here and sign out?").unwrap();
}

#[test]
#[ignore = "opens a copy of its own"]
fn an_account_is_made_used_and_left() {
    let home = std::env::temp_dir().join(format!("roostr-test-account-{}", std::process::id()));
    let kept = home.join("ui-state.json");
    std::fs::create_dir_all(home.join("replica")).unwrap();
    let relay = std::env::var("ROOSTR_TEST_RELAY").ok();
    let at = relay.clone().unwrap_or_else(|| "ws://127.0.0.1:1".to_owned());
    assert!(at.starts_with("ws://127.0.0.1:"), "only a relay on this computer");
    std::fs::write(home.join("replica/local.json"), json!({ "roostr-relays": json!([at]).to_string() }).to_string()).unwrap();
    // SAFETY: this binary runs one test, before any other thread reads the environment.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::remove_var("ROOSTR_API");
        std::env::remove_var("ROOSTR_API_TOKEN");
        std::env::set_var("GLON_DATA", home.join("nothing"));
        std::env::set_var("ROOSTR_BACKEND", "daemon");
        std::env::set_var("ROOSTR_REPLICA_DIR", home.join("replica"));
        std::env::set_var("ROOSTR_UI_STATE", &kept);
    }
    // The store asked for isn't there: why, and the ways on.
    let mut app = start();
    app.wait_for_within("text:/^Roostr can't open here/", SOON).unwrap();
    app.wait_for("Try again").unwrap();
    app.wait_for("Keep a copy in this app instead").unwrap();
    drop(app);

    // Nothing chosen and no store: a copy of its own.
    // SAFETY: the app before is gone, and nothing else runs.
    unsafe { std::env::remove_var("ROOSTR_BACKEND") };
    let mut app = start();
    sign_up(&mut app);
    make_space(&mut app, "Barn");
    if relay.is_none() {
        sign_out(&mut app);
        app.wait_for_within("text:/^Unpublished changes remain/", SOON).unwrap();
        return;
    }

    // Everything is sent before the copy goes.
    app.wait_for_within("label:/^Sync now. Synced/", SOON).unwrap();
    sign_out(&mut app);
    app.wait_for_within("Create a new account", SOON).unwrap();
    let ui: Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
    assert_eq!((ui.get("glon.channel"), ui.get("roostr.tabs.spaces")), (None, None));

    // The next account sees nothing of the one before.
    sign_up(&mut app);
    assert!(!app.shows("Barn"));
    make_space(&mut app, "Orchard");
    assert!(!app.shows("Barn"));
}
