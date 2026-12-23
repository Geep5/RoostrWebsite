//! Views over a made-up vault: what they show, and what each press writes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use anyhow::Result;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use nsh_core::element::Root;
use nsh_core::element::desktop::window as app_window;
use nsh_core::geometry::{Point, px, size};
use nsh_core::MouseButton;
use nsh_core::platform::Os;
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::{DragOptions, Headless};
use roostr_core::backend::{Backend, BackendEvent};
use roostr_core::lite::{LiteControl, VaultEstimate};
use roostr_core::types::{
    LiteStatus, Object, ObjectSummary, QueryResult, QueryRow, RelationDef, Settings, Space, SyncStatus, Value,
};
use roostr_core::{JsonMap, State};
use roostr_rt::{BoxFuture, BoxStream};
use serde_json::{Value as Json, json};

const SPACE: &str = "sp-1";

#[derive(Default)]
struct Vault {
    objects: Mutex<Vec<Object>>,
    relations: Vec<RelationDef>,
    /// Every change asked for: its kind and what it said.
    changes: Mutex<Vec<(String, JsonMap)>>,
    queries: Mutex<Vec<Json>>,
    serving: JsonMap,
    /// Questions are never answered.
    stuck: std::sync::atomic::AtomicBool,
    /// It holds part of the account: the spaces and objects asked to be got.
    lite: Option<Mutex<Vec<String>>>,
    tell: Mutex<Option<UnboundedSender<Result<BackendEvent>>>>,
}

fn words(s: &str) -> Value {
    Value::string(s)
}

fn list(items: &[&str]) -> Value {
    Value::values(items.iter().map(|i| Value::string(*i)).collect())
}

fn object(id: &str, type_key: &str, name: &str, fields: &[(&str, Value)]) -> Object {
    let mut all: roostr_core::Fields = fields.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect();
    all.insert("name".into(), words(name));
    all.insert("channel".into(), words(SPACE));
    Object { id: id.into(), type_key: type_key.into(), fields: all, updated_at: 1_000, created_at: 1_000, ..Object::default() }
}

fn relation(key: &str, format: &str, name: &str) -> RelationDef {
    RelationDef {
        id: format!("rel-{key}"),
        key: key.into(),
        format: format.into(),
        name: name.into(),
        space: Some(SPACE.into()),
        ..RelationDef::default()
    }
}

impl Vault {
    fn holding(objects: Vec<Object>) -> Self {
        let relations = vec![
            relation("done", "checkbox", "Done"),
            relation("description", "longtext", "Description"),
            relation("served_by", "shorttext", "Runs on"),
            relation("due", "date", "Due"),
            relation("target_type", "shorttext", "Of"),
            RelationDef { object_types: Some(vec!["type-note".into()]), ..relation("about", "object", "About") },
        ];
        Self { objects: Mutex::new(objects), relations, ..Self::default() }
    }

    fn field(&self, id: &str, key: &str) -> Option<Value> {
        self.objects.lock().unwrap().iter().find(|o| o.id == id)?.fields.get(key).cloned()
    }

    fn ask(&self, body: &Json) -> Vec<QueryRow> {
        let objects = self.objects.lock().unwrap();
        let set = objects.iter().find(|o| Some(o.id.as_str()) == body["setId"].as_str());
        let of = set.map(|o| roostr_views::config::sources(&o.fields)).unwrap_or_default();
        let fits = |o: &&Object| {
            let kind = body["type"].as_str().is_none_or(|t| o.type_key == t) && (of.is_empty() || of.contains(&o.type_key));
            kind && body["filters"].as_array().into_iter().flatten().all(|f| {
                let has = match f["key"].as_str().unwrap() {
                    "id" => o.id.as_str(),
                    "typeKey" | "type" => o.type_key.as_str(),
                    key => o.field_str(key),
                };
                match f["condition"].as_str().unwrap() {
                    "in" => f["value"].as_array().unwrap().iter().any(|v| v == has),
                    "notIn" => !f["value"].as_array().unwrap().iter().any(|v| v == has),
                    "equal" => f["value"] == has,
                    _ => true,
                }
            })
        };
        let row = |o: &Object| QueryRow {
            id: o.id.clone(),
            type_key: o.type_key.clone(),
            fields: o.fields.clone(),
            created_at: o.created_at,
            updated_at: o.updated_at,
            ..QueryRow::default()
        };
        objects.iter().filter(fits).map(row).collect()
    }
}

