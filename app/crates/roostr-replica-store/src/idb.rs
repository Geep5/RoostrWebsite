//! Browser backend: raw IndexedDB through web-sys (default database
//! [`IdbStore::DEFAULT_NAME`]).
//!
//! Every request is awaited through a [`Request`] future whose handlers wake
//! the task; wasm-bindgen-futures polls woken tasks in a microtask, so a
//! read-then-write inside one transaction keeps it active. Every operation
//! runs under the [`IDB_TIMEOUT_MS`] watchdog: WebKit can leave a request
//! pending with no event at all, which then surfaces as
//! [`StoreError::Unavailable`] instead of a future that never settles. The
//! watchdog counts only time the page was responsive and restarts on every
//! event any request or transaction fires, so a busy main thread (a long
//! replay, a slow machine), a large read that keeps answering, or an
//! operation queued behind another's long transaction is never mistaken
//! for a stalled database. Large reads go [`CHUNK`] rows per request
//! ([`each_row`]).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use futures::FutureExt as _;
use js_sys::{Array, Object, Reflect, Uint8Array};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast as _, JsValue};
use web_sys::{
    Event, IdbCursor, IdbCursorDirection, IdbDatabase, IdbFactory, IdbKeyRange, IdbObjectStore, IdbObjectStoreParameters,
    IdbOpenDbRequest, IdbRequest, IdbTransaction, IdbTransactionMode,
};

use crate::*;

pub mod svelte_import;

/// How long an operation may go without any of its requests or
/// transactions answering, in time the page was responsive, before the
/// database counts as stalled.
pub const IDB_TIMEOUT_MS: u32 = 12_000;

/// Watchdog beats per budget: a beat that comes late (the main thread was
/// busy, or the tab is in the background) counts as [`LATE_BEAT`] beats.
const BEATS: u32 = 24;
const LATE_BEAT: f64 = 1.5;

/// Rows per request of a chunked read ([`each_row`]).
const CHUNK: u32 = 500;

/// 2: the record stores.
const DB_VERSION: u32 = 2;
/// Canonical Record bytes by object id.
const RECORDS: &str = "records";
/// `{objectId, patch}` by journal key.
const JOURNAL: &str = "journal";
const RECORD_META: &str = "record-meta";
const RECORD_STORES: [&str; 3] = [RECORDS, JOURNAL, RECORD_META];

// What version 1, of the old protocol, held.
/// `{objectId, seq, json, rebased, …}` by change id.
const CHANGES: &str = "changes";
/// `{bytes, …}` by object id.
const CHECKPOINTS: &str = "checkpoints";
const META: &str = "meta";
const STATES: &str = "states";
const RELAY_EVENTS: &str = "relay-events";
/// `{hash, epoch, createdAt, prevBase, bytes}` by `[objectId, hash]`.
const BASES: &str = "bases";
const BASE_CURRENT: &str = "base-current";
const LEGACY_STORES: [&str; 7] = [CHANGES, CHECKPOINTS, META, STATES, RELAY_EVENTS, BASES, BASE_CURRENT];

type Handler = Closure<dyn FnMut(Event)>;

// ------------------------------------------------------------- futures

thread_local! {
    /// Events IndexedDB has fired for this page's requests and transactions:
    /// while it moves, the database is answering.
    static ANSWERS: Cell<u64> = const { Cell::new(0) };
}

fn answers() -> u64 {
    ANSWERS.with(Cell::get)
}

#[derive(Default)]
struct Slot {
    outcome: Option<Result<JsValue, JsValue>>,
    waker: Option<Waker>,
    /// Settled by IndexedDB (not a timer): each settle counts in [`ANSWERS`].
    idb: bool,
}

impl Slot {
    /// A slot IndexedDB settles.
    fn idb() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            idb: true,
            ..Self::default()
        }))
    }
}

fn settle(slot: &Rc<RefCell<Slot>>, outcome: Result<JsValue, JsValue>) {
    let mut slot = slot.borrow_mut();
    if slot.idb {
        ANSWERS.with(|n| n.set(n.get() + 1));
    }
    slot.outcome = Some(outcome);
    if let Some(waker) = slot.waker.take() {
        waker.wake();
    }
}

