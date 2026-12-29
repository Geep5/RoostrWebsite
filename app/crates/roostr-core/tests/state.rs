//! The store's async paths and the State's event dispatch, over a fake
//! backend whose object fetches and collection refreshes the test answers
//! by hand, on roostr-rt's virtual clock (no sleeps).
#![cfg(not(target_family = "wasm"))]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use futures::channel::{mpsc, oneshot};
use parking_lot::Mutex;
use roostr_core::backend::{Backend, BackendEvent, JsonMap};
use roostr_core::nav::{self, Route};
use roostr_core::store::USER_PREFS_ID;
use roostr_core::types::{
    Object, ObjectSummary, QueryResult, RelationDef, Settings, Space, SyncPhase, SyncStatus,
};
use roostr_core::{ObjectSlot, State, StoreEvent};
use roostr_rt::{BoxFuture, BoxStream, boxed, boxed_stream};
use serde_json::json;

/// The store's commit throttle and reconnect wait (store.rs).
const THROTTLE: Duration = Duration::from_millis(800);
const RECONNECT: Duration = Duration::from_secs(2);

/// An object fetch: the id, and where its answer goes until it is sent.
type Fetch = (String, Option<oneshot::Sender<Result<Object>>>);

#[derive(Default)]
struct Fake {
    /// Object fetches in call order, each waiting for the test's answer.
    fetches: Mutex<Vec<Fetch>>,
    /// Collection refreshes started (`objects` calls).
    refreshes: AtomicUsize,
    /// Hold refreshes until [`Fake::release_refreshes`].
    hold_refreshes: AtomicBool,
    held_refreshes: Mutex<Vec<oneshot::Sender<()>>>,
    /// One sender per commit-stream connection.
    streams: Mutex<Vec<mpsc::UnboundedSender<Result<BackendEvent>>>>,
    mutations: AtomicUsize,
    /// Refuse every mutation.
    refuse: AtomicBool,
    /// When the object `asks` tagged this person, as a query lists it.
    tagged: Mutex<Option<i64>>,
    /// Report sync status, as the replica does.
    reports_status: AtomicBool,
}

impl Fake {
    fn fetches_of(&self, id: &str) -> usize {
        self.fetches.lock().iter().filter(|(i, _)| i == id).count()
    }

    /// Answer the oldest unanswered fetch of `id` with an object whose `rev` is `rev`.
    fn answer(&self, id: &str, rev: i64) {
        let mut fetches = self.fetches.lock();
        let (_, tx) = fetches
            .iter_mut()
            .find(|(i, tx)| i == id && tx.is_some())
            .unwrap_or_else(|| panic!("no fetch of {id} waiting"));
        let object = Object {
            id: id.to_string(),
            updated_at: rev,
            ..Object::default()
        };
        let _ = tx.take().expect("unanswered").send(Ok(object));
    }

    fn release_refreshes(&self) {
        for tx in self.held_refreshes.lock().drain(..) {
            let _ = tx.send(());
        }
    }

    fn send(&self, event: Result<BackendEvent>) {
        self.streams
            .lock()
            .last()
            .expect("a stream is open")
            .unbounded_send(event)
            .expect("the store reads its stream");
    }

    fn commit(&self, id: &str) {
        self.send(Ok(BackendEvent::Committed(id.to_string())));
    }
}

/// The store's handle on the fake.
struct Handle(Arc<Fake>);

impl Backend for Handle {

    fn reports_sync_status(&self) -> bool {
        self.0.reports_status.load(Ordering::SeqCst)
    }

    fn settings(&self) -> BoxFuture<Result<Settings>> {
        boxed(async {
            Ok(Settings {
                has_key: true,
                author_id: "me".into(),
                ..Settings::default()
            })
        })
    }

    fn objects(&self) -> BoxFuture<Result<Vec<ObjectSummary>>> {
        self.0.refreshes.fetch_add(1, Ordering::SeqCst);
        if !self.0.hold_refreshes.load(Ordering::SeqCst) {
            return boxed(async { Ok(Vec::new()) });
        }
        let (tx, rx) = oneshot::channel();
        self.0.held_refreshes.lock().push(tx);
        boxed(async move {
            rx.await.map_err(|_| anyhow!("refresh dropped"))?;
            Ok(Vec::new())
        })
    }

    fn object(&self, id: &str) -> BoxFuture<Result<Object>> {
        if id == USER_PREFS_ID {
            return boxed(async { Err(anyhow!("no preferences")) });
        }
        let (tx, rx) = oneshot::channel();
        self.0.fetches.lock().push((id.to_string(), Some(tx)));
        boxed(async move { rx.await.map_err(|_| anyhow!("fetch dropped"))? })
    }