struct Shared(Arc<Vault>);

fn ready<T: Send + 'static>(value: T) -> BoxFuture<Result<T>> {
    Box::pin(std::future::ready(Ok(value)))
}

impl Backend for Shared {
    fn describe(&self) -> String {
        "a made-up vault".into()
    }
    fn settings(&self) -> BoxFuture<Result<Settings>> {
        ready(Settings { has_key: true, ..Settings::default() })
    }
    fn objects(&self) -> BoxFuture<Result<Vec<ObjectSummary>>> {
        let summary = |o: &Object| ObjectSummary {
            id: o.id.clone(),
            type_key: o.type_key.clone(),
            name: o.field_str("name").into(),
            channel_id: SPACE.into(),
            updated_at: o.updated_at,
            ..ObjectSummary::default()
        };
        ready(self.0.objects.lock().unwrap().iter().map(summary).collect())
    }
    fn object(&self, id: &str) -> BoxFuture<Result<Object>> {
        let found = self.0.objects.lock().unwrap().iter().find(|o| o.id == id).cloned();
        let id = id.to_owned();
        Box::pin(async move { found.ok_or_else(|| anyhow::anyhow!("no {id}")) })
    }
    fn channels(&self) -> BoxFuture<Result<Vec<Space>>> {
        ready(vec![Space { id: SPACE.into(), name: "Home".into(), created_at: 1, ..Space::default() }])
    }
    fn relations(&self) -> BoxFuture<Result<Vec<RelationDef>>> {
        ready(self.0.relations.clone())
    }
    fn query(&self, body: &Json) -> BoxFuture<Result<QueryResult>> {
        self.0.queries.lock().unwrap().push(body.clone());
        if self.0.stuck.load(std::sync::atomic::Ordering::Relaxed) {
            return Box::pin(std::future::pending());
        }
        let rows = self.0.ask(body);
        let (from, limit) = (body["offset"].as_u64().unwrap_or(0), body["limit"].as_u64().unwrap_or(u64::MAX));
        let total = rows.len() as u64;
        ready(QueryResult { total, records: rows.into_iter().skip(from as usize).take(limit as usize).collect() })
    }
    fn mutate(&self, action: &str, params: JsonMap) -> BoxFuture<Result<JsonMap>> {
        let mut objects = self.0.objects.lock().unwrap();
        let mut id = params.get("object_id").and_then(Json::as_str).unwrap_or_default().to_owned();
        let mut answer = JsonMap::new();
        if action == "create" {
            id = format!("made-{}", objects.len());
            let fields: roostr_core::Fields = serde_json::from_value(params["fields"].clone()).unwrap();
            let mut made = object(&id, params["type_key"].as_str().unwrap(), params["name"].as_str().unwrap(), &[]);
            made.fields.extend(fields);
            objects.push(made);
            answer.insert("id".into(), json!(id));
        }
        if let Some(o) = objects.iter_mut().find(|o| o.id == id) {
            let key = params.get("key").and_then(Json::as_str).unwrap_or_default().to_owned();
            match action {
                "set_field" => drop(o.fields.insert(key, serde_json::from_value(params["value"].clone()).unwrap())),
                "delete_field" => drop(o.fields.remove(&key)),
                // Several fields in one change.
                "blocks_append" => {
                    let fields: roostr_core::Fields = serde_json::from_value(params["fields"].clone()).unwrap();
                    o.fields.extend(fields);
                }
                _ => {}
            }
            o.updated_at += 1;
        }
        drop(objects);
        self.0.changes.lock().unwrap().push((action.to_owned(), params));
        if let Some(tell) = &*self.0.tell.lock().unwrap() {
            let _ = tell.unbounded_send(Ok(BackendEvent::Committed(id)));
        }
        ready(answer)
    }
    fn serving(&self, _: &[String]) -> BoxFuture<Result<JsonMap>> {
        ready(self.0.serving.clone())
    }
    fn sync_digest(&self) -> BoxFuture<Result<JsonMap>> {
        ready(JsonMap::new())
    }
    fn events(&self) -> BoxStream<Result<BackendEvent>> {
        let (tell, told) = unbounded();
        let _ = tell.unbounded_send(Ok(BackendEvent::Hello));
        if self.0.lite.is_some() {
            let lite = Some(LiteStatus { ready: true, checked: true, ..LiteStatus::default() });
            let _ = tell.unbounded_send(Ok(BackendEvent::Status(SyncStatus { lite, ..SyncStatus::default() })));
        }
        *self.0.tell.lock().unwrap() = Some(tell);
        Box::pin(told)
    }
    fn lite(&self) -> Option<Arc<dyn LiteControl>> {
        self.0.lite.is_some().then(|| Arc::new(Shared(self.0.clone())) as Arc<dyn LiteControl>)
    }
}