fn poll_slot(slot: &Rc<RefCell<Slot>>, cx: &mut Context<'_>) -> Poll<Result<JsValue, JsValue>> {
    let mut slot = slot.borrow_mut();
    match slot.outcome.take() {
        Some(outcome) => Poll::Ready(outcome),
        None => {
            slot.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// One `IDBRequest`, awaitable repeatedly (a cursor re-fires on `continue`).
/// Its handlers live exactly as long as this value.
struct Request {
    request: IdbRequest,
    slot: Rc<RefCell<Slot>>,
    _success: Handler,
    _error: Handler,
}

impl Request {
    fn new(request: IdbRequest) -> Self {
        let slot = Slot::idb();
        let success = {
            let (slot, request) = (slot.clone(), request.clone());
            Handler::new(move |_: Event| settle(&slot, request.result()))
        };
        let error = {
            let (slot, request) = (slot.clone(), request.clone());
            Handler::new(move |event: Event| {
                // Handled here: a failed request must not abort its transaction by itself.
                event.prevent_default();
                let error = request
                    .error()
                    .ok()
                    .flatten()
                    .map(JsValue::from)
                    .unwrap_or_else(|| "request failed".into());
                settle(&slot, Err(error));
            })
        };
        request.set_onsuccess(Some(success.as_ref().unchecked_ref()));
        request.set_onerror(Some(error.as_ref().unchecked_ref()));
        Self {
            request,
            slot,
            _success: success,
            _error: error,
        }
    }

    /// The next success (or error) of the request.
    async fn next(&mut self) -> Result<JsValue, StoreError> {
        std::future::poll_fn(|cx| poll_slot(&self.slot, cx))
            .await
            .map_err(js_error)
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        self.request.set_onsuccess(None);
        self.request.set_onerror(None);
    }
}

/// Awaits a single request.
async fn req(request: Result<IdbRequest, JsValue>) -> Result<JsValue, StoreError> {
    Request::new(request.map_err(js_error)?).next().await
}

/// Resolves when `tx` commits; errors when it fails or aborts.
async fn done(tx: &IdbTransaction) -> Result<(), StoreError> {
    let slot = Slot::idb();
    let complete = {
        let slot = slot.clone();
        Handler::new(move |_: Event| settle(&slot, Ok(JsValue::UNDEFINED)))
    };
    let failed = {
        let (slot, tx) = (slot.clone(), tx.clone());
        Handler::new(move |_: Event| {
            let error = tx
                .error()
                .map(JsValue::from)
                .unwrap_or_else(|| "transaction aborted".into());
            settle(&slot, Err(error));
        })
    };
    tx.set_oncomplete(Some(complete.as_ref().unchecked_ref()));
    tx.set_onerror(Some(failed.as_ref().unchecked_ref()));
    tx.set_onabort(Some(failed.as_ref().unchecked_ref()));
    let outcome = std::future::poll_fn(|cx| poll_slot(&slot, cx)).await;
    tx.set_oncomplete(None);
    tx.set_onerror(None);
    tx.set_onabort(None);
    outcome.map(drop).map_err(js_error)
}

/// `setTimeout` on whichever global scope runs us (window or worker).
struct Timer {
    id: JsValue,
    slot: Rc<RefCell<Slot>>,
    _fire: Closure<dyn FnMut()>,
}

impl Timer {
    fn new(ms: u32) -> Result<Self, StoreError> {
        let slot = Rc::new(RefCell::new(Slot::default()));
        let fire = {
            let slot = slot.clone();
            Closure::<dyn FnMut()>::new(move || settle(&slot, Ok(JsValue::UNDEFINED)))
        };
        let set: js_sys::Function = global_fn("setTimeout")?;
        let id = set
            .call2(&js_sys::global(), fire.as_ref(), &JsValue::from(ms))
            .map_err(js_error)?;
        Ok(Self {
            id,
            slot,
            _fire: fire,
        })
    }
}

impl Future for Timer {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        poll_slot(&self.slot, cx).map(drop)
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if let Ok(clear) = global_fn("clearTimeout") {
            let _ = clear.call1(&js_sys::global(), &self.id);
        }
    }
}

fn global_fn(name: &str) -> Result<js_sys::Function, StoreError> {
    Reflect::get(&js_sys::global(), &name.into())
        .ok()
        .and_then(|f| f.dyn_into().ok())
        .ok_or_else(|| StoreError::Unavailable(format!("no {name} in this context")))
}

/// One watchdog beat's share of the time since the last: all of it while
/// the page keeps time, at most [`LATE_BEAT`] beats when the beat came late.
/// A beat is late when the main thread was busy (a long replay, a slow
/// machine) or the tab is in the background: time IndexedDB's answer could
/// not have been delivered in, so it never counts towards a stall.
fn responsive_ms(elapsed_ms: f64, beat_ms: u32) -> f64 {
    elapsed_ms.clamp(0.0, f64::from(beat_ms) * LATE_BEAT)
}

/// Resolves once IndexedDB has answered nothing ([`ANSWERS`]) for
/// `budget_ms` of responsive time ([`responsive_ms`]); errs only when no
/// timer can be set. Any answer counts, not only this operation's: one
/// queued behind another's long transaction waits as long as the database
/// keeps answering, and a request that is lost while others proceed is
/// reported once the database goes quiet.
async fn stall(budget_ms: u32) -> Result<(), StoreError> {
    let beat = (budget_ms / BEATS).max(1);
    let mut seen = answers();
    let mut quiet = 0.0;
    let mut last = js_sys::Date::now();
    while quiet < f64::from(budget_ms) {
        Timer::new(beat)?.await;
        let now = js_sys::Date::now();
        quiet += responsive_ms(now - last, beat);
        last = now;
        if answers() != seen {
            seen = answers();
            quiet = 0.0;
        }
    }
    Ok(())
}

/// Runs `body` under the [`IDB_TIMEOUT_MS`] watchdog ([`stall`]).
///
/// The body runs as its own `spawn_local` task, whatever executor polls the
/// returned future: an IndexedDB transaction commits as soon as control
/// returns to the event loop with no request pending, so a body that issues
/// one request after another must resume on a microtask
/// (wasm-bindgen-futures' queue). Polled straight from an executor that
/// wakes on a macrotask, the second request found its transaction
/// finished (`TransactionInactiveError`).
fn guarded<T: 'static>(
    what: &'static str,
    body: impl Future<Output = Result<T, StoreError>> + 'static,
) -> StoreFuture<'static, T> {
    guarded_within(IDB_TIMEOUT_MS, what, body)
}

