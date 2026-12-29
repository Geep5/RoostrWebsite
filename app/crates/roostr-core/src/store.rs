//! The reactive data store: spaces, object
//! summaries, relation/type definitions, agents and the user's preferences,
//! plus a cache of full object states. Kept live by the backend's commit
//! stream: every commit refetches the cached object it names and schedules a
//! throttled refresh of the collections.
//!
//! The store is [`crate::State::store`]. Its loads run on the state's
//! executor and land through `cx.update(|s| s.store..)`; what it emits
//! ([`StoreEvent`]) reaches the [`crate::State::on_store`] listeners at the
//! next [`crate::State::poll`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use futures::StreamExt as _;
use roostr_rt::{BoxFuture, Executor, Task};
use serde_json::{Value as Json, json};

use crate::State;
use crate::api::note;
use crate::backend::{Backend, BackendEvent, JsonMap};
use crate::color::{DEFAULT_CHAT_COLOR, normalize_hex};
use crate::nav::{OPEN_TABS_FIELD, OpenTabs};
use crate::types::{
    Object, ObjectSummary, QueryResult, QueryRow, RelationDef, Settings, Space, SyncPhase,
    SyncStatus, Value, field_str,
};

/// Fixed id of the personal preferences object.
pub const USER_PREFS_ID: &str = "__user_prefs__";
/// On an object whose chat tags people: author id -> when, in ms. An agent's computer sets it; a
/// person's own app takes them out once they saw the chat.
pub const TAGGED_FIELD: &str = "tagged_people";
/// `connectEvents`: a commit schedules one refresh this far out (throttle, not debounce).
const REFRESH_THROTTLE: Duration = Duration::from_millis(800);
/// Wait between reconnect attempts of the commit stream.
const RECONNECT_DELAY: Duration = Duration::from_secs(2);
/// `fetchAllQuery` page size.
const QUERY_PAGE: u64 = 500;

/// A type object (Anytype ObjectType analog).
#[derive(Clone, Debug, PartialEq)]
pub struct TypeDef {
    pub id: String,
    pub key: String,
    pub name: String,
    pub icon: String,
    /// "page" | "task" | ...
    pub layout: String,
    pub default_template_id: String,
    /// Owning space id; "" = bundled/system type, present in every space.
    pub space: String,
}

/// Agents never appear in `summaries` (hidden list type), but discussions name them.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentRef {
    pub id: String,
    pub name: String,
    pub icon: String,
    /// Owning space; "" = unassigned.
    pub channel: String,
    /// `#RRGGBB`; "" = the default grey bubble.
    pub chat_color: String,
    /// The computer that runs it (its `served_by` machine id); "" = none.
    pub served_by: String,
}

/// An object whose chat tags this person.
#[derive(Clone, Debug, PartialEq)]
pub struct Tag {
    pub id: String,
    pub space: String,
    /// When, in ms.
    pub at: i64,
}