    fn channels(&self) -> BoxFuture<Result<Vec<Space>>> {
        boxed(async { Ok(Vec::new()) })
    }

    fn relations(&self) -> BoxFuture<Result<Vec<RelationDef>>> {
        boxed(async { Ok(Vec::new()) })
    }

    fn query(&self, body: &serde_json::Value) -> BoxFuture<Result<QueryResult>> {
        let tagged = (*self.0.tagged.lock()).filter(|_| body["filters"][0]["key"] == "tagged_people");
        let found = tagged.map(|at| {
            json!({ "total": 1, "records": [{ "id": "asks", "typeKey": "page", "fields": {
                "channel": { "stringValue": "s" },
                "tagged_people": { "mapValue": { "entries": { "me": { "intValue": at } } } },
            } }] })
        });
        boxed(async move { Ok(found.map(serde_json::from_value).transpose()?.unwrap_or_default()) })
    }

    fn mutate(&self, _action: &str, _params: JsonMap) -> BoxFuture<Result<JsonMap>> {
        self.0.mutations.fetch_add(1, Ordering::SeqCst);
        let refused = self.0.refuse.load(Ordering::SeqCst);
        boxed(async move { if refused { Err(anyhow!("refused")) } else { Ok(JsonMap::new()) } })
    }

    fn serving(&self, _object_ids: &[String]) -> BoxFuture<Result<JsonMap>> {
        boxed(async { Ok(JsonMap::new()) })
    }


    fn events(&self) -> BoxStream<Result<BackendEvent>> {
        let (tx, rx) = mpsc::unbounded();
        self.0.streams.lock().push(tx);
        boxed_stream(rx)
    }
}

/// What the listeners heard.
#[derive(Default)]
struct Heard {
    store: Vec<StoreEvent>,
    /// How often the navigator's listeners were told.
    nav: usize,
}

struct App {
    s: State,
    fake: Arc<Fake>,
    woke: Receiver<()>,
}

impl App {
    /// A connected, loaded app over a fresh fake.
    fn new() -> Self {
        static UI_STATE: Once = Once::new();
        UI_STATE.call_once(|| {
            let path = std::env::temp_dir().join(format!(
                "roostr-core-state-test-{}.json",
                std::process::id()
            ));
            // SAFETY: set once, before any test thread reads it (every test starts here).
            unsafe { std::env::set_var("ROOSTR_UI_STATE", path) };
        });
        let fake = Arc::new(Fake::default());
        let mut s = State::new(Arc::new(Handle(fake.clone())), None);
        let (tx, woke) = channel();
        let tx = Mutex::new(tx);
        s.rt.set_waker(Arc::new(move || {
            let _ = tx.lock().send(());
        }));
        s.on_store(|s, e| s.slot::<Heard>().store.push(e.clone()));
        s.on_nav(|s| s.slot::<Heard>().nav += 1);
        let mut app = App { s, fake, woke };
        app.until("the first refresh and the commit stream", |s, f| {
            s.store.loaded && f.streams.lock().len() == 1
        });
        app
    }

    /// Poll until `done`, waiting for the executor's wakes in between.
    fn until(&mut self, what: &str, done: impl Fn(&State, &Fake) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.s.poll();
            if done(&self.s, &self.fake) {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for {what}");
            let _ = self.woke.recv_timeout(left);
        }
    }

    fn heard(&mut self) -> &mut Heard {
        self.s.slot::<Heard>()
    }

    fn committed(&mut self, n: usize) {
        self.until("the commits", |s, _| {
            s.get::<Heard>().map_or(0, |h| {
                h.store
                    .iter()
                    .filter(|e| matches!(e, StoreEvent::Committed(_)))
                    .count()
            }) >= n
        });
    }

    fn rev(&self, id: &str) -> Option<i64> {
        match self.s.store.object_slot(id) {
            Some(ObjectSlot::Ready(object)) => Some(object.updated_at),
            _ => None,
        }
    }
}

#[test]
fn another_account_starts_with_nothing_of_the_one_before() {
    let mut app = App::new();
    app.s.nav.use_space("theirs", &mut app.s.ui);
    app.s.nav.navigate(Route::Object("secret".into()), &mut app.s.ui);
    app.s.start_over();
    assert!(!app.s.store.loaded);
    assert_eq!((app.s.nav.space(), app.s.nav.route()), ("", &Route::Home));
    assert!(!app.s.nav.can_go_back());
    assert_eq!(roostr_core::Navigator::remembered_space(&app.s.ui), None);
    app.until("the new account", |s, _| s.store.loaded);
    app.s.nav.use_space("theirs", &mut app.s.ui);
    assert_eq!(app.s.nav.route(), &Route::Home, "no tab of it is kept");
}