fn guarded_within<T: 'static>(
    budget_ms: u32,
    what: &'static str,
    body: impl Future<Output = Result<T, StoreError>> + 'static,
) -> StoreFuture<'static, T> {
    Box::pin(async move {
        let (tx, rx) = futures::channel::oneshot::channel();
        wasm_bindgen_futures::spawn_local(async move {
            let _ = tx.send(body.await);
        });
        let body = async move { rx.await.unwrap_or(Err(StoreError::Closed)) };
        futures::select_biased! {
            result = body.fuse() => result,
            stalled = stall(budget_ms).fuse() => Err(stalled.err().unwrap_or_else(|| {
                StoreError::Unavailable(format!("local storage stopped responding ({what}); reload the page"))
            })),
        }
    })
}

fn js_error(value: JsValue) -> StoreError {
    let message = value
        .dyn_ref::<web_sys::DomException>()
        .map(|e| format!("{}: {}", e.name(), e.message()))
        .or_else(|| {
            value
                .dyn_ref::<js_sys::Error>()
                .map(|e| String::from(e.message()))
        })
        .or_else(|| value.as_string())
        .unwrap_or_else(|| format!("{value:?}"));
    StoreError::Backend(message)
}

// ------------------------------------------------------------- values

fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let out = Object::new();
    for (key, value) in fields {
        if !value.is_undefined() {
            let _ = Reflect::set(&out, &(*key).into(), value);
        }
    }
    out.into()
}

fn field(value: &JsValue, key: &str) -> JsValue {
    Reflect::get(value, &key.into()).unwrap_or(JsValue::UNDEFINED)
}

fn text(value: &JsValue, key: &str) -> Result<String, StoreError> {
    field(value, key)
        .as_string()
        .ok_or_else(|| StoreError::Corrupt(format!("{key} is not a string")))
}

fn opt_text(value: &JsValue, key: &str) -> Option<String> {
    field(value, key).as_string()
}

fn number(value: &JsValue, key: &str) -> Result<i64, StoreError> {
    field(value, key)
        .as_f64()
        .map(|n| n as i64)
        .ok_or_else(|| StoreError::Corrupt(format!("{key} is not a number")))
}

fn bytes(value: &JsValue, key: &str) -> Result<Vec<u8>, StoreError> {
    field(value, key)
        .dyn_into::<Uint8Array>()
        .map(|array| array.to_vec())
        .map_err(|_| StoreError::Corrupt(format!("{key} is not bytes")))
}

fn key2(a: impl Into<JsValue>, b: impl Into<JsValue>) -> JsValue {
    Array::of2(&a.into(), &b.into()).into()
}

/// Every compound key `[first, *]`: one-element arrays sort first, and an
/// array sorts after every number and string.
fn prefix(first: &str) -> Result<JsValue, StoreError> {
    IdbKeyRange::bound(&Array::of1(&first.into()), &key2(first, Array::new()))
        .map(Into::into)
        .map_err(js_error)
}

fn array(value: JsValue) -> Vec<JsValue> {
    value
        .dyn_into::<Array>()
        .map(|a| a.to_vec())
        .unwrap_or_default()
}