#[derive(Clone, Debug)]
pub enum ObjectSlot {
    Loading,
    Ready(Arc<Object>),
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Connection {
    #[default]
    Connecting,
    Ready,
    /// The backend could not be reached or refused us.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreEvent {
    /// One object committed a change (after its cached state, if any, was refetched).
    Committed(String),
    /// The commit stream reconnected: anything may have changed.
    Reconnected,
    /// Collections (spaces, summaries, relations, types, agents, prefs) were refreshed.
    Refreshed,
    /// An agent's live progress on a reply ([`crate::live`]); nothing is cached.
    Live(crate::live::LiveEvent),
}

pub struct Store {
    backend: Arc<dyn Backend>,
    rt: Executor<State>,
    pub connection: Connection,
    pub settings: Option<Settings>,
    pub status: SyncStatus,
    pub channels: Vec<Space>,
    pub summaries: Vec<ObjectSummary>,
    pub relations: Vec<RelationDef>,
    pub types: Vec<TypeDef>,
    /// Ids of types and properties that are built in or Roostr defaults.
    pub builtin_ids: HashSet<String>,
    pub agents: Vec<AgentRef>,
    /// What tags this person, the newest first.
    pub tags: Vec<Tag>,
    /// Counts the refreshes that brought a new tag, those of the first load aside.
    pub tags_arrived: u64,
    /// The first load is over: a tag not known yet is new.
    tags_settled: bool,
    /// Tags read here (object id -> when it was set) that a refresh may still list.
    tags_read: HashMap<String, i64>,
    /// The user's own chat bubble color.
    pub chat_color: String,
    /// This person's order of the space list (space id -> position).
    pub space_order: HashMap<String, f64>,
    /// The preferences' `open_tabs` as the last refresh read them (`None`
    /// inside: the preferences could not be read), until
    /// [`crate::State::poll`] hands them to the navigator.
    pub(crate) open_tabs: Option<Option<OpenTabs>>,
    /// Bumped as a write of the preferences' `open_tabs` starts and ends: a
    /// refresh that began before is stale on that field.
    pub(crate) prefs_epoch: u64,
    /// Ids the collections listed at the last refresh (every object, type,
    /// property, space and agent).
    known: HashSet<String>,
    /// Ids a refresh no longer lists, until the poll checks whether they
    /// were binned or vanished.
    pub(crate) missing: Vec<String>,
    /// Objects a fetch found in the bin, until the poll closes their tabs.
    pub(crate) binned: Vec<String>,
    /// The first full refresh completed.
    pub loaded: bool,
    objects: HashMap<String, ObjectSlot>,
    in_flight: HashSet<String>,
    /// Reloads requested while a fetch of the same object was in flight.
    reload_again: HashSet<String>,
    refresh_running: bool,
    refresh_again: bool,
    /// A `bootstrapped` status held back until a refresh that started after
    /// it lands: the history walk's commits only scheduled a throttled
    /// refresh, and an empty-looking store must not read as an empty vault.
    bootstrap_held: bool,
    refresh_timer: Option<Task<()>>,
    stream: Option<Task<()>>,
    /// This install's device id for direct lines ([`crate::direct::device_id`]);
    /// empty: none are opened.
    pub(crate) device: String,
    /// The direct-line viewer while the commit stream is followed, and the
    /// task that hands its channel messages to [`Self::handle_event`].
    direct: Option<(roostr_direct::Direct, Task<()>)>,
    /// Emitted, not yet handed to the listeners ([`State::poll`]).
    pub(crate) events: Vec<StoreEvent>,
    /// Which [`State::open`] made this store: loads it started that land
    /// after the state opened another vault are dropped.
    pub(crate) generation: u64,
}

impl Store {
    /// An empty store over `backend`; [`Self::start`] begins loading.
    pub(crate) fn new(backend: Arc<dyn Backend>, rt: Executor<State>) -> Self {
        Self {
            backend,
            rt,
            connection: Connection::Connecting,
            settings: None,
            status: SyncStatus::default(),
            channels: Vec::new(),
            summaries: Vec::new(),
            relations: Vec::new(),
            types: Vec::new(),
            builtin_ids: HashSet::new(),
            agents: Vec::new(),
            tags: Vec::new(),
            tags_arrived: 0,
            tags_settled: false,
            tags_read: HashMap::new(),
            chat_color: DEFAULT_CHAT_COLOR.to_string(),
            space_order: HashMap::new(),
            open_tabs: None,
            prefs_epoch: 0,
            known: HashSet::new(),
            missing: Vec::new(),
            binned: Vec::new(),
            loaded: false,
            objects: HashMap::new(),
            in_flight: HashSet::new(),
            reload_again: HashSet::new(),
            refresh_running: false,
            refresh_again: false,
            bootstrap_held: false,
            refresh_timer: None,
            stream: None,
            device: String::new(),
            direct: None,
            events: Vec::new(),
            generation: 0,
        }
    }

    pub fn backend(&self) -> Arc<dyn Backend> {
        self.backend.clone()
    }