impl Shared {
    fn got(&self, what: impl IntoIterator<Item = String>) {
        self.0.lite.as_ref().unwrap().lock().unwrap().extend(what);
    }
}

impl LiteControl for Shared {
    fn type_counts(&self, _: &str) -> HashMap<String, u64> {
        HashMap::new()
    }
    fn load_space(&self, space_id: &str) -> BoxFuture<Result<()>> {
        self.got([space_id.to_owned()]);
        ready(())
    }
    fn fetch(&self, ids: Vec<String>) -> BoxFuture<Result<()>> {
        self.got(ids);
        ready(())
    }
    fn estimate(&self) -> BoxFuture<Result<VaultEstimate>> {
        ready(VaultEstimate::default())
    }
    fn sync_fully(&self) -> BoxFuture<Result<()>> {
        ready(())
    }
    fn switch_to_lite(&self) -> BoxFuture<Result<()>> {
        ready(())
    }
}

thread_local! {
    /// What the engine's thread shows: the vault, and the object in it.
    static SHOWN: std::cell::RefCell<Option<(Arc<Vault>, String)>> = const { std::cell::RefCell::new(None) };
}

#[component]
fn Shows() -> impl IntoElement {
    let (vault, id) = SHOWN.with_borrow(|s| s.clone()).unwrap();
    let mut s = State::new(Arc::new(Shared(vault)), None);
    s.nav.set_alone();
    s.nav.use_space(SPACE, &mut s.ui);
    super::register(&mut s);
    crate::live::start(s);
    let at = computed(|| crate::live::read(|s| format!("{} of {} tabs", s.nav.route().path(), s.nav.tabs().len())));
    app_window().id("main").content(move || view().flex_1().child(text(move || SharedString::from(at.get()))).child(crate::page::page(id.clone())))
}

/// The page of the object `id` in `vault`.
fn app(vault: &Arc<Vault>, id: &str) -> Headless {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let own = std::env::temp_dir().join(format!("roostr-views-{}.json", std::process::id()));
        // SAFETY: every test here starts by this, before anything reads the environment.
        unsafe { std::env::set_var("ROOSTR_UI_STATE", own) };
    });
    let (vault, id) = (vault.clone(), id.to_owned());
    let root = Root::new::<Shows>(move || {
        SHOWN.set(Some((vault.clone(), id.clone())));
        Default::default()
    });
    let mut config = EngineConfig { viewport: size(px(1200.0), px(800.0)), ..EngineConfig::new(root) };
    config.environment.os = Os::MacOs;
    Headless::start(config).unwrap()
}