/// Every row of `store` as `(key, value)`, [`CHUNK`] per request in the
/// caller's transaction: a large store is never one structured clone of
/// everything, and every chunk answered is progress the watchdog sees.
async fn each_row(
    store: &IdbObjectStore,
    mut each: impl FnMut(JsValue, JsValue) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let mut range = JsValue::UNDEFINED;
    loop {
        // Both requested before either is awaited: one round trip per chunk.
        let mut keys = Request::new(store.get_all_keys_with_key_and_limit(&range, CHUNK).map_err(js_error)?);
        let mut values = Request::new(store.get_all_with_key_and_limit(&range, CHUNK).map_err(js_error)?);
        let keys = array(keys.next().await?);
        let values = array(values.next().await?);
        let Some(after) = keys.last().cloned() else {
            return Ok(());
        };
        let full = values.len() >= CHUNK as usize;
        for (key, value) in keys.into_iter().zip(values) {
            each(key, value)?;
        }
        if !full {
            return Ok(());
        }
        range = IdbKeyRange::lower_bound_with_open(&after, true)
            .map_err(js_error)?
            .into();
    }
}

// ------------------------------------------------------------- store

/// [`Store`] over IndexedDB.
#[derive(Clone)]
pub struct IdbStore {
    db: Rc<RefCell<Option<IdbDatabase>>>,
    _open: Rc<Open>,
}

/// Closes the connection with its last store: left open, it would block
/// every later deletion of the database, its handler gone.
struct Open {
    db: Rc<RefCell<Option<IdbDatabase>>>,
    _on_version_change: Handler,
}

impl Drop for Open {
    fn drop(&mut self) {
        if let Some(db) = self.db.borrow_mut().take() {
            db.set_onversionchange(None);
            db.close();
        }
    }
}

impl IdbStore {
    /// The replica's database; the Svelte site's was `roostr`.
    pub const DEFAULT_NAME: &'static str = "roostr-replica";

    /// Opens (creating or upgrading) database `name`. Another connection
    /// deleting or upgrading it (a logout in another tab) closes this one:
    /// later calls fail with [`StoreError::Closed`].
    pub async fn open(name: &str) -> Result<Self, StoreError> {
        let name = name.to_owned();
        guarded("open", async move {
            let request: IdbOpenDbRequest = factory()?.open_with_u32(&name, DB_VERSION).map_err(unavailable)?;
            let upgrade = {
                let request = request.clone();
                Handler::new(move |_: Event| {
                    // A failed upgrade aborts its versionchange transaction: the open then fails.
                    if upgrade(&request).is_err()
                        && let Some(tx) = request.transaction()
                    {
                        let _ = tx.abort();
                    }
                })
            };
            let blocked_slot = Rc::new(RefCell::new(Slot::default()));
            let blocked = {
                let slot = blocked_slot.clone();
                Handler::new(move |_: Event| settle(&slot, Err(JsValue::UNDEFINED)))
            };
            request.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
            request.set_onblocked(Some(blocked.as_ref().unchecked_ref()));
            let mut opening = Request::new(request.clone().unchecked_into());
            let blocked_wait = std::future::poll_fn(|cx| poll_slot(&blocked_slot, cx));
            let opened = futures::select_biased! {
                db = opening.next().fuse() => db.map_err(|e| StoreError::Unavailable(e.to_string())),
                _ = blocked_wait.fuse() => Err(StoreError::Unavailable(
                    "another Roostr tab is holding an older local database; close it (or reload every Roostr tab) and try again".into(),
                )),
            };
            request.set_onupgradeneeded(None);
            request.set_onblocked(None);
            let db: IdbDatabase = opened?.unchecked_into();
            let cell = Rc::new(RefCell::new(Some(db.clone())));
            let on_version_change = {
                let cell = cell.clone();
                Handler::new(move |_: Event| {
                    if let Some(db) = cell.borrow_mut().take() {
                        db.close();
                    }
                })
            };
            db.set_onversionchange(Some(on_version_change.as_ref().unchecked_ref()));
            let open = Open { db: cell.clone(), _on_version_change: on_version_change };
            Ok(Self { db: cell, _open: Rc::new(open) })
        })
        .await
    }

    /// Deletes database `name` (logout / identity switch). Close this
    /// origin's connections first; a still-open one in another tab closes
    /// itself on the `versionchange` this fires.
    pub async fn destroy(name: &str) -> Result<(), StoreError> {
        let name = name.to_owned();
        guarded("destroy", async move {
            let request = factory()?.delete_database(&name).map_err(unavailable)?;
            Request::new(request.unchecked_into())
                .next()
                .await
                .map(drop)
        })
        .await
    }

    fn tx(&self, stores: &[&str], mode: IdbTransactionMode) -> Result<IdbTransaction, StoreError> {
        let db = self.db.borrow();
        let db = db.as_ref().ok_or(StoreError::Closed)?;
        let names: Array = stores.iter().map(|name| JsValue::from(*name)).collect();
        db.transaction_with_str_sequence_and_mode(&names, mode)
            .map_err(js_error)
    }