    /// Settings first (a daemon without identity cannot serve the app), then
    /// the collections, then the commit stream.
    pub(crate) fn start(&mut self) {
        let settings = self.rt.background(self.backend.settings());
        let generation = self.generation;
        self.rt
            .spawn(async move |cx| {
                let settings = settings.await;
                cx.update(|s| {
                    let store = &mut s.store;
                    if store.generation != generation {
                        return;
                    }
                    match settings {
                        Ok(settings) if !settings.has_key => {
                            store.connection = Connection::Failed(
                                "Set up the daemon identity in its terminal before opening the app."
                                    .into(),
                            );
                            store.settings = Some(settings);
                        }
                        Ok(settings) => {
                            store.settings = Some(settings);
                            store.refresh_all();
                            store.listen();
                            store.open_lines();
                        }
                        Err(error) => {
                            store.connection = Connection::Failed(error.to_string());
                        }
                    }
                });
            })
            .detach();
    }

    /// Retry from scratch after a failed connection.
    pub fn reconnect(&mut self) {
        self.connection = Connection::Connecting;
        self.stream = None;
        self.start();
    }

    /// Follow the commit stream for the life of the store, reconnecting
    /// [`RECONNECT_DELAY`] after each failure. The stream may block while
    /// polled (the daemon's SSE body), so it is read on its own thread.
    fn listen(&mut self) {
        let backend = self.backend.clone();
        self.stream = Some(self.rt.spawn(async move |cx| {
            loop {
                let mut events = roostr_rt::background_stream(backend.events());
                while let Some(event) = events.next().await {
                    let failed = event.is_err();
                    let event = event.map_err(|error| error.to_string());
                    cx.update(|s| s.store.handle_event(event));
                    if failed {
                        break;
                    }
                }
                drop(events);
                cx.timer(RECONNECT_DELAY).await;
            }
        }));
    }

    /// Start this install's direct-line viewer once, when the backend
    /// carries signals: channel messages enter [`Self::handle_event`] as
    /// the live events their relay copies would be.
    fn open_lines(&mut self) {
        if self.direct.is_some() || self.device.is_empty() || !self.backend.direct_lines() {
            return;
        }
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let direct = crate::direct::start(self.backend.clone(), self.device.clone(), move |d| {
            let _ = tx.unbounded_send(d);
        });
        let task = self.rt.spawn(async move |cx| {
            while let Some(delivery) = rx.next().await {
                cx.update(|s| s.store.deliver_direct(delivery));
            }
        });
        self.direct = Some((direct, task));
    }

    /// A direct line's message: a live event, unless a shared space's line
    /// speaks of an object outside that space.
    fn deliver_direct(&mut self, delivery: roostr_direct::Delivery) {
        let Some(BackendEvent::Live(event)) = crate::direct::channel_event(&delivery.text) else {
            return;
        };
        let object_space = self.summary(&event.object).map(|s| {
            if s.type_key == "channel" {
                s.id.as_str()
            } else {
                s.channel_id.as_str()
            }
        });
        if crate::direct::line_may_speak(&delivery.space, object_space) {
            self.handle_event(Ok(BackendEvent::Live(event)));
        }
    }