/// Answers the fetch of `asks` as tagged at `at`.
fn answer_tagged(fake: &Fake, at: i64) {
    let mut fetches = fake.fetches.lock();
    let (_, tx) = fetches.iter_mut().find(|(i, tx)| i == "asks" && tx.is_some()).expect("a fetch waits");
    let object = serde_json::from_value(json!({ "id": "asks", "fields": {
        "tagged_people": { "mapValue": { "entries": { "me": { "intValue": at } } } },
    } }));
    let _ = tx.take().expect("unanswered").send(Ok(object.expect("an object")));
}

#[test]
fn a_tag_read_here_stays_gone_and_is_written_once() {
    let mut app = App::new();
    let refresh = |app: &mut App| {
        app.s.slot::<Heard>().store.clear();
        app.s.store.refresh_all();
        app.until("a refresh", |s, _| {
            s.get::<Heard>().is_some_and(|h| h.store.contains(&StoreEvent::Refreshed))
        });
    };
    *app.fake.tagged.lock() = Some(1);
    refresh(&mut app);
    assert_eq!(app.s.store.tags_in("s").count(), 1);

    // Gone at once, also while refreshes still list it.
    app.s.store.read_tag("asks");
    assert!(!app.s.store.is_tagged("asks"));
    refresh(&mut app);
    app.s.store.read_tag("asks");
    assert!(!app.s.store.is_tagged("asks"));
    answer_tagged(&app.fake, 1);
    app.until("the write", |_, f| f.mutations.load(Ordering::SeqCst) == 1);
    assert_eq!(app.fake.fetches_of("asks"), 1);

    // Another one is not read. It was tagged once more by the time it is written: that stays.
    *app.fake.tagged.lock() = Some(2);
    refresh(&mut app);
    assert!(app.s.store.is_tagged("asks"));
    app.s.store.read_tag("asks");
    app.until("the fetch", |_, f| f.fetches_of("asks") == 2);
    answer_tagged(&app.fake, 3);
    *app.fake.tagged.lock() = Some(3);
    refresh(&mut app);
    assert!(app.s.store.is_tagged("asks"));
    assert_eq!(app.fake.mutations.load(Ordering::SeqCst), 1);

    // One that couldn't be written is back.
    app.fake.refuse.store(true, Ordering::SeqCst);
    app.s.store.read_tag("asks");
    app.until("the fetch", |_, f| f.fetches_of("asks") == 3);
    answer_tagged(&app.fake, 3);
    app.until("the tag", |s, _| s.store.is_tagged("asks"));
}

#[test]
fn a_commit_mid_fetch_fetches_once_more_after_it() {
    let mut app = App::new();
    app.s.store.ensure_object("a");
    assert!(matches!(
        app.s.store.object_slot("a"),
        Some(ObjectSlot::Loading)
    ));
    app.until("the first fetch", |_, f| f.fetches_of("a") == 1);
    // Two commits land while it is in flight: one more fetch, not two.
    app.fake.commit("a");
    app.fake.commit("a");
    app.committed(2);
    assert_eq!(app.fake.fetches_of("a"), 1);
    app.fake.answer("a", 1);
    app.until("the queued fetch", |_, f| f.fetches_of("a") == 2);
    assert_eq!(app.rev("a"), Some(1), "the first answer shows meanwhile");
    app.fake.answer("a", 2);
    app.until(
        "the second answer",
        |s, _| matches!(s.store.object_slot("a"), Some(ObjectSlot::Ready(o)) if o.updated_at == 2),
    );
    app.s.poll();
    assert_eq!(app.fake.fetches_of("a"), 2);
}

#[test]
fn commits_refresh_the_collections_once_per_throttle_window() {
    let mut app = App::new();
    assert_eq!(app.fake.refreshes.load(Ordering::SeqCst), 1);
    for id in ["x", "y", "z"] {
        app.fake.commit(id);
    }
    app.committed(3);
    // Uncached objects are not fetched; the refresh waits for the throttle.
    assert_eq!(app.fake.fetches.lock().len(), 0);
    assert_eq!(app.fake.refreshes.load(Ordering::SeqCst), 1);
    app.s.rt.advance(THROTTLE);
    app.until("the throttled refresh", |_, f| {
        f.refreshes.load(Ordering::SeqCst) == 2
    });
    app.until("its answer", |s, _| {
        s.get::<Heard>()
            .is_some_and(|h| h.store.last() == Some(&StoreEvent::Refreshed))
    });
    app.s.rt.advance(THROTTLE);
    app.s.poll();
    assert_eq!(app.fake.refreshes.load(Ordering::SeqCst), 2);
}