    fn has(&self, store: &str) -> Result<bool, StoreError> {
        let db = self.db.borrow();
        Ok(db.as_ref().ok_or(StoreError::Closed)?.object_store_names().contains(store))
    }

    fn read(&self, stores: &[&str]) -> Result<IdbTransaction, StoreError> {
        self.tx(stores, IdbTransactionMode::Readonly)
    }

    fn write(&self, stores: &[&str]) -> Result<IdbTransaction, StoreError> {
        self.tx(stores, IdbTransactionMode::Readwrite)
    }
}

fn os(tx: &IdbTransaction, name: &str) -> Result<IdbObjectStore, StoreError> {
    tx.object_store(name).map_err(js_error)
}

fn unavailable(error: JsValue) -> StoreError {
    StoreError::Unavailable(js_error(error).to_string())
}

fn factory() -> Result<IdbFactory, StoreError> {
    let global = js_sys::global();
    let factory = if let Some(window) = global.dyn_ref::<web_sys::Window>() {
        window.indexed_db()
    } else if let Some(worker) = global.dyn_ref::<web_sys::WorkerGlobalScope>() {
        worker.indexed_db()
    } else {
        Ok(None)
    };
    factory
        .map_err(unavailable)?
        .ok_or_else(|| StoreError::Unavailable("IndexedDB is not available here".into()))
}

/// `onupgradeneeded`: creates what is missing, keeping every row. The old
/// protocol's stores too, empty: the builds before this one share version 2
/// and fail on a database without them, so going back to one would break a
/// browser that first signed in here.
fn upgrade(request: &IdbOpenDbRequest) -> Result<(), StoreError> {
    let db: IdbDatabase = request.result().map_err(js_error)?.unchecked_into();
    let names = db.object_store_names();
    let list = |keys: &[&str]| -> JsValue { keys.iter().map(|key| JsValue::from(*key)).collect::<Array>().into() };
    for store in RECORD_STORES.into_iter().chain(LEGACY_STORES) {
        if names.contains(store) {
            continue;
        }
        let parameters = IdbObjectStoreParameters::new();
        match store {
            RELAY_EVENTS => parameters.set_key_path(&list(&["scope", "id"])),
            BASES => parameters.set_key_path(&list(&["objectId", "hash"])),
            _ => {}
        }
        let made = db.create_object_store_with_optional_parameters(store, &parameters).map_err(js_error)?;
        let indexes: &[(&str, &[&str])] = match store {
            CHANGES => &[("objectId", &["objectId"]), ("objectSeq", &["objectId", "seq"]), ("seq", &["seq"])],
            RELAY_EVENTS => &[("scopeKind", &["scope", "kind"]), ("scopeB", &["scope", "b"])],
            _ => &[],
        };
        for (name, keys) in indexes {
            match keys {
                [key] => made.create_index_with_str(name, key),
                keys => made.create_index_with_str_sequence(name, &list(keys)),
            }
            .map_err(js_error)?;
        }
    }
    Ok(())
}