    fn handle_event(&mut self, event: Result<BackendEvent, String>) {
        match event {
            Ok(BackendEvent::Hello) => {
                // Daemon connectivity does not prove relay history finished backfilling.
                self.status = SyncStatus {
                    phase: SyncPhase::Live,
                    bootstrapped: false,
                    ..self.status.clone()
                };
                let cached: Vec<String> = self.objects.keys().cloned().collect();
                for id in cached {
                    self.reload_object(&id);
                }
                if self.backend.reports_sync_status() {
                    self.bootstrap_held = false;
                    self.schedule_refresh();
                } else {
                    // No sync status will come: the first refresh started
                    // after this hello is the first load.
                    self.bootstrap_held = true;
                    self.refresh_all();
                }
                self.events.push(StoreEvent::Reconnected);
            }
            Ok(BackendEvent::Committed(id)) => {
                if self.objects.contains_key(&id) {
                    self.reload_object(&id);
                }
                self.schedule_refresh();
                self.events.push(StoreEvent::Committed(id));
            }
            Ok(BackendEvent::Live(event)) => self.events.push(StoreEvent::Live(event)),
            Ok(BackendEvent::Signal { signal, space }) => {
                if let Some((direct, _)) = &self.direct {
                    direct.signal(signal, space);
                }
            }
            Ok(BackendEvent::Status(mut status)) => {
                if status.bootstrapped && !self.status.bootstrapped {
                    status.bootstrapped = false;
                    if !self.bootstrap_held {
                        self.bootstrap_held = true;
                        self.refresh_all();
                    }
                } else if !status.bootstrapped {
                    self.bootstrap_held = false;
                }
                if self.status != status {
                    self.status = status;
                }
            }
            Err(detail) => {
                self.status = SyncStatus {
                    phase: SyncPhase::Error,
                    detail: Some(detail),
                    ..self.status.clone()
                };
            }
        }
    }

    fn schedule_refresh(&mut self) {
        if self.refresh_timer.is_some() {
            return;
        }
        self.refresh_timer = Some(self.rt.spawn(async move |cx| {
            cx.timer(REFRESH_THROTTLE).await;
            cx.update(|s| {
                s.store.refresh_timer = None;
                s.store.refresh_all();
            });
        }));
    }

    /// `refreshAll`: every collection, in parallel; a commit during a running
    /// refresh queues exactly one more.
    pub fn refresh_all(&mut self) {
        if self.refresh_running {
            self.refresh_again = true;
            return;
        }
        self.refresh_running = true;
        let b = self.backend.clone();
        let channels = self.rt.background(b.channels());
        let summaries = self.rt.background(b.objects());
        let relations = self.rt.background(b.relations());
        let defs = self.rt.background(fetch_defs(b.clone()));
        let agents = self.rt.background(fetch_agents(b.clone()));
        let tags = self.rt.background(fetch_tags(b.clone(), self.author_id().to_string()));
        let prefs = self.rt.background(read_prefs(b));
        let generation = self.generation;
        let epoch = self.prefs_epoch;
        self.rt
            .spawn(async move |cx| {
                let result: Result<_> = async {
                    Ok((
                        channels.await?,
                        summaries.await?,
                        relations.await?,
                        defs.await?,
                        agents.await?,
                        tags.await?,
                        prefs.await,
                    ))
                }
                .await;
                cx.update(|s| {
                    if s.store.generation == generation {
                        s.store.refreshed(result, epoch)
                    }
                });
            })
            .detach();
    }

    /// A refresh landed; `epoch` is the [`Self::prefs_epoch`] it started at.
    #[allow(clippy::type_complexity)]
    fn refreshed(
        &mut self,
        result: Result<(
            Vec<Space>,
            Vec<ObjectSummary>,
            Vec<RelationDef>,
            (Vec<TypeDef>, HashSet<String>),
            Vec<AgentRef>,
            Vec<Tag>,
            Prefs,
        )>,
        epoch: u64,
    ) {
        self.refresh_running = false;
        match result {
            Ok((channels, summaries, mut relations, (types, builtin_ids), agents, tags, prefs)) => {
                for relation in &mut relations {
                    relation.options.sort_by(|a, b| a.order_id.cmp(&b.order_id));
                }
                let known: HashSet<String> = (channels.iter().map(|c| &c.id))
                    .chain(summaries.iter().map(|o| &o.id))
                    .chain(relations.iter().map(|r| &r.id))
                    .chain(types.iter().map(|t| &t.id))
                    .chain(agents.iter().map(|a| &a.id))
                    .cloned()
                    .collect();
                if self.loaded {
                    self.missing.extend(self.known.difference(&known).cloned());
                }
                self.known = known;
                self.channels = channels;
                self.summaries = summaries;
                self.relations = relations;
                self.types = types;
                self.builtin_ids = builtin_ids;
                self.agents = agents;
                self.adopt_tags(tags);
                self.chat_color = prefs.chat_color;
                self.space_order = prefs.space_order;
                if epoch == self.prefs_epoch {
                    self.open_tabs = Some(prefs.open_tabs);
                }
                self.loaded = true;
                if self.bootstrap_held && !self.refresh_again {
                    self.bootstrap_held = false;
                    self.status.bootstrapped = true;
                }
                self.tags_settled |= self.status.bootstrapped;
                self.connection = Connection::Ready;
                if self.status.phase == SyncPhase::Idle {
                    self.status.phase = SyncPhase::Live;
                }
                self.events.push(StoreEvent::Refreshed);
            }
            Err(error) => {
                // The next commit retries; only a never-loaded store shows the failure.
                if !self.loaded {
                    self.connection = Connection::Failed(error.to_string());
                }
                log::warn!("refresh failed: {error:#}");
            }
        }
        if std::mem::take(&mut self.refresh_again) {
            self.schedule_refresh();
        }
    }

