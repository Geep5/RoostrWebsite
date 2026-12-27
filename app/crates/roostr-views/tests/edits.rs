//! Views changed and asked for through the store: over a fake one, and (`--ignored`) over a
//! running private one, `ROOSTR_API` its address and `ROOSTR_API_TOKEN` its token.
#![cfg(not(target_family = "wasm"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use parking_lot::Mutex;
use roostr_core::backend::{Backend, BackendEvent, JsonMap};
use roostr_core::daemon::{DaemonBackend, DaemonConfig};
use roostr_core::types::{Object, ObjectSummary, QueryResult, QueryRow, RelationDef, Settings, Space};
use roostr_core::{Fields, State, Value, views::VIEWS};
use roostr_rt::{BoxFuture, BoxStream, Task, boxed, boxed_stream};
use roostr_views::config::{Col, FilterRule, Formula, Operator, SortRule};
use roostr_views::input::ViewInput;
use roostr_views::load::Ask;
use roostr_views::known::{Known, known};
use roostr_views::query::{DataViewKind, scoped_relations};
use roostr_views::total::Total;
use roostr_views::view::{self, Change, Layout, MAIN};
use serde_json::{Value as Json, json};

/// One object, and as many records as a query asks for of `rows`.
#[derive(Default)]
struct Fake {
    object: Mutex<Object>,
    rows: Vec<QueryRow>,
    mutations: Mutex<Vec<(String, JsonMap)>>,
    queries: Mutex<Vec<Json>>,
}

struct Handle(Arc<Fake>);

fn ready<T: Send + 'static>(value: T) -> BoxFuture<Result<T>> {
    boxed(std::future::ready(Ok(value)))
}

impl Backend for Handle {
    fn describe(&self) -> String {
        "fake".into()
    }
    fn settings(&self) -> BoxFuture<Result<Settings>> {
        ready(Settings::default())
    }
    fn objects(&self) -> BoxFuture<Result<Vec<ObjectSummary>>> {
        ready(Vec::new())
    }
    fn object(&self, _: &str) -> BoxFuture<Result<Object>> {
        ready(self.0.object.lock().clone())
    }
    fn channels(&self) -> BoxFuture<Result<Vec<Space>>> {
        ready(Vec::new())
    }
    fn relations(&self) -> BoxFuture<Result<Vec<RelationDef>>> {
        ready(Vec::new())
    }
    fn query(&self, body: &Json) -> BoxFuture<Result<QueryResult>> {
        self.0.queries.lock().push(body.clone());
        let at = |key: &str| body[key].as_u64().map(|n| n as usize);
        let rows = self.0.rows.iter().skip(at("offset").unwrap_or(0)).take(at("limit").unwrap_or(usize::MAX));
        ready(QueryResult { total: self.0.rows.len() as u64, records: rows.cloned().collect() })
    }
    fn mutate(&self, action: &str, params: JsonMap) -> BoxFuture<Result<JsonMap>> {
        let mut object = self.0.object.lock();
        match action {
            "set_field" => {
                let key = params["key"].as_str().unwrap().to_owned();
                object.fields.insert(key, serde_json::from_value(params["value"].clone()).unwrap());
            }
            "blocks_append" => {
                let fields: Fields = serde_json::from_value(params["fields"].clone()).unwrap();
                object.fields.extend(fields);
            }
            _ => panic!("{action}"),
        }
        drop(object);
        self.0.mutations.lock().push((action.to_owned(), params));
        ready(JsonMap::new())
    }
    fn serving(&self, _: &[String]) -> BoxFuture<Result<JsonMap>> {
        ready(JsonMap::new())
    }
    fn sync_digest(&self) -> BoxFuture<Result<JsonMap>> {
        ready(JsonMap::new())
    }
    fn events(&self) -> BoxStream<Result<BackendEvent>> {
        boxed_stream(futures::stream::pending())
    }
}

/// Runs the app until `task` is done, waking when its answers come.
fn finish<T: 'static>(s: &mut State, task: Task<Result<T>>) -> T {
    let (wake, woken) = std::sync::mpsc::channel();
    s.rt.set_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    let done = std::rc::Rc::new(std::cell::RefCell::new(None));
    let into = done.clone();
    s.rt.spawn(async move |_| *into.borrow_mut() = Some(task.await)).detach();
    let give_up = Instant::now() + Duration::from_secs(20);
    loop {
        let rt = s.rt.clone();
        rt.run(s);
        if let Some(result) = done.borrow_mut().take() {
            return result.unwrap();
        }
        assert!(Instant::now() < give_up, "never answered");
        // An answer that came before the waker was set woke nobody.
        let _ = woken.recv_timeout(Duration::from_millis(50));
    }
}