impl RecordStore for IdbStore {
    fn records(&self) -> StoreFuture<'_, Vec<(String, Vec<u8>)>> {
        let this = self.clone();
        guarded("read", async move {
            let tx = this.read(&[RECORDS])?;
            let store = os(&tx, RECORDS)?;
            let mut out = Vec::new();
            each_row(&store, |key, value| {
                let id = key
                    .as_string()
                    .ok_or_else(|| StoreError::Corrupt("record key is not a string".into()))?;
                let bytes = value
                    .dyn_into::<Uint8Array>()
                    .map_err(|_| StoreError::Corrupt(format!("record {id} is not bytes")))?;
                out.push((id, bytes.to_vec()));
                Ok(())
            })
            .await?;
            Ok(out)
        })
    }

    fn record(&self, object_id: String) -> StoreFuture<'_, Option<Vec<u8>>> {
        let this = self.clone();
        guarded("read", async move {
            let store = os(&this.read(&[RECORDS])?, RECORDS)?;
            let value = req(store.get(&object_id.as_str().into())).await?;
            if value.is_undefined() {
                return Ok(None);
            }
            value
                .dyn_into::<Uint8Array>()
                .map(|bytes| Some(bytes.to_vec()))
                .map_err(|_| StoreError::Corrupt(format!("record {object_id} is not bytes")))
        })
    }

    fn write_records(&self, batch: RecordBatch) -> StoreFuture<'_, ()> {
        let this = self.clone();
        guarded("write", async move {
            let tx = this.write(&[RECORDS, JOURNAL, RECORD_META])?;
            let records = os(&tx, RECORDS)?;
            for (object_id, bytes) in &batch.put {
                records
                    .put_with_key(&Uint8Array::from(bytes.as_slice()), &object_id.as_str().into())
                    .map_err(js_error)?;
            }
            for object_id in &batch.remove {
                records.delete(&object_id.as_str().into()).map_err(js_error)?;
            }
            let journal = os(&tx, JOURNAL)?;
            for item in &batch.journal {
                let value = object(&[
                    ("objectId", item.object_id.as_str().into()),
                    ("patch", Uint8Array::from(item.patch.as_slice()).into()),
                ]);
                journal
                    .put_with_key(&value, &item.key.as_str().into())
                    .map_err(js_error)?;
            }
            let meta = os(&tx, RECORD_META)?;
            for (key, value) in &batch.meta {
                match value {
                    Some(value) => meta.put_with_key(&value.as_str().into(), &key.as_str().into()),
                    None => meta.delete(&key.as_str().into()),
                }
                .map_err(js_error)?;
            }
            done(&tx).await
        })
    }

    fn journal(&self) -> StoreFuture<'_, Vec<JournalItem>> {
        let this = self.clone();
        guarded("read", async move {
            let tx = this.read(&[JOURNAL])?;
            let store = os(&tx, JOURNAL)?;
            let mut out = Vec::new();
            each_row(&store, |key, value| {
                out.push(JournalItem {
                    key: key
                        .as_string()
                        .ok_or_else(|| StoreError::Corrupt("journal key is not a string".into()))?,
                    object_id: text(&value, "objectId")?,
                    patch: bytes(&value, "patch")?,
                });
                Ok(())
            })
            .await?;
            Ok(out)
        })
    }

    fn remove_journal(&self, keys: Vec<String>) -> StoreFuture<'_, ()> {
        let this = self.clone();
        guarded("write", async move {
            let tx = this.write(&[JOURNAL])?;
            let store = os(&tx, JOURNAL)?;
            for key in &keys {
                store.delete(&key.as_str().into()).map_err(js_error)?;
            }
            done(&tx).await
        })
    }

    fn record_meta(&self, key: String) -> StoreFuture<'_, Option<String>> {
        let this = self.clone();
        guarded("read", async move {
            let store = os(&this.read(&[RECORD_META])?, RECORD_META)?;
            Ok(req(store.get(&key.as_str().into())).await?.as_string())
        })
    }
}

fn legacy_base(row: &JsValue) -> Result<LegacyBase, StoreError> {
    Ok(LegacyBase {
        hash: text(row, "hash")?,
        epoch: number(row, "epoch")?,
        created_at: number(row, "createdAt")?,
        prev_base: opt_text(row, "prevBase").unwrap_or_default(),
        bytes: bytes(row, "bytes")?,
    })
}