#[track_caller]
fn until(app: &mut Headless, what: &str, is: impl Fn(&mut Headless) -> bool) {
    for _ in 0..200 {
        if is(app) {
            return;
        }
        app.wait(Duration::from_millis(50)).unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{what} never happened; on screen: {:?}", app.screen().texts());
}

fn collection(members: &[&str], fields: &[(&str, Value)]) -> Object {
    let mut all = vec![("collectionIds", list(members))];
    all.extend(fields.iter().cloned());
    object("view", "collection", "Things", &all)
}

fn tasks(n: usize) -> Vec<Object> {
    (0..n).map(|i| object(&format!("t{i}"), "task", &format!("Task {i}"), &[("description", words(&format!("about {i}")))])).collect()
}

#[test]
fn rows_are_picked_with_keys_and_a_dragged_box() {
    let mut objects = tasks(6);
    objects.push(collection(&["t0", "t1", "t2", "t3", "t4", "t5"], &[("viewRelations", list(&["description"]))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("Task 5").unwrap();
    app.hold_keys("mod", true).unwrap();
    app.press("text:Task 1").unwrap();
    app.wait_for("1 picked").unwrap();
    // Any cell will do.
    app.press("text:about 3").unwrap();
    app.wait_for("2 picked").unwrap();
    app.press("text:Task 1").unwrap();
    app.wait_for("1 picked").unwrap();
    app.hold_keys("mod", false).unwrap();
    app.hold_keys("shift", true).unwrap();
    app.press("text:Task 4").unwrap();
    app.wait_for("4 picked").unwrap();
    app.hold_keys("shift", false).unwrap();
    // A plain press lets go of them and opens nothing.
    app.press("text:Task 0").unwrap();
    app.wait_for("Layout").unwrap();

    app.press("text:Layout").unwrap();
    app.press_key("escape").unwrap();
    app.press_button("text:Task 2", None, MouseButton::Middle).unwrap();
    app.wait_for("/app of 2 tabs").unwrap();
    app.press("text:Task 0").unwrap();
    app.wait_for("/app/object/t0 of 2 tabs").unwrap();

    app.drag("text:about 2", Point::new(px(30.0), px(70.0)), DragOptions::default()).unwrap();
    app.wait_for("3 picked").unwrap();
    app.hold_keys("shift", true).unwrap();
    app.press("text:Task 5").unwrap();
    app.wait_for("4 picked").unwrap();
}

/// A store takes its time: the rows on screen can be used while they are asked for again.
#[test]
fn rows_take_presses_while_they_load() {
    let mut objects = tasks(2);
    objects.push(collection(&["t0", "t1"], &[]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("Task 1").unwrap();
    vault.stuck.store(true, std::sync::atomic::Ordering::Relaxed);
    vault.tell.lock().unwrap().as_ref().unwrap().unbounded_send(Ok(BackendEvent::Committed("t0".into()))).unwrap();
    let asked = vault.queries.lock().unwrap().len();
    until(&mut app, "asked again", |_| vault.queries.lock().unwrap().len() > asked);
    app.press("label:Pick Task 1").unwrap();
    app.wait_for("1 picked").unwrap();
}

#[test]
fn a_cell_changes_and_its_neighbour_can_still_be_picked() {
    let mut objects = tasks(2);
    objects.push(collection(&["t0", "t1"], &[("viewRelations", list(&["description"]))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("Task 1").unwrap();
    app.press("label:Description of Task 0").unwrap();
    app.type_text("label:Description", " more").unwrap();
    app.press("label:Description of Task 1").unwrap();
    until(&mut app, "saved", |_| vault.field("t0", "description") == Some(words("about 0 more")));
    app.press("label:Pick Task 0").unwrap();
    app.press("label:Pick Task 1").unwrap();
    app.wait_for("2 picked").unwrap();
}

#[test]
fn a_task_is_ticked_before_its_name_and_a_locked_tool_is_only_read() {
    let mut objects = tasks(1);
    let tool = |id: &str, name: &str, runtime: &str| {
        object(id, "tool", name, &[("tool_builtin", Value::bool(true)), ("tool_runtime", words(runtime)), ("description", words(&format!("{name} code")))])
    };
    objects.extend([tool("shut", "Shell", "shell"), tool("open", "Mine", "object")]);
    objects.push(collection(&["t0", "shut", "open"], &[("viewRelations", list(&["description", "done"]))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("Shell").unwrap();
    app.press("label:Task 0 is done").unwrap();
    until(&mut app, "ticked", |_| vault.field("t0", "done") == Some(Value::bool(true)));
    // Another device unticks it.
    vault.objects.lock().unwrap()[0].fields.remove("done");
    vault.objects.lock().unwrap()[0].updated_at += 1;
    vault.tell.lock().unwrap().as_ref().unwrap().unbounded_send(Ok(BackendEvent::Committed("t0".into()))).unwrap();
    until(&mut app, "unticked", |app| !app.shows("✓"));
    app.press("label:Description of Mine").unwrap();
    assert!(app.press("label:Description of Shell").is_err(), "a locked tool's cells are not editable");
}

#[test]
fn a_new_row_is_named_in_place() {
    let vault = Arc::new(Vault::holding(vec![collection(&[], &[])]));
    let mut app = app(&vault, "view");
    app.wait_for("Nothing in this collection yet. Add objects, or make a new one.").unwrap();
    app.press("text:New").unwrap();
    app.type_text("label:New object's name", "First\n").unwrap();
    app.wait_for("1 object").unwrap();
    // The line is ready for the next.
    app.type_text("label:New object's name", "Second\n").unwrap();
    app.wait_for("2 objects").unwrap();
    let names: Vec<_> = vault.objects.lock().unwrap().iter().skip(1).map(|o| o.field_str("name").to_owned()).collect();
    assert_eq!(names, ["First", "Second"]);
    let members = roostr_views::config::member_ids(&vault.objects.lock().unwrap()[0].fields);
    assert_eq!(members, ["made-1", "made-2"]);
    app.wait_for("Things").unwrap();
    app.press("label:New object's name").unwrap();
    app.press_key("escape").unwrap();
    app.wait_for("+ New object").unwrap();
}

#[test]
fn objects_the_space_has_are_added_to_a_collection() {
    let mut objects = tasks(3);
    objects.push(object("kind", "type", "Task type", &[]));
    objects.push(collection(&["t0"], &[]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("1 object").unwrap();
    app.press("text:+ Add object").unwrap();
    app.wait_for("Task 2").unwrap();
    assert!(!app.shows("Task type"), "a type is not a record");
    app.press("text:Task 2").unwrap();
    app.wait_for("2 objects").unwrap();
    assert_eq!(vault.field("view", "collectionIds"), Some(list(&["t0", "t2"])));
}

#[test]
fn a_query_says_what_it_shows_and_can_show_something_else() {
    let mut objects = tasks(2);
    objects.push(object("n", "note", "A note", &[]));
    let kind = |id: &str, key: &str, name: &str| object(id, "type", name, &[("key", words(key))]);
    objects.extend([kind("type-task", "task", "Task"), kind("type-note", "note", "Note")]);
    objects.push(object("view", "query", "Things", &[("setOf", list(&["task"]))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("2 objects").unwrap();
    app.press("text:Task >> nth=0").unwrap();
    app.wait_for("What this query shows").unwrap();
    app.press("text:Note").unwrap();
    app.wait_for("3 objects").unwrap();
    assert_eq!(vault.field("view", "setOf"), Some(list(&["task", "note"])));
    app.press("label:Stop showing Task").unwrap();
    app.wait_for("1 object").unwrap();
    assert_eq!(vault.field("view", "setOf"), Some(list(&["note"])));
}

#[test]
fn a_column_is_added_made_and_reached_with_the_arrows() {
    let mut objects = tasks(1);
    let wide = |key: &str| Value::map([("key".to_owned(), words(key)), ("width".to_owned(), Value::int(600))].into());
    objects.push(collection(&["t0"], &[("viewRelations", Value::values(vec![wide("description"), wide("due"), wide("type")]))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("about 0").unwrap();
    let x = |app: &mut Headless| {
        app.screen().layout("text:Due").unwrap().unwrap().bounds.origin.x.0
    };
    let before = x(&mut app);
    app.hover("label:Description of Task 0").unwrap();
    app.press_key("right").unwrap();
    until(&mut app, "scrolled right", |app| x(app) < before);
    app.press_key("left").unwrap();
    until(&mut app, "scrolled back", |app| x(app) == before);

    app.press("label:Add column").unwrap();
    app.type_text("label:Search", "Done\n").unwrap();
    until(&mut app, "added", |_| roostr_views::config::visible_keys(&vault.objects.lock().unwrap()[1].fields).contains(&"done".into()));
    app.press_key("escape").unwrap();
    app.press("label:Add column").unwrap();
    app.type_text("label:Search", "Size").unwrap();
    app.press("text:+ New property “Size”").unwrap();
    app.press("text:Number").unwrap();
    until(&mut app, "made and added", |_| roostr_views::config::visible_keys(&vault.objects.lock().unwrap()[1].fields).contains(&"size".into()));
}

#[test]
fn a_part_of_the_account_gets_what_a_view_shows() {
    let mut lite = Vault::holding(vec![object("view", "query", "Things", &[])]);
    lite.lite = Some(Mutex::default());
    let vault = Arc::new(lite);
    let mut shown = app(&vault, "view");
    shown.wait_for("Showing what this device holds").unwrap();
    let got = |vault: &Arc<Vault>| vault.lite.as_ref().unwrap().lock().unwrap().clone();
    until(&mut shown, "the space asked for", |_| got(&vault).contains(&SPACE.to_owned()));

    let mut lite = Vault::holding(vec![collection(&["far"], &[])]);
    lite.lite = Some(Mutex::default());
    let vault = Arc::new(lite);
    let mut shown = app(&vault, "view");
    until(&mut shown, "the members asked for", |_| got(&vault).contains(&"far".to_owned()));
    // What can be added is the whole space's.
    assert!(!got(&vault).contains(&SPACE.to_owned()));
    shown.press("text:+ Add object").unwrap();
    until(&mut shown, "the space asked for", |_| got(&vault).contains(&SPACE.to_owned()));
}

#[test]
fn a_link_s_menu_gets_the_whole_space() {
    let mut objects = tasks(1);
    objects.push(collection(&["t0"], &[("viewRelations", list(&["about"]))]));
    let mut lite = Vault::holding(objects);
    lite.lite = Some(Mutex::default());
    let vault = Arc::new(lite);
    let mut app = app(&vault, "view");
    until(&mut app, "the row", |app| app.shows("Task 0"));
    app.press("label:About of Task 0").unwrap();
    until(&mut app, "the space asked for", |_| vault.lite.as_ref().unwrap().lock().unwrap().contains(&SPACE.to_owned()));
}

#[test]
fn a_name_typed_and_left_is_an_object_too() {
    let mut objects = tasks(1);
    objects.push(collection(&["t0"], &[]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    until(&mut app, "the row", |app| app.shows("Task 0"));
    app.press("text:+ New object").unwrap();
    app.type_text("label:New object's name", "Left").unwrap();
    app.press("text:+ Add object").unwrap();
    until(&mut app, "made", |_| vault.objects.lock().unwrap().iter().any(|o| o.field_str("name") == "Left"));
    until(&mut app, "in the collection", |_| vault.field("view", "collectionIds").is_some_and(|v| v.items().len() == 2));
    app.wait(Duration::from_millis(500)).unwrap();
    assert_eq!(vault.objects.lock().unwrap().iter().filter(|o| o.field_str("name") == "Left").count(), 1);
}

#[test]
fn who_serves_a_row_is_explained_and_changed() {
    let computer = |id: &str, name: &str| object(&format!("obj-{id}"), "machine", name, &[("machine_id", words(id))]);
    let mut vault = Vault::holding(vec![
        object("t0", "task", "Task 0", &[("served_by", words("m1"))]),
        computer("m1", "Mini"),
        computer("m2", "Tower"),
        collection(&["t0"], &[("viewRelations", list(&["serving"]))]),
    ]);
    vault.serving = json!({ "t0": { "machineId": "m1", "reason": "pinned-uncapable", "skills": ["browser"], "candidates": [] } })
        .as_object().unwrap().clone().into_iter().collect();
    let vault = Arc::new(vault);
    let mut app = app(&vault, "view");
    app.wait_for("Mini").unwrap();
    app.hover("text:Mini").unwrap();
    app.wait_for("pinned to Mini, which lacks browser").unwrap();
    app.press("label:Served by of Task 0").unwrap();
    app.wait_for("Search…").unwrap();
    app.wait_for("pinned to Mini, which lacks browser").unwrap();
    app.press("text:Tower").unwrap();
    until(&mut app, "served elsewhere", |_| vault.field("t0", "served_by") == Some(words("m2")));
}

#[test]
fn cards_have_a_menu_and_a_signed_out_login_its_repair() {
    let mut objects = tasks(2);
    objects.push(object("login", "credential", "Shop", &[("status", words("needs_login")), ("error", words("Signed out of Shop"))]));
    let shown = Value::values(vec![Value::map([("key".to_owned(), words("error"))].into())]);
    objects.push(collection(&["t0", "t1", "login"], &[("viewType", words("gallery")), ("viewRelations", shown)]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("Task 1").unwrap();
    app.press_button("text:Task 0", None, MouseButton::Middle).unwrap();
    app.wait_for("/app of 2 tabs").unwrap();
    app.right_click("text:Task 1").unwrap();
    app.wait_for("Open in new tab").unwrap();
    app.press("text:Remove from this collection").unwrap();
    until(&mut app, "taken out", |_| vault.field("view", "collectionIds") == Some(list(&["t0", "login"])));
    until(&mut app, "its card gone", |app| !app.shows("Task 1"));
    app.press("text:Signed out of Shop").unwrap();
    until(&mut app, "its repair", |app| app.shows("Shop · needs login"));
}

#[test]
fn rules_change_in_place() {
    let sort = json!({ "valuesValue": { "items": [{ "mapValue": { "entries": {
        "key": { "stringValue": "due" }, "type": { "stringValue": "asc" }, "empty": { "stringValue": "end" } } } }] } });
    let rule = json!({ "valuesValue": { "items": [{ "mapValue": { "entries": {
        "key": { "stringValue": "description" }, "condition": { "stringValue": "like" },
        "value": { "valuesValue": { "items": [{ "stringValue": "about" }] } } } } }] } });
    let value = |v: Json| serde_json::from_value::<Value>(v).unwrap();
    let mut objects = tasks(2);
    objects.push(collection(&["t0", "t1"], &[("viewSorts", value(sort)), ("viewFilters", value(rule))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    let fields = || vault.objects.lock().unwrap()[2].fields.clone();
    app.wait_for("Sort 1").unwrap();
    app.press("text:Sort 1").unwrap();
    app.press("text:Empty last").unwrap();
    until(&mut app, "empties first", |_| {
        vault.queries.lock().unwrap().iter().any(|q| q["sorts"][0]["emptyPlacement"] == "start")
    });
    app.press("text:Due").unwrap();
    app.type_text("label:Search", "Name\n").unwrap();
    until(&mut app, "sorted by name", |_| {
        let sorts = roostr_views::config::parse_sorts(&fields());
        sorts.len() == 1 && sorts[0].key == "name" && sorts[0].empty_start
    });
    app.press_key("escape").unwrap();
    app.press("text:Filter 1").unwrap();
    app.press("text:Description").unwrap();
    app.type_text("label:Search", "Done\n").unwrap();
    until(&mut app, "filtered by done", |_| {
        let rules = roostr_views::config::parse_filters(&fields());
        rules.len() == 1 && rules[0].key == "done" && rules[0].condition == "equal" && rules[0].value.is_empty()
    });
}

#[test]
fn a_type_has_its_templates_and_new_starts_with_one() {
    let mut objects = tasks(1);
    objects.push(object("kind", "type", "Task", &[("key", words("task"))]));
    objects.push(object("tpl", "template", "Weekly", &[("target_type", words("kind"))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "kind");
    app.wait_for("Templates 1").unwrap();
    app.press("text:Templates 1").unwrap();
    app.press("label:Start new objects as this one").unwrap();
    until(&mut app, "the usual one", |_| vault.field("kind", "default_template_id") == Some(words("tpl")));
    app.press("label:Duplicate this template").unwrap();
    app.wait_for("Weekly copy").unwrap();
    app.press("text:🗑 >> nth=0").unwrap();
    app.press("text:Delete?").unwrap();
    until(&mut app, "deleted", |_| vault.changes.lock().unwrap().iter().any(|(what, p)| what == "delete" && p["object_id"] == "tpl"));
    app.press_key("escape").unwrap();
    app.press("label:New from a template").unwrap();
    app.wait_for("Blank").unwrap();
    app.press("text:Blank").unwrap();
    until(&mut app, "made", |_| vault.objects.lock().unwrap().iter().filter(|o| o.type_key == "task").count() == 2);
}

/// A change elsewhere in the state must not draw the rows again, however many there are.
#[test]
fn many_rows_stay_as_they_are_drawn() {
    let mut objects = tasks(600);
    let ids: Vec<String> = (0..600).map(|i| format!("t{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    objects.push(collection(&ids, &[("viewRelations", list(&["description", "due", "done", "type", "updatedAt"]))]));
    objects.push(object("other", "note", "Elsewhere", &[]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("600 objects").unwrap();
    app.wait(Duration::from_secs(2)).unwrap();
    let before = app.work_counts().unwrap();
    for _ in 0..5 {
        let tell = vault.tell.lock().unwrap().clone().unwrap();
        tell.unbounded_send(Ok(BackendEvent::Committed("other".into()))).unwrap();
        app.wait(Duration::from_millis(700)).unwrap();
    }
    let done = app.work_counts().unwrap().since(before);
    assert!(done.ops < 100, "{done:?}");
    vault.objects.lock().unwrap()[3].fields.insert("name".into(), words("Renamed"));
    vault.tell.lock().unwrap().as_ref().unwrap().unbounded_send(Ok(BackendEvent::Committed("t3".into()))).unwrap();
    app.wait_for("Renamed").unwrap();
}

#[test]
fn the_titles_follow_the_columns() {
    let mut objects = tasks(1);
    objects.push(collection(&["t0"], &[("viewRelations", list(&["due", "description", "done"]))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("Due").unwrap();
    vault.objects.lock().unwrap()[1].fields.insert("viewRelations".into(), list(&["description", "done"]));
    vault.objects.lock().unwrap()[1].updated_at += 1;
    vault.tell.lock().unwrap().as_ref().unwrap().unbounded_send(Ok(BackendEvent::Committed("view".into()))).unwrap();
    until(&mut app, "titles", |app| !app.shows("Due") && app.shows("Description") && app.shows("Done"));
}

#[test]
fn a_view_s_tools_fit_a_phone() {
    let mut objects = tasks(1);
    objects.push(object("view", "query", "Things", &[("setOf", list(&["task"]))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("New").unwrap();
    app.set_viewport(size(px(390.0), px(800.0))).unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    let fits = |what: &str| {
        let b = app.screen().layout(what).unwrap().unwrap().bounds;
        assert!(b.origin.x.0 >= 0.0 && b.origin.x.0 + b.size.width.0 <= 390.0, "{what}: {b:?}");
    };
    fits("text:New");
    fits("text:Properties");
    fits("label:Add column");
    for (open, inside) in [("text:Sort", "text:+ Add sort"), ("text:Filter", "text:+ Add filter")] {
        app.press(open).unwrap();
        app.wait_for(inside).unwrap();
        let b = app.screen().layout(inside).unwrap().unwrap().bounds;
        assert!(b.origin.x.0 >= 0.0 && b.origin.x.0 + b.size.width.0 <= 390.0, "{inside}: {b:?}");
        app.press_key("escape").unwrap();
    }
}

#[test]
fn a_filter_offers_what_its_property_links_and_a_link_opens_beside() {
    let mut objects = tasks(2);
    objects[0].fields.insert("about".into(), Value::values(vec![Value::link("n", "about")]));
    objects.push(object("n", "note", "A note", &[]));
    objects.push(object("type-note", "type", "Note", &[("key", words("note"))]));
    objects.push(collection(&["t0"], &[("viewRelations", list(&["about"]))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("A note").unwrap();
    app.hold_keys("mod", true).unwrap();
    app.press("role:link[📝 A note]").unwrap();
    app.hold_keys("mod", false).unwrap();
    app.wait_for("/app of 2 tabs").unwrap();

    app.press("text:Filter").unwrap();
    app.press("text:+ Add filter").unwrap();
    app.type_text("label:Search", "About\n").unwrap();
    until(&mut app, "the filter", |app| app.shows("Choose…"));
    app.press("text:Choose…").unwrap();
    app.type_text("label:Search", "t").unwrap();
    app.wait(Duration::from_millis(200)).unwrap();
    let seen = |app: &Headless, what: &str| app.screen().texts().iter().filter(|t| **t == what).count();
    assert_eq!(seen(&app, "A note"), 2, "in its cell and offered");
    assert_eq!(seen(&app, "Task 1"), 0, "a task can't be linked there");
}

#[test]
fn a_board_makes_the_property_it_groups_by() {
    let mut objects = tasks(1);
    objects.push(collection(&["t0"], &[]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("Task 0").unwrap();
    app.press("text:Layout").unwrap();
    app.press("text:▥  Board").unwrap();
    app.wait_for("Group by").unwrap();
    app.type_text("label:Search", "Stage").unwrap();
    app.press("text:+ New tag property “Stage”").unwrap();
    until(&mut app, "grouped", |_| vault.field("view", "viewGroupKey") == Some(words("stage")));
    let changes = vault.changes.lock().unwrap();
    assert!(changes.iter().any(|(what, p)| what == "create" && p["type_key"] == "relation" && p["fields"]["format"]["stringValue"] == "tag"));
}