    // ------------------------------------------------------------------- tags

    /// The tags a refresh listed, without those read here meanwhile.
    fn adopt_tags(&mut self, mut tags: Vec<Tag>) {
        self.tags_read.retain(|id, at| tags.iter().any(|t| t.id == *id && t.at == *at));
        tags.retain(|t| self.tags_read.get(&t.id) != Some(&t.at));
        if self.tags_settled && tags.iter().any(|t| !self.tags.contains(t)) {
            self.tags_arrived += 1;
        }
        self.tags = tags;
    }

    /// The objects of `space` that tag this person, the newest first.
    pub fn tags_in<'a>(&'a self, space: &'a str) -> impl Iterator<Item = &'a Tag> {
        self.tags.iter().filter(move |t| t.space == space)
    }

    pub fn is_tagged(&self, id: &str) -> bool {
        self.tags.iter().any(|t| t.id == id)
    }

    /// The person saw what tags them on the object `id`: gone here at once, then from the object.
    pub fn read_tag(&mut self, id: &str) {
        let Some(at) = self.tags.iter().position(|t| t.id == id) else {
            return;
        };
        let tag = self.tags.remove(at);
        self.tags_read.insert(tag.id.clone(), tag.at);
        let object = self.fetch_object(id);
        let me = self.author_id().to_string();
        let generation = self.generation;
        self.rt
            .spawn(async move |cx| {
                let written: Result<()> = async {
                    let object = object.await?;
                    let mut entries = (object.field(TAGGED_FIELD))
                        .and_then(|v| v.entries())
                        .cloned()
                        .unwrap_or_default();
                    // Read on another device, or tagged once more since: that one is not read yet.
                    if entries.get(&me).and_then(Value::as_int) != Some(tag.at) {
                        return Ok(());
                    }
                    entries.remove(&me);
                    let writing = cx.update(|s| {
                        (s.store.generation == generation).then(|| match entries.is_empty() {
                            true => note::delete_field(&tag.id, TAGGED_FIELD, s),
                            false => note::set_field(&tag.id, TAGGED_FIELD, Value::map(entries), s),
                        })
                    });
                    if let Some(writing) = writing {
                        writing.await?;
                    }
                    Ok(())
                }
                .await;
                if let Err(error) = written {
                    log::warn!("a tag stays, it could not be taken off: {error:#}");
                    cx.update(|s| {
                        if s.store.generation == generation {
                            s.store.unread_tag(tag);
                        }
                    });
                }
            })
            .detach();
    }

    fn unread_tag(&mut self, tag: Tag) {
        self.tags_read.remove(&tag.id);
        if !self.is_tagged(&tag.id) {
            let at = self.tags.partition_point(|t| t.at > tag.at);
            self.tags.insert(at, tag);
        }
    }

    // ---------------------------------------------------------------- objects