#[test]
fn a_commit_during_a_refresh_queues_exactly_one_more() {
    let mut app = App::new();
    app.fake.hold_refreshes.store(true, Ordering::SeqCst);
    app.fake.commit("x");
    app.committed(1);
    app.s.rt.advance(THROTTLE);
    app.until("a refresh in flight", |_, f| {
        f.refreshes.load(Ordering::SeqCst) == 2
    });
    // Two more commits while it runs: their refresh waits for it.
    app.fake.commit("y");
    app.fake.commit("z");
    app.committed(3);
    app.s.rt.advance(THROTTLE);
    app.s.poll();
    assert_eq!(app.fake.refreshes.load(Ordering::SeqCst), 2);
    app.fake.hold_refreshes.store(false, Ordering::SeqCst);
    app.fake.release_refreshes();
    app.until("the running refresh's answer", |s, _| {
        // The first refresh's answer came in `App::new`.
        s.get::<Heard>().is_some_and(|h| {
            h.store
                .iter()
                .filter(|e| **e == StoreEvent::Refreshed)
                .count()
                == 2
        })
    });
    assert_eq!(app.fake.refreshes.load(Ordering::SeqCst), 2);
    app.s.rt.advance(THROTTLE);
    app.until("the queued refresh", |_, f| {
        f.refreshes.load(Ordering::SeqCst) == 3
    });
    app.s.rt.advance(THROTTLE);
    app.s.poll();
    assert_eq!(app.fake.refreshes.load(Ordering::SeqCst), 3);
}

#[test]
fn bootstrapped_waits_for_a_refresh_that_started_after_it() {
    let mut app = App::new();
    app.fake.reports_status.store(true, Ordering::SeqCst);
    app.fake.hold_refreshes.store(true, Ordering::SeqCst);
    app.fake.send(Ok(BackendEvent::Status(SyncStatus {
        phase: SyncPhase::Live,
        bootstrapped: true,
        ..SyncStatus::default()
    })));
    app.until("the held refresh", |_, f| {
        f.refreshes.load(Ordering::SeqCst) == 2
    });
    assert_eq!(app.s.store.status.phase, SyncPhase::Live);
    assert!(
        !app.s.store.status.bootstrapped,
        "held until the refresh lands"
    );
    app.fake.release_refreshes();
    app.until("bootstrapped", |s, _| s.store.status.bootstrapped);
}

#[test]
fn without_sync_status_the_first_refresh_after_hello_bootstraps() {
    let mut app = App::new();
    app.fake.hold_refreshes.store(true, Ordering::SeqCst);
    app.fake.send(Ok(BackendEvent::Hello));
    app.until("the refresh after hello", |_, f| {
        f.refreshes.load(Ordering::SeqCst) == 2
    });
    assert_eq!(app.s.store.status.phase, SyncPhase::Live);
    assert!(
        !app.s.store.status.bootstrapped,
        "held until the refresh lands"
    );
    app.fake.release_refreshes();
    app.until("bootstrapped", |s, _| s.store.status.bootstrapped);
}

#[test]
fn with_sync_status_a_refresh_after_hello_does_not_bootstrap() {
    let mut app = App::new();
    app.fake.reports_status.store(true, Ordering::SeqCst);
    app.fake.send(Ok(BackendEvent::Hello));
    app.until("the hello", |s, _| {
        s.get::<Heard>()
            .is_some_and(|h| h.store.contains(&StoreEvent::Reconnected))
    });
    app.s.rt.advance(THROTTLE);
    app.until("the refresh after hello", |s, _| {
        s.get::<Heard>().is_some_and(|h| {
            h.store
                .iter()
                .filter(|e| **e == StoreEvent::Refreshed)
                .count()
                == 2
        })
    });
    assert_eq!(app.s.store.status.phase, SyncPhase::Live);
    assert!(!app.s.store.status.bootstrapped, "waits for its status");
}

