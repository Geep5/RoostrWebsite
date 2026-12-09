//! Find in page in the assembled app: ⌘F (Ctrl+F elsewhere) on an object
//! page opens the find bar, which finds what the page shows - its title, its
//! blocks (a closed toggle's content too), a query's table and its Properties
//! pane - steps through the matches with Enter and Shift+Enter, wrapping, and
//! closes on Escape, giving the keyboard back.
#![cfg(not(target_family = "wasm"))]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use roostr_core::nav::Route;
use roostr_core::page_find::PageFind;
use roostr_core::types::{
    Block, BlockContent, Object, ObjectSummary, QueryResult, QueryRow, RelationDef, Settings,
    Space, TextContent, Value, style,
};
use roostr_core::{Backend, BackendEvent, JsonMap};
use roostr_rt::{BoxFuture, BoxStream, boxed, boxed_stream};
use rune::{Key, KeyEvent, Mods};
use serde_json::Value as Json;
use support::App;

const PAGE: &str = "page-1";
const QUERY: &str = "query-1";
const TOGGLE: &str = "b-toggle";

fn ready<T: Send + 'static>(value: T) -> BoxFuture<T> {
    boxed(std::future::ready(value))
}

fn text_block(id: &str, text: &str, text_style: u32, children: &[&str]) -> Block {
    Block {
        id: id.into(),
        children_ids: children.iter().map(|c| c.to_string()).collect(),
        content: BlockContent {
            text: Some(TextContent {
                text: text.into(),
                style: text_style,
                ..TextContent::default()
            }),
            ..BlockContent::default()
        },
        ..Block::default()
    }
}

/// One page: a title, a heading, a checkbox, a closed toggle holding a
/// paragraph, and a Vendor property; and a query whose table lists two rows.
struct Vault;

impl Backend for Vault {
    fn describe(&self) -> String {
        "a page to find in".into()
    }
    fn settings(&self) -> BoxFuture<anyhow::Result<Settings>> {
        ready(Ok(Settings {
            has_key: true,
            ..Settings::default()
        }))
    }
    fn objects(&self) -> BoxFuture<anyhow::Result<Vec<ObjectSummary>>> {
        let summary = |id: &str, type_key: &str| ObjectSummary {
            id: id.into(),
            type_key: type_key.into(),
            channel_id: "sp-1".into(),
            updated_at: 1_000,
            ..ObjectSummary::default()
        };
        ready(Ok(vec![summary(PAGE, "page"), summary(QUERY, "query")]))
    }
    fn object(&self, id: &str) -> BoxFuture<anyhow::Result<Object>> {
        if id == QUERY {
            return ready(Ok(Object {
                id: QUERY.into(),
                type_key: "query".into(),
                fields: [
                    ("name".to_string(), Value::string("Statements")),
                    ("channel".to_string(), Value::string("sp-1")),
                ]
                .into(),
                ..Object::default()
            }));
        }
        if id != PAGE {
            return ready(Err(anyhow::anyhow!("unknown object {id}")));
        }
        ready(Ok(Object {
            id: PAGE.into(),
            type_key: "page".into(),
            fields: [
                ("name".to_string(), Value::string("PayPal reconciliation")),
                ("channel".to_string(), Value::string("sp-1")),
                ("vendor".to_string(), Value::string("PayPal Holdings")),
            ]
            .into(),
            blocks: vec![
                text_block("b-jan", "January", style::HEADER1, &[]),
                text_block(
                    "b-check",
                    "Import PayPal transactions into QuickBooks",
                    style::CHECKBOX,
                    &[],
                ),
                text_block(TOGGLE, "Fees", style::TOGGLE, &["b-fees"]),
                text_block("b-fees", "the paypal fee report", style::PARAGRAPH, &[]),
                text_block("b-none", "Nothing to see here", style::PARAGRAPH, &[]),
            ],
            ..Object::default()
        }))
    }
    fn channels(&self) -> BoxFuture<anyhow::Result<Vec<Space>>> {
        ready(Ok(vec![Space {
            id: "sp-1".into(),
            name: "Personal".into(),
            created_at: 1,
            ..Space::default()
        }]))
    }
    fn relations(&self) -> BoxFuture<anyhow::Result<Vec<RelationDef>>> {
        ready(Ok(vec![RelationDef {
            id: "rel-vendor".into(),
            key: "vendor".into(),
            format: "shorttext".into(),
            name: "Vendor".into(),
            space: Some("sp-1".into()),
            ..RelationDef::default()
        }]))
    }
    /// Every query finds two pages: the query's table has rows to find in.
    fn query(&self, _: &Json) -> BoxFuture<anyhow::Result<QueryResult>> {
        let row = |id: &str, name: &str| QueryRow {
            id: id.into(),
            type_key: "page".into(),
            name: Some(name.into()),
            fields: [("name".to_string(), Value::string(name))].into(),
            ..QueryRow::default()
        };
        ready(Ok(QueryResult {
            total: 2,
            records: vec![row("row-1", "Bank export"), row("row-2", "PayPal export")],
        }))
    }
    fn mutate(&self, _: &str, _: JsonMap) -> BoxFuture<anyhow::Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }
    fn serving(&self, _: &[String]) -> BoxFuture<anyhow::Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }
    fn sync_digest(&self) -> BoxFuture<anyhow::Result<JsonMap>> {
        ready(Ok(JsonMap::new()))
    }
    fn events(&self) -> BoxStream<anyhow::Result<BackendEvent>> {
        boxed_stream(futures::stream::pending())
    }
}