    /// The cached state of `id`, if loaded. Call [`Self::ensure_object`] to load it.
    pub fn object(&self, id: &str) -> Option<Arc<Object>> {
        match self.objects.get(id) {
            Some(ObjectSlot::Ready(object)) => Some(object.clone()),
            _ => None,
        }
    }

    pub fn object_slot(&self, id: &str) -> Option<&ObjectSlot> {
        self.objects.get(id)
    }

    /// Load `id` into the cache unless it is already there or loading.
    pub fn ensure_object(&mut self, id: &str) {
        if id.is_empty() || self.objects.contains_key(id) {
            return;
        }
        self.objects.insert(id.to_string(), ObjectSlot::Loading);
        self.reload_object(id);
    }

    /// Refetch `id`, keeping the previous state visible until the new one arrives.
    /// A request while a fetch is in flight queues exactly one more fetch after
    /// it, so a commit that lands mid-fetch is never lost.
    pub fn reload_object(&mut self, id: &str) {
        if !self.in_flight.insert(id.to_string()) {
            self.reload_again.insert(id.to_string());
            return;
        }
        let fetch = self.rt.background(self.backend.object(id));
        let id = id.to_string();
        let generation = self.generation;
        self.rt
            .spawn(async move |cx| {
                let result = fetch.await;
                cx.update(|s| {
                    if s.store.generation == generation {
                        s.store.reloaded(id, result)
                    }
                });
            })
            .detach();
    }

    fn reloaded(&mut self, id: String, result: Result<Object>) {
        self.in_flight.remove(&id);
        let slot = match result {
            Ok(object) => {
                if object.deleted {
                    self.binned.push(id.clone());
                }
                ObjectSlot::Ready(Arc::new(object))
            }
            Err(error) => match self.objects.get(&id) {
                // Keep a good state over a transient failure.
                Some(ObjectSlot::Ready(object)) => ObjectSlot::Ready(object.clone()),
                _ => ObjectSlot::Failed(error.to_string()),
            },
        };
        self.objects.insert(id.clone(), slot);
        if self.reload_again.remove(&id) {
            self.reload_object(&id);
        }
    }

    /// Fetch `id` fresh (not cached), e.g. for a one-off read.
    pub fn fetch_object(&self, id: &str) -> Task<Result<Object>> {
        self.rt.background(self.backend.object(id))
    }

    // ---------------------------------------------------------------- queries

    /// `fetchQuery`: one page as the body asks.
    pub fn query(&self, mut body: Json) -> Task<Result<QueryResult>> {
        crate::zone::tell(&mut body);
        self.rt.background(self.backend.query(&body))
    }

    /// `fetchAllQuery`: every match, a page at a time.
    pub fn query_all(&self, mut body: Json) -> Task<Result<Vec<QueryRow>>> {
        crate::zone::tell(&mut body);
        self.rt.background(query_all(self.backend.clone(), body))
    }

    // -------------------------------------------------------------- mutations

    /// `/api/mutate` with `now_ms` and the wall-clock offset (`tz_offset_min`)
    /// the planner needs. A cached object named by `object_id` is refetched
    /// right away instead of waiting for its commit event.
    pub fn mutate(&self, action: &str, mut params: JsonMap) -> Task<Result<JsonMap>> {
        params.insert(
            "now_ms".into(),
            json!(chrono::Utc::now().timestamp_millis()),
        );
        params.insert("tz_offset_min".into(), json!(tz_offset_min()));
        self.mutate_platform(action, params)
    }

    /// `/api/mutate` exactly as given: the platform actions (`nostr_key_import`,
    /// `nostr_relays_set`) take no planner clock.
    pub fn mutate_platform(&self, action: &str, params: JsonMap) -> Task<Result<JsonMap>> {
        let object_id = params
            .get("object_id")
            .and_then(Json::as_str)
            .map(str::to_string);
        let task = self.rt.background(self.backend.mutate(action, params));
        self.rt.spawn(async move |cx| {
            let result = task.await;
            if result.is_ok()
                && let Some(id) = object_id
            {
                cx.update(|s| {
                    if s.store.objects.contains_key(&id) {
                        s.store.reload_object(&id);
                    }
                });
            }
            result
        })
    }