#[test]
fn a_failed_stream_reconnects_after_its_delay() {
    let mut app = App::new();
    app.fake.send(Err(anyhow!("connection reset")));
    app.until("the error status", |s, _| {
        s.store.status.phase == SyncPhase::Error
    });
    assert_eq!(
        app.s.store.status.detail.as_deref(),
        Some("connection reset")
    );
    app.s.poll();
    assert_eq!(app.fake.streams.lock().len(), 1);
    app.s.rt.advance(RECONNECT);
    app.until("the second connection", |_, f| f.streams.lock().len() == 2);
    app.fake.send(Ok(BackendEvent::Hello));
    app.until("live again", |s, _| s.store.status.phase == SyncPhase::Live);
    assert!(app.heard().store.contains(&StoreEvent::Reconnected));
}

#[test]
fn a_mutation_refetches_the_cached_object_it_names() {
    let mut app = App::new();
    app.s.store.ensure_object("a");
    app.until("the fetch", |_, f| f.fetches_of("a") == 1);
    app.fake.answer("a", 1);
    app.until("the object", |s, _| s.store.object("a").is_some());
    let mut params = JsonMap::new();
    params.insert("object_id".into(), json!("a"));
    roostr_core::api::mutate("set_field", params, &mut app.s).detach();
    app.until("the refetch", |_, f| f.fetches_of("a") == 2);
    assert_eq!(app.fake.mutations.load(Ordering::SeqCst), 1);
    // An uncached object is not fetched.
    let mut params = JsonMap::new();
    params.insert("object_id".into(), json!("b"));
    roostr_core::api::mutate("set_field", params, &mut app.s).detach();
    app.until("the second mutation", |_, f| {
        f.mutations.load(Ordering::SeqCst) == 2
    });
    app.s.poll();
    assert_eq!(app.fake.fetches_of("b"), 0);
}

#[test]
fn navigation_reaches_its_listeners_at_the_next_poll() {
    let mut app = App::new();
    nav::navigate(Route::Object("o".into()), &mut app.s);
    assert_eq!(app.heard().nav, 0, "dispatched by poll, not inline");
    app.s.poll();
    assert_eq!(app.heard().nav, 1);
    app.s.nav.back(&mut app.s.ui);
    app.s.poll();
    assert_eq!(app.s.nav.route(), &Route::Home);
    assert_eq!(app.heard().nav, 2);
}

/// What the poll listener of the test below saw and asks for.
#[derive(Default)]
struct Polled {
    runs: usize,
    /// How often navigation was heard before the poll listener ran.
    nav_before: Vec<usize>,
    report_change: bool,
}

#[test]
fn poll_listeners_run_after_dispatch_on_every_poll_and_can_mark_it_updated() {
    let mut app = App::new();
    app.s.on_poll(|s| {
        let heard = s.get::<Heard>().map_or(0, |h| h.nav);
        let polled = s.slot::<Polled>();
        polled.runs += 1;
        polled.nav_before.push(heard);
        polled.report_change
    });
    app.s.poll();
    nav::navigate(Route::Object("o".into()), &mut app.s);
    app.s.poll();
    assert_eq!(
        app.s.slot::<Polled>().nav_before.last(),
        Some(&1),
        "events are dispatched before the poll listeners run"
    );
    app.s.slot::<Polled>().report_change = true;
    assert!(app.s.poll().updated);
    assert_eq!(app.s.slot::<Polled>().runs, 3);
}

#[test]
fn an_unopened_state_loads_nothing_until_a_vault_opens() {
    let mut s = State::unopened();
    s.poll();
    assert!(!s.store.loaded);
    assert!(matches!(
        s.store.connection,
        roostr_core::Connection::Connecting
    ));
}

#[test]
fn opening_another_vault_drops_the_old_stream_and_its_late_loads() {
    let mut app = App::new();
    app.s.store.ensure_object("a");
    app.until("the old fetch", |_, f| f.fetches_of("a") == 1);
    let old = app.fake.clone();

    let fresh = Arc::new(Fake::default());
    app.s.open(Arc::new(Handle(fresh.clone())), None);
    app.fake = fresh;
    app.until("the new vault's refresh and stream", |s, f| {
        s.store.loaded && f.streams.lock().len() == 1
    });
    // The old vault's commits reach no one: its stream went with its store.
    let _ = old.streams.lock()[0].unbounded_send(Ok(BackendEvent::Committed("x".into())));
    // Its fetch, answered late, lands nowhere.
    old.answer("a", 7);
    app.s.poll();
    assert!(app.s.store.object_slot("a").is_none());

    // The listeners hear the new vault, and only it.
    app.fake.commit("b");
    app.committed(1);
    let committed: Vec<_> = app
        .heard()
        .store
        .iter()
        .filter(|e| matches!(e, StoreEvent::Committed(_)))
        .cloned()
        .collect();
    assert_eq!(committed, vec![StoreEvent::Committed("b".into())]);
}