/// Every view but the first is in one field. Changes made one right after another each start
/// from the one before, though the object on screen is still the old one.
#[test]
fn quick_changes_don_t_undo_each_other() {
    let fake = Arc::new(Fake::default());
    let mut s = State::new(Arc::new(Handle(fake.clone())), None);
    let (id, writes) = view::add(&Fields::new(), MAIN, "Second", Layout::Table, &[], &Known::default());
    let made = view::edit("q", move |_| writes, &mut s);
    finish(&mut s, made);
    let set = |s: &mut State, id: &str, change: Change| {
        let id = id.to_owned();
        view::edit("q", move |fields| view::change(fields, &id, &[change]), s)
    };
    // The task of the first is dropped: the change is made all the same.
    drop(set(&mut s, &id, Change::Layout(Layout::List)));
    drop(set(&mut s, MAIN, Change::Wrap(true)));
    let second = id.clone();
    drop(view::edit("q", move |fields| view::move_to(fields, &second, 0), &mut s));
    let last = set(&mut s, &id, Change::PageLimit(20));
    finish(&mut s, last);

    let fields = fake.object.lock().fields.clone();
    let all = view::views(&fields);
    assert_eq!((all[0].id.as_str(), all[0].layout, all[0].page_limit), (id.as_str(), Layout::List, 20));
    assert!(!all[0].wrap && all[1].wrap);
    let actions: Vec<String> = fake.mutations.lock().iter().map(|(what, _)| what.clone()).collect();
    assert_eq!(actions, ["set_field", "set_field", "set_field", "blocks_append", "set_field"], "a move is one change");
}

/// A total is of every record, not of the page on screen, and asks for no more than it needs.
#[test]
fn totals_are_of_every_record() {
    let row = |n: i64| QueryRow { id: format!("r{n}"), fields: [("n".to_owned(), Value::int(n))].into(), ..QueryRow::default() };
    let fake = Arc::new(Fake { rows: (1..=1200).map(row).collect(), ..Fake::default() });
    let mut s = State::new(Arc::new(Handle(fake.clone())), None);
    let input = ViewInput { body: Some(json!({ "filters": [], "servingFilters": [] })), ..ViewInput::default() };
    let ask = Ask::new(&input, &["n".into()], None).unwrap();
    let relations = [RelationDef { key: "n".into(), format: "number".into(), ..RelationDef::default() }];
    let col = |key: &str, formula| Col { formula, ..Col::new(key) };

    let (count, none) = (col("name", Formula::Count), col("n", Formula::None));
    let asked = ask.totals(&[&count, &none], &relations, &mut s);
    assert_eq!(finish(&mut s, asked), [("name".to_owned(), Total::Number(1200.))].into());
    assert_eq!(fake.queries.lock().last().unwrap()["limit"], 0, "a count needs no records");

    let sum = col("n", Formula::Sum);
    let asked = ask.totals(&[&count, &sum], &relations, &mut s);
    let totals = finish(&mut s, asked);
    assert_eq!((&totals["name"], &totals["n"]), (&Total::Number(1200.), &Total::Number(720_600.)));
    assert_eq!(fake.queries.lock().last().unwrap()["fields"], json!(["name", "n"]));
}