    // ------------------------------------------------------------- lookups

    pub fn summary(&self, id: &str) -> Option<&ObjectSummary> {
        self.summaries.iter().find(|s| s.id == id)
    }

    pub fn space(&self, id: &str) -> Option<&Space> {
        self.channels.iter().find(|s| s.id == id)
    }

    /// Spaces in this person's order: `space_order[id] ?? createdAt` (`orderOf`).
    pub fn ordered_spaces(&self) -> Vec<&Space> {
        let order = |s: &Space| {
            self.space_order
                .get(&s.id)
                .copied()
                .unwrap_or(s.created_at as f64)
        };
        let mut spaces: Vec<&Space> = self.channels.iter().collect();
        spaces.sort_by(|a, b| {
            order(a)
                .total_cmp(&order(b))
                .then(a.created_at.cmp(&b.created_at))
        });
        spaces
    }

    /// The relation definition for `key`, preferring `space`'s own over a bundled one.
    pub fn relation(&self, key: &str, space: &str) -> Option<&RelationDef> {
        let mut best = None;
        for relation in self.relations.iter().filter(|r| r.key == key) {
            let owner = relation.space.as_deref().unwrap_or("");
            if owner == space {
                return Some(relation);
            }
            if owner.is_empty() || best.is_none() {
                best = Some(relation);
            }
        }
        best
    }

    /// `layoutOf`: the type object's layout, else the legacy fallback.
    pub fn layout_of(&self, type_key: &str) -> String {
        self.types
            .iter()
            .find(|t| t.key == type_key)
            .map(|t| t.layout.clone())
            .unwrap_or_else(|| {
                if type_key == "task" {
                    "task".into()
                } else {
                    "page".into()
                }
            })
    }

    /// Whether a type or a property is Roostr's own: built in, or a default every space gets.
    pub fn is_builtin(&self, id: &str) -> bool {
        self.builtin_ids.contains(id)
    }

    pub fn agent(&self, id: &str) -> Option<&AgentRef> {
        self.agents.iter().find(|a| a.id == id)
    }