/// The page open in a desktop window whose keys go through the app's `on_key`.
fn open() -> App {
    let mut app = App::open(Arc::new(Vault), 1400., 800.);
    app.rt.on_key = Some(roostr_app::on_key);
    app.navigate(Route::Object(PAGE.into()));
    app
}

fn press(app: &mut App, key: Key, mods: Mods) {
    app.rt.key(KeyEvent { key, mods });
    app.settle();
}

/// ⌘F on a Mac, Ctrl+F elsewhere.
fn mod_f(app: &mut App) {
    let mods = Mods {
        cmd: true,
        logo: cfg!(target_os = "macos"),
        ctrl: !cfg!(target_os = "macos"),
        ..Mods::default()
    };
    press(app, Key::Command('f'), mods);
}

fn count(app: &App) -> String {
    app.rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("find-count"))
        .and_then(|e| e.text)
        .unwrap_or_default()
}

fn focused(app: &App) -> Vec<String> {
    app.rt
        .elements()
        .into_iter()
        .filter(|e| e.focused)
        .filter_map(|e| e.key)
        .collect()
}

fn current_spot(app: &mut App) -> String {
    let find = app.state().slot::<PageFind>();
    find.current_hit()
        .map(|h| h.spot.clone())
        .unwrap_or_default()
}

#[test]
fn mod_f_finds_in_the_title_body_and_properties() {
    let mut app = open();
    assert!(app.shown("object-page"));
    assert!(!app.shown("find-bar"));

    mod_f(&mut app);
    assert!(app.shown("find-bar"), "⌘F opened no find bar");
    assert!(
        focused(&app).iter().any(|k| k == "find-field"),
        "the query has the keyboard: {:?}",
        focused(&app)
    );

    app.type_text("paypal");
    // The title, the checkbox, the closed toggle's paragraph, the Vendor value.
    assert_eq!(count(&app), "1 of 4");
    assert_eq!(current_spot(&mut app), "title");
    assert!(
        app.rt.find(roostr_ui::FIND_CURRENT).is_some(),
        "the current match is highlighted"
    );

    app.key(Key::Enter);
    assert_eq!(count(&app), "2 of 4");
    assert_eq!(current_spot(&mut app), "block:b-check");

    // The next match is inside the closed toggle: it opens.
    app.key(Key::Enter);
    assert_eq!(count(&app), "3 of 4");
    assert_eq!(current_spot(&mut app), "block:b-fees");
    let toggles: BTreeMap<String, bool> = app
        .state()
        .ui
        .get(&format!("toggles-{PAGE}"))
        .unwrap_or_default();
    assert_eq!(
        toggles.get(TOGGLE),
        Some(&true),
        "the toggle holding the match opened"
    );

    app.key(Key::Enter);
    assert_eq!(count(&app), "4 of 4");
    assert_eq!(current_spot(&mut app), "prop:vendor:value:0");
    assert!(
        app.rt.find(roostr_ui::FIND_CURRENT).is_some(),
        "the property value is highlighted"
    );

    // Wraps around both ways.
    app.key(Key::Enter);
    assert_eq!(count(&app), "1 of 4");
    press(
        &mut app,
        Key::Enter,
        Mods {
            shift: true,
            ..Mods::default()
        },
    );
    assert_eq!(count(&app), "4 of 4");

    // A property name is found too.
    mod_f(&mut app);
    app.type_text("vendor");
    assert_eq!(count(&app), "1 of 1");
    assert_eq!(current_spot(&mut app), "prop:vendor:name");

    app.type_text("zzz");
    assert_eq!(count(&app), "No results");
}

#[test]
fn escape_closes_the_bar_and_gives_the_keyboard_back() {
    let mut app = open();
    app.tap("object-title");
    assert!(focused(&app).iter().any(|k| k == "object-title-field"));

    mod_f(&mut app);
    app.type_text("january");
    assert_eq!(count(&app), "1 of 1");
    // ⌘F again keeps the bar and its search.
    mod_f(&mut app);
    assert_eq!(count(&app), "1 of 1");

    app.key(Key::Escape);
    assert!(!app.shown("find-bar"), "Escape left the bar open");
    assert!(
        app.rt.find(roostr_ui::FIND_CURRENT).is_none(),
        "the highlights stayed"
    );
    assert!(
        focused(&app).iter().any(|k| k == "object-title-field"),
        "the title did not get the keyboard back: {:?}",
        focused(&app)
    );
}

#[test]
fn mod_f_is_left_alone_off_an_object_page() {
    let mut app = open();
    app.navigate(Route::Home);
    mod_f(&mut app);
    assert!(!app.shown("find-bar"));
    assert!(!roostr_app::finds_in_page(app.state()));
}

#[test]
fn mod_f_finds_in_a_querys_table() {
    let mut app = open();
    app.navigate(Route::Object(QUERY.into()));
    assert!(
        app.shown(&format!("{QUERY}/rows")),
        "the query's table shows"
    );
    mod_f(&mut app);
    app.type_text("export");
    assert_eq!(count(&app), "1 of 2");
    assert_eq!(current_spot(&mut app), "cell:row-1:name");
    app.key(Key::Enter);
    assert_eq!(current_spot(&mut app), "cell:row-2:name");
    assert!(
        app.rt.find(roostr_ui::FIND_CURRENT).is_some(),
        "the row's name is highlighted"
    );
}