/// The whole way: views kept by a real store in one change each, and its engine answering a
/// view's groups, quick options, select order and totals.
#[test]
#[ignore = "needs a running private store"]
fn a_store_keeps_views_and_answers_them() {
    let config = DaemonConfig::from_env().unwrap();
    assert!(!config.base_url.ends_with(":7333"), "that is a person's own store");
    let mut s = State::new(Arc::new(DaemonBackend::new(config)), None);
    let spaces = finish_bg(&mut s, |b| b.channels());
    let space = spaces[0].id.clone();
    let kind = format!("throwaway_{}", std::process::id());
    let text = |t: &str| Value::string(t);
    let mut ids = Vec::new();
    let mut make = |s: &mut State, name: &str, type_key: &str, mut fields: Fields| {
        fields.insert("channel".into(), text(&space));
        let task = roostr_core::api::note::create(name, Some(type_key), Some(fields), s);
        ids.push(finish(s, task));
        ids.last().unwrap().clone()
    };
    let option = |t: &str, at: &str| {
        Value::map([("id", t), ("text", t), ("orderId", at)].map(|(k, v)| (k.to_owned(), text(v))).into())
    };
    for (key, format) in [("stage", "status"), ("when", "date"), ("cost", "number")] {
        let options = if key == "stage" { vec![option("Todo", "0"), option("Doing", "1"), option("Done", "2")] } else { vec![] };
        let def = [("key", text(&format!("{kind}_{key}"))), ("format", text(format)), ("options", Value::values(options))];
        make(&mut s, key, "relation", def.map(|(k, v)| (k.to_owned(), v)).into());
    }
    let prop = |key: &str| format!("{kind}_{key}");
    let now = roostr_views::config::now_ms();
    let record = |stage: &str, when: i64, cost: i64| -> Fields {
        [(prop("stage"), text(stage)), (prop("when"), Value::int(when)), (prop("cost"), Value::int(cost))].into()
    };
    let last_year = now - 370 * 86_400_000;
    make(&mut s, "a", &kind, record("Done", now, 1));
    make(&mut s, "b", &kind, record("Todo", now, 2));
    make(&mut s, "c", &kind, record("Doing", last_year, 4));
    make(&mut s, "d", &kind, record("Todo", last_year, 8));
    let query = make(&mut s, "Q", "query", [("setOf".to_owned(), Value::values(vec![text(&kind)]))].into());
    s.store.refresh_all();
    let give_up = Instant::now() + Duration::from_secs(20);
    while !s.store.relations.iter().any(|r| r.key == prop("cost")) {
        assert!(Instant::now() < give_up, "the properties never came");
        finish(&mut s, Task::ready(Ok(())));
        std::thread::yield_now();
    }

    let relations: Vec<RelationDef> = s.store.relations.iter().filter(|r| r.key.starts_with(&kind)).cloned().collect();
    let fetch = |s: &mut State| {
        let task = s.store.fetch_object(&query);
        Arc::new(finish(s, task))
    };
    let looked = known(&fetch(&mut s), Layout::Kanban, &relations, &mut s);
    let looked = s.rt.spawn(async move |_| Ok(looked.await));
    let looked = finish(&mut s, looked);
    let (id, writes) = view::add(&fetch(&mut s).fields, MAIN, "Mine", Layout::Kanban, &relations, &looked);
    let added = view::edit(&query, move |_| writes, &mut s);
    finish(&mut s, added);
    // This year's, or those that cost more than 5 and are still to do.
    let rule = |key: &str, condition: &str, quick: &str, value: &[&str]| FilterRule {
        key: prop(key),
        condition: condition.into(),
        quick_option: quick.into(),
        value: value.iter().map(|v| (*v).to_owned()).collect(),
        ..FilterRule::default()
    };
    let dear = FilterRule::group(Operator::And, vec![rule("cost", "greater", "", &["5"]), rule("stage", "in", "", &["Todo"])]);
    let unfinished = rule("stage", "in", "", &[]);
    let either = FilterRule::group(Operator::Or, vec![rule("when", "in", "currentYear", &[]), dear, unfinished]);
    let sort = |key: &str, desc| SortRule { key: prop(key), desc, empty_start: false };
    let cost = Col { formula: Formula::Sum, ..Col::new(prop("cost")) };
    let changes = vec![
        Change::Filters(vec![either]),
        Change::Sorts(vec![sort("stage", false), sort("cost", true)]),
        Change::Columns(vec![cost.clone()], Col { width: 0., ..Col::new("name") }),
    ];
    let of = id.clone();
    let changed = view::edit(&query, move |fields| view::change(fields, &of, &changes), &mut s);
    finish(&mut s, changed);

    let answered = |s: &mut State, object: Arc<Object>| {
        let shown = view::shown(&object, &id);
        let defs = scoped_relations(s, &shown);
        let input = ViewInput::new(&shown, DataViewKind::Query, "", &defs, s);
        let ask = Ask::new(&input, &[], None).unwrap();
        // One on the page; the total is of all of them.
        let page = ask.load(0, 1, s);
        assert_eq!(finish(s, page).rows.len(), 1);
        let totals = ask.totals(&[&cost], &defs, s);
        let total = finish(s, totals).remove(&cost.key);
        let rows = ask.load(0, 100, s);
        let names: Vec<String> = finish(s, rows).rows.iter().map(|r| r.fields["name"].as_str().unwrap().to_owned()).collect();
        (names.join(""), total)
    };
    let object = fetch(&mut s);
    assert!(!object.fields.contains_key("viewFilters"), "the first view is untouched");
    // Todo before Done, the dearer first.
    assert_eq!(answered(&mut s, object), ("dba".to_owned(), Some(Total::Number(11.))));

    let of = id.clone();
    let moved = view::edit(&query, move |fields| view::move_to(fields, &of, 0), &mut s);
    finish(&mut s, moved);
    let object = fetch(&mut s);
    assert_eq!(object.field_str("viewType"), "kanban");
    assert_eq!(object.field_str("viewGroupKey"), prop("stage"));
    assert_eq!(object.fields[VIEWS].items().len(), 2);
    assert_eq!(answered(&mut s, object), ("dba".to_owned(), Some(Total::Number(11.))));
    let gone = roostr_core::api::note::vanish(&ids, &mut s);
    finish(&mut s, gone);
}

fn finish_bg<T: Send + 'static>(s: &mut State, f: impl FnOnce(&dyn Backend) -> BoxFuture<Result<T>>) -> T {
    let task = s.rt.background(f(&*s.store.backend()));
    finish(s, task)
}