    pub fn author_id(&self) -> &str {
        self.settings.as_ref().map_or("", |s| s.author_id.as_str())
    }
}

/// Local wall-clock offset in minutes east of UTC (`-getTimezoneOffset()`).
pub fn tz_offset_min() -> i32 {
    chrono::Local::now().offset().local_minus_utc() / 60
}

/// `fetchAllQuery`: every match, a page at a time. Run it through
/// [`roostr_rt::Executor::background`].
pub async fn query_all(backend: Arc<dyn Backend>, body: Json) -> Result<Vec<QueryRow>> {
    let page = |offset: u64| -> BoxFuture<Result<QueryResult>> {
        let mut body = body.clone();
        if let Some(map) = body.as_object_mut() {
            map.insert("offset".into(), json!(offset));
            map.insert("limit".into(), json!(QUERY_PAGE));
        }
        backend.query(&body)
    };
    let first = page(0).await?;
    if first.records.len() as u64 >= first.total {
        return Ok(first.records);
    }
    let total = first.total;
    let mut out = first.records;
    while (out.len() as u64) < total {
        let next = page(out.len() as u64).await?;
        if next.records.is_empty() {
            break; // a concurrent delete shrank the set
        }
        out.extend(next.records);
    }
    Ok(out)
}

/// Type and property definition records: the type list and the built-in marks.
async fn fetch_defs(backend: Arc<dyn Backend>) -> Result<(Vec<TypeDef>, HashSet<String>)> {
    let records = query_all(
        backend,
        json!({ "filters": [{ "key": "typeKey", "condition": "in", "value": ["type", "relation"] }] }),
    )
    .await?;
    let builtin_ids: HashSet<String> = records
        .iter()
        .filter(|r| {
            r.fields.get("bundled").and_then(|v| v.bool_value) == Some(true)
                || r.fields.get("system").and_then(|v| v.bool_value) == Some(true)
        })
        .map(|r| r.id.clone())
        .collect();
    let mut types: Vec<TypeDef> = records
        .iter()
        .filter(|r| r.type_key == "type")
        .map(|r| {
            let s = |k: &str| field_str(&r.fields, k).to_string();
            let layout = s("layout");
            TypeDef {
                id: r.id.clone(),
                key: s("key"),
                name: s("name"),
                icon: s("iconEmoji"),
                layout: if layout.is_empty() {
                    "page".into()
                } else {
                    layout
                },
                default_template_id: s("default_template_id"),
                space: s("channel"),
            }
        })
        .filter(|t| !t.key.is_empty())
        .collect();
    types.sort_by_cached_key(|t| t.name.to_lowercase());
    Ok((types, builtin_ids))
}

async fn fetch_agents(backend: Arc<dyn Backend>) -> Result<Vec<AgentRef>> {
    Ok(query_all(backend, json!({ "type": "agent" }))
        .await?
        .into_iter()
        .map(|r| AgentRef {
            name: field_str(&r.fields, "name").to_string(),
            icon: field_str(&r.fields, "iconEmoji").to_string(),
            channel: field_str(&r.fields, "channel").to_string(),
            chat_color: normalize_hex(field_str(&r.fields, "chat_color")).unwrap_or_default(),
            served_by: field_str(&r.fields, "served_by").to_string(),
            id: r.id,
        })
        .collect())
}

/// What tags the person `me`, the newest first. The engine leaves out what is in the bin.
async fn fetch_tags(backend: Arc<dyn Backend>, me: String) -> Result<Vec<Tag>> {
    if me.is_empty() {
        return Ok(Vec::new());
    }
    let body = json!({
        "filters": [{ "key": TAGGED_FIELD, "condition": "notEmpty" }],
        "fields": ["channel", TAGGED_FIELD],
    });
    let mut tags: Vec<Tag> = query_all(backend, body)
        .await?
        .into_iter()
        .filter_map(|r| {
            let at = r.fields.get(TAGGED_FIELD)?.entries()?.get(&me)?.as_int()?;
            // A space's own chat is in that space.
            let space = match r.type_key.as_str() {
                "channel" => r.id.clone(),
                _ => field_str(&r.fields, "channel").to_string(),
            };
            Some(Tag { id: r.id, space, at })
        })
        .collect();
    tags.sort_by_key(|t| std::cmp::Reverse(t.at));
    Ok(tags)
}

/// The preferences a refresh reads ([`read_prefs`]).
struct Prefs {
    chat_color: String,
    space_order: HashMap<String, f64>,
    open_tabs: Option<OpenTabs>,
}

/// `userPrefs.read`: chat color, space order and the open tabs, defaults
/// when absent; `open_tabs` is `None` when the preferences could not be read.
async fn read_prefs(backend: Arc<dyn Backend>) -> Prefs {
    let Ok(prefs) = backend.object(USER_PREFS_ID).await else {
        return Prefs {
            chat_color: DEFAULT_CHAT_COLOR.to_string(),
            space_order: HashMap::new(),
            open_tabs: None,
        };
    };
    let chat_color = normalize_hex(prefs.field_str("chat_color"))
        .unwrap_or_else(|| DEFAULT_CHAT_COLOR.to_string());
    let space_order = prefs
        .field("space_order")
        .and_then(|v| v.entries())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|(id, v)| Some((id.clone(), v.as_number()?)))
                .collect()
        })
        .unwrap_or_default();
    let open_tabs = Some(
        prefs
            .field(OPEN_TABS_FIELD)
            .map(crate::nav::open_tabs_from)
            .unwrap_or_default(),
    );
    Prefs {
        chat_color,
        space_order,
        open_tabs,
    }
}