impl LegacyStore for IdbStore {
    fn legacy_objects(&self) -> StoreFuture<'_, Vec<String>> {
        let this = self.clone();
        guarded("read", async move {
            if !this.has(CHANGES)? {
                return Ok(Vec::new());
            }
            let tx = this.read(&[CHANGES, CHECKPOINTS, BASES])?;
            let mut ids: BTreeSet<String> = array(req(os(&tx, CHECKPOINTS)?.get_all_keys()).await?)
                .iter()
                .filter_map(JsValue::as_string)
                .collect();
            // Keyed `[objectId, hash]`.
            let bases = array(req(os(&tx, BASES)?.get_all_keys()).await?);
            ids.extend(bases.into_iter().filter_map(|key| array(key).first()?.as_string()));
            let changes = os(&tx, CHANGES)?;
            // WebKit throws on a nextunique cursor over an empty index (dexie#1030).
            if req(changes.count()).await?.as_f64().unwrap_or(0.0) > 0.0 {
                let mut cursor = Request::new(
                    changes
                        .index("objectId")
                        .map_err(js_error)?
                        .open_key_cursor_with_range_and_direction(&JsValue::NULL, IdbCursorDirection::Nextunique)
                        .map_err(js_error)?,
                );
                while let Ok(at) = cursor.next().await?.dyn_into::<IdbCursor>() {
                    ids.extend(at.key().map_err(js_error)?.as_string());
                    at.continue_().map_err(js_error)?;
                }
            }
            Ok(ids.into_iter().collect())
        })
    }

    fn legacy_object(&self, object_id: String) -> StoreFuture<'_, LegacyObject> {
        let this = self.clone();
        guarded("read", async move {
            let tx = this.read(&[CHANGES, CHECKPOINTS, BASES])?;
            // Every request issued before any is awaited: one round trip.
            let range = prefix(&object_id)?;
            let by_seq = os(&tx, CHANGES)?.index("objectSeq").map_err(js_error)?;
            let mut keys = Request::new(by_seq.get_all_keys_with_key(&range).map_err(js_error)?);
            let mut values = Request::new(by_seq.get_all_with_key(&range).map_err(js_error)?);
            let mut bases = Request::new(os(&tx, BASES)?.get_all_with_key(&range).map_err(js_error)?);
            let mut checkpoint =
                Request::new(os(&tx, CHECKPOINTS)?.get(&object_id.as_str().into()).map_err(js_error)?);
            let changes = array(keys.next().await?)
                .into_iter()
                .zip(array(values.next().await?))
                .filter(|(_, row)| !field(row, "rebased").is_truthy())
                .map(|(id, row)| {
                    Ok(LegacyChange {
                        id: id.as_string().unwrap_or_default(),
                        json: text(&row, "json")?,
                    })
                })
                .collect::<Result<_, StoreError>>()?;
            let bases = array(bases.next().await?)
                .iter()
                .map(legacy_base)
                .collect::<Result<_, _>>()?;
            let checkpoint = checkpoint.next().await?;
            Ok(LegacyObject {
                changes,
                bases,
                checkpoint: (!checkpoint.is_undefined()).then(|| bytes(&checkpoint, "bytes")).transpose()?,
            })
        })
    }

    fn legacy_unsent(&self) -> StoreFuture<'_, HashSet<String>> {
        let this = self.clone();
        guarded("read", async move {
            let store = os(&this.read(&[META])?, META)?;
            let keys: Vec<String> = array(req(store.get_all_keys()).await?)
                .iter()
                .filter_map(JsValue::as_string)
                .collect();
            Ok(legacy::unsent(keys.iter().map(String::as_str)))
        })
    }

    /// Emptied: only a version change can delete an object store.
    fn drop_legacy(&self) -> StoreFuture<'_, ()> {
        let this = self.clone();
        guarded("write", async move {
            if !this.has(CHANGES)? {
                return Ok(());
            }
            let tx = this.write(&LEGACY_STORES)?;
            for name in LEGACY_STORES {
                os(&tx, name)?.clear().map_err(js_error)?;
            }
            done(&tx).await
        })
    }
}

impl Store for IdbStore {
    fn clear(&self) -> StoreFuture<'_, ()> {
        let this = self.clone();
        guarded("write", async move {
            let mut stores = RECORD_STORES.to_vec();
            if this.has(CHANGES)? {
                stores.extend(LEGACY_STORES);
            }
            let tx = this.write(&stores)?;
            for name in stores {
                os(&tx, name)?.clear().map_err(js_error)?;
            }
            done(&tx).await
        })
    }

    fn close(&self) -> StoreFuture<'_, ()> {
        if let Some(db) = self.db.borrow_mut().take() {
            db.close();
        }
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

    wasm_bindgen_test_configure!(run_in_browser);

    /// A short budget keeps these quick; the beat scales with it.
    const BUDGET: u32 = 1_200;

    fn stalled<T>(what: &str) -> Result<T, StoreError> {
        Err(StoreError::Unavailable(format!(
            "local storage stopped responding ({what}); reload the page"
        )))
    }

    /// Holds the main thread, as a long replay on a slow machine does.
    fn busy(ms: f64) {
        let until = js_sys::Date::now() + ms;
        while js_sys::Date::now() < until {}
    }

    async fn sleep(ms: u32) {
        Timer::new(ms).unwrap().await;
    }

    async fn scratch(name: &str) -> IdbStore {
        IdbStore::destroy(name).await.unwrap();
        IdbStore::open(name).await.unwrap()
    }

    /// WebKit's silent failure: a request that fires neither success nor
    /// error. The watchdog rejects it, naming the failure for the UI.
    #[wasm_bindgen_test]
    async fn an_operation_that_never_settles_rejects_instead_of_hanging() {
        let started = js_sys::Date::now();
        let result = guarded_within::<()>(BUDGET, "read", futures::future::pending()).await;
        assert_eq!(result, stalled("read"));
        let took = js_sys::Date::now() - started;
        assert!(
            took >= f64::from(BUDGET) && took < f64::from(BUDGET) * 3.0,
            "{took}"
        );
    }

    /// The false alarm on large vaults: IndexedDB answered, but the main
    /// thread stayed busy past the budget before the answer was delivered.
    #[wasm_bindgen_test]
    async fn a_busy_main_thread_is_not_a_stalled_database() {
        let store = scratch("roostr-guard-busy").await;
        let reader = store.clone();
        let result = guarded_within(BUDGET, "read", async move {
            let mut read = Request::new(
                os(&reader.read(&[RECORD_META])?, RECORD_META)?
                    .get(&"k".into())
                    .map_err(js_error)?,
            );
            busy(f64::from(BUDGET) * 3.0);
            Ok(read.next().await?.is_undefined())
        })
        .await;
        assert_eq!(result, Ok(true));

        // Busy in another task while the operation is between requests.
        let reader = store.clone();
        let op = guarded_within(BUDGET, "read", async move {
            for _ in 0..5 {
                reader.record_meta("k".into()).await?;
                sleep(20).await;
            }
            Ok(())
        });
        wasm_bindgen_futures::spawn_local(async {
            sleep(30).await;
            busy(f64::from(BUDGET) * 3.0);
        });
        assert_eq!(op.await, Ok(()));
        store.close().await.unwrap();
    }

    /// The budget is for silence, not for the whole operation.
    #[wasm_bindgen_test]
    async fn an_operation_that_keeps_answering_outlives_the_budget() {
        let store = scratch("roostr-guard-long").await;
        let reader = store.clone();
        let started = js_sys::Date::now();
        let reads = guarded_within(BUDGET, "read", async move {
            let mut reads = 0;
            while js_sys::Date::now() - started < f64::from(BUDGET) * 3.0 {
                reader.record_meta("k".into()).await?;
                sleep(BUDGET / 4).await;
                reads += 1;
            }
            Ok(reads)
        })
        .await;
        assert!(reads.unwrap() > 4);
        store.close().await.unwrap();
    }

    /// An operation queued behind another's long transaction waits for it:
    /// the database is answering, only not this operation yet.
    #[wasm_bindgen_test]
    async fn an_operation_queued_behind_a_long_transaction_waits_for_it() {
        let store = scratch("roostr-guard-queued").await;
        let started = js_sys::Date::now();
        let writer = store.clone();
        let long = guarded_within(BUDGET, "write", async move {
            let tx = writer.write(&[RECORD_META])?;
            let meta = os(&tx, RECORD_META)?;
            // One request after another holds the transaction past the budget.
            while js_sys::Date::now() - started < f64::from(BUDGET) * 2.5 {
                req(meta.get(&"k".into())).await?;
            }
            meta.put_with_key(&"v".into(), &"k".into())
                .map_err(js_error)?;
            done(&tx).await
        });
        let reader = store.clone();
        let queued = guarded_within(BUDGET, "read", async move { reader.record_meta("k".into()).await });
        let (long, queued) = futures::join!(long, queued);
        assert_eq!(long, Ok(()));
        assert_eq!(queued, Ok(Some("v".into())));
        store.close().await.unwrap();
    }

    /// A request lost while others proceed is reported once the database
    /// goes quiet.
    #[wasm_bindgen_test]
    async fn a_lost_request_is_reported_once_the_database_goes_quiet() {
        let store = scratch("roostr-guard-others").await;
        let started = js_sys::Date::now();
        let lost = guarded_within::<()>(BUDGET, "read", futures::future::pending());
        let others = async {
            while js_sys::Date::now() - started < f64::from(BUDGET) * 2.5 {
                store.record_meta("k".into()).await.unwrap();
                sleep(30).await;
            }
        };
        let (lost, ()) = futures::join!(lost, others);
        assert_eq!(lost, stalled("read"));
        let took = js_sys::Date::now() - started;
        assert!(took >= f64::from(BUDGET) * 3.0, "{took}");
        store.close().await.unwrap();
    }

    #[wasm_bindgen_test]
    fn a_late_beat_counts_one_and_a_half_beats_at_most() {
        assert_eq!(responsive_ms(400.0, 500), 400.0);
        assert_eq!(responsive_ms(15_000.0, 500), 750.0);
        assert_eq!(responsive_ms(-3.0, 500), 0.0);
    }

    /// Reads span chunks: every row comes back once, in key order.
    #[wasm_bindgen_test]
    async fn chunked_reads_return_every_row_in_order() {
        const NAME: &str = "roostr-replica-chunks";
        let store = scratch(NAME).await;
        let put: Vec<(String, Vec<u8>)> = (0..CHUNK as usize * 2 + 7)
            .map(|i| (format!("o{i:05}"), vec![(i % 256) as u8, (i / 256) as u8]))
            .collect();
        let batch = RecordBatch { put: put.clone(), ..RecordBatch::default() };
        store.write_records(batch).await.unwrap();
        assert_eq!(store.records().await.unwrap(), put);
        store.close().await.unwrap();
        IdbStore::destroy(NAME).await.unwrap();
    }

    #[wasm_bindgen_test]
    fn the_default_budget_is_the_one_the_store_documents() {
        assert_eq!(IDB_TIMEOUT_MS, 12_000);
    }
}
