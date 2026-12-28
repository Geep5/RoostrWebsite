//! [`ReplicaBackend`]: records + query + mutate + relay sync behind
//! [`roostr_core::Backend`]; all state lives on this device.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use anyhow::{Result, anyhow, bail};
use futures::StreamExt as _;
use futures::channel::mpsc;
use futures::lock::Mutex as AsyncMutex;
use parking_lot::Mutex;
use roostr_core::backend::{Backend, BackendEvent, JsonMap};
use roostr_core::types::{
    Object, ObjectSummary, QueryResult, RelationDef, RelationOption, Settings, Space, SpaceMember,
    SyncPhase, SyncStatus, is_system_type,
};
use roostr_engine::{
    Change, Engine, MutationRequest, MutationResponse, QueryUpdate, ServingInputs, VanishCandidate,
    unpack_core_value_maps,
};
use roostr_nostr::Keys;
use roostr_nostr::spacekeys::{SpaceKeyring, space_owner};
use roostr_replica_store::Store;
use roostr_rt::{BoxFuture, BoxStream};
use serde_json::{Value as Json, json};

use crate::account::{AccountHost, AccountSync, SharedSpaceInfo, invite};
use crate::device::DeviceInfo;
use crate::identity;
use crate::keyring::{KvSpaceKeyring, SPACE_KEYS};
use crate::local::LocalKv;
use crate::records::upgrade::Source;
use crate::records::{RecordHost, RecordSync, Records, StreamKey};
use crate::rt;

/// The synced vanish ledger object (`src/vanish.odin`).
const VANISH_LOG_ID: &str = "__vanished__";
/// Device-local key of the relay list.
pub const RELAYS: &str = "roostr-relays";

/// The relays this device syncs through: never-configured devices get the default; a stored list
/// (even empty) is the user's choice.
pub fn stored_relays(kv: &dyn LocalKv) -> Vec<String> {
    let default = || roostr_nostr::DEFAULT_RELAYS.iter().map(|s| s.to_string()).collect();
    match kv.get(RELAYS) {
        None => default(),
        Some(text) => serde_json::from_str::<Option<Vec<String>>>(&text)
            .ok()
            .flatten()
            .unwrap_or_else(default),
    }
}

/// The kind-0 profile cache.
pub const PROFILE: &str = "roostr-profile";
/// Device-local: this install's stable id, the device the directories'
/// per-device counts are written under (`docs/state-sync.md`, "Directories").
pub const DEVICE_ID: &str = "roostr-device-id";
/// Everything a replica runs on: built by [`ReplicaBackend::open_native`] /
/// [`ReplicaBackend::open_browser`], or by hand in tests.
pub struct ReplicaParts {
    pub engine: Engine,
    pub store: Arc<dyn Store>,
    pub kv: Arc<dyn LocalKv>,
}

/// One upcoming occurrence of a recurring object, for device reminders
/// (iOS `Occurrence`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Occurrence {
    pub object_id: String,
    pub name: String,
    pub type_key: String,
    /// Epoch ms of the occurrence (`repeat.next`).
    pub at: i64,
    /// Assigned to an agent: it runs on the machine serving the space, not here.
    pub agent_owned: bool,
}

impl Occurrence {
    /// `"<objectId>:<at>"`: one notification per occurrence.
    pub fn id(&self) -> String {
        format!("{}:{}", self.object_id, self.at)
    }
}

/// The daemon-less backend. Cheap to clone.
#[derive(Clone)]
pub struct ReplicaBackend {
    inner: Arc<Inner>,
}

struct Session {
    keys: Keys,
    author: String,
    account: AccountSync,
    records: RecordSync,
}

#[derive(Default)]
struct State {
    /// Object states (plain maps, as `/api/objects/:id` serves them): each
    /// record's view.
    states: HashMap<String, Arc<Json>>,
    /// Ids the synced ledger says are gone.
    vanished: HashSet<String>,
    dirty: HashSet<String>,
    all_dirty: bool,
    /// What changed since the last query push.
    query_upserted: HashSet<String>,
    query_removed: HashSet<String>,
    /// Engine generation the query cache was loaded for (`needsColdLoad`).
    query_generation: Option<u64>,
    status: SyncStatus,
    logging_out: bool,
    mutations: usize,
    shared_refreshes: usize,
    /// The spaces whose changes go out in their own stream; every other
    /// space's go out in the personal one.
    shared_spaces: HashSet<String>,
    /// This session wrote its device record ([`Inner::spawn_device_record`]).
    device_written: bool,
}

struct Inner {
    engine: Engine,
    store: Arc<dyn Store>,
    records: Arc<Records>,
    kv: Arc<dyn LocalKv>,
    keyring: Arc<KvSpaceKeyring>,
    session: Mutex<Option<Arc<Session>>>,
    state: Mutex<State>,
    listeners: Mutex<Vec<mpsc::UnboundedSender<BackendEvent>>>,
    start_lock: AsyncMutex<()>,
    ensure_lock: AsyncMutex<()>,
    /// A claim is a read/plan/commit transaction, not one engine call.
    mutation_lock: AsyncMutex<()>,
    /// The engine's query cache: pushes, queries and plans never interleave.
    cache_lock: AsyncMutex<()>,
    refresh_lock: AsyncMutex<()>,
    /// What this replica's device record calls it.
    device: DeviceInfo,
    /// Makes this device's id once: two first readers at once would each make their own.
    device_id_lock: Mutex<()>,
}

fn now_ms() -> i64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn field<'a>(o: &'a Json, key: &str) -> &'a Json {
    &o["fields"][key]
}

fn fstr<'a>(o: &'a Json, key: &str) -> &'a str {
    field(o, key)["stringValue"].as_str().unwrap_or("")
}

fn fbool(o: &Json, key: &str) -> bool {
    field(o, key)["boolValue"].as_bool() == Some(true)
}

/// A Map value's member, whichever form the state carries: an object, or
/// `[key, value]` pairs.
fn map_member<'a>(value: &'a Json, key: &str) -> Option<&'a Json> {
    let entries = &value["mapValue"]["entries"];
    if let Some(map) = entries.as_object() {
        return map.get(key);
    }
    entries.as_array()?.iter().find_map(|pair| {
        let pair = pair.as_array().filter(|pair| pair.len() == 2)?;
        (pair[0].as_str() == Some(key)).then(|| &pair[1])
    })
}

/// `repeat`'s map entries.
fn repeat_entry<'a>(o: &'a Json, key: &str) -> Option<&'a Json> {
    map_member(field(o, "repeat"), key)
}

/// protobuf int64 as JSON: a number, or a string.
fn int_of(v: &Json) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_f64().map(|f| f as i64))
        .or_else(|| v.as_str()?.parse().ok())
}

fn fint(o: &Json, key: &str) -> Option<i64> {
    int_of(&field(o, key)["intValue"])
}

fn type_key(o: &Json) -> &str {
    o["typeKey"].as_str().unwrap_or("")
}

fn deleted(o: &Json) -> bool {
    o["deleted"].as_bool() == Some(true)
}

fn created_at(o: &Json) -> i64 {
    int_of(&o["createdAt"]).unwrap_or(0)
}

/// `valuesValue.items[].mapValue.entries` of a list field.
fn entries<'a>(o: &'a Json, key: &str) -> impl Iterator<Item = &'a Json> {
    field(o, key)["valuesValue"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| &item["mapValue"]["entries"])
        .filter(|e| e.is_object())
}

fn entry_str<'a>(entry: &'a Json, key: &str) -> &'a str {
    entry[key]["stringValue"].as_str().unwrap_or("")
}

/// objectId → owning space id ("" = personal). Channels own themselves.
fn space_of_state(o: &Json) -> String {
    if type_key(o) == "channel" {
        o["id"].as_str().unwrap_or("").to_string()
    } else {
        fstr(o, "channel").to_string()
    }
}

/// Every string in `value`, each once.
fn strings(value: &Json, out: &mut Vec<String>) {
    match value {
        Json::String(s) if !out.contains(s) => out.push(s.clone()),
        Json::Array(items) => items.iter().for_each(|item| strings(item, out)),
        Json::Object(entries) => entries.values().for_each(|item| strings(item, out)),
        _ => {}
    }
}

/// An object as the engine's query cache holds it: queries read fields and
/// text blocks only (filters, sorts, full-text search, the snippet), so
/// conversations, files and embeds stay out. A whole vault's states (a phone
/// holding ~7,600 objects, 60 MB of JSON - most of it agent and chat
/// transcripts) passed the cache's memory limit and the vault would not
/// open; text-only it is ~25 MB.
fn query_state(o: &Json) -> Json {
    let Json::Object(map) = o else {
        return o.clone();
    };
    // Copies only what the cache keeps: transcripts are most of a vault.
    Json::Object(
        map.iter()
            .map(|(k, v)| match (k.as_str(), v) {
                ("blocks", Json::Array(blocks)) => (
                    k.clone(),
                    Json::Array(
                        blocks
                            .iter()
                            .filter(|b| b.get("content").is_some_and(|c| c.get("text").is_some()))
                            .cloned()
                            .collect(),
                    ),
                ),
                _ => (k.clone(), v.clone()),
            })
            .collect(),
    )
}

fn heads(o: &Json) -> Vec<&str> {
    o["heads"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .collect()
}

impl ReplicaBackend {
    #[allow(clippy::arc_with_non_send_sync)]
    pub async fn open(parts: ReplicaParts) -> Result<Self> {
        let records = Records::open(parts.store.clone()).await?;
        Ok(Self {
            inner: Arc::new(Inner {
                engine: parts.engine,
                store: parts.store,
                records: Arc::new(records),
                keyring: Arc::new(KvSpaceKeyring::new(parts.kv.clone())),
                kv: parts.kv,
                session: Mutex::new(None),
                state: Mutex::new(State {
                    all_dirty: true,
                    ..State::default()
                }),
                listeners: Mutex::new(Vec::new()),
                start_lock: AsyncMutex::new(()),
                ensure_lock: AsyncMutex::new(()),
                mutation_lock: AsyncMutex::new(()),
                cache_lock: AsyncMutex::new(()),
                refresh_lock: AsyncMutex::new(()),
                device: DeviceInfo::this_platform(),
                device_id_lock: Mutex::new(()),
            }),
        })
    }

    /// This device's records.
    pub fn records(&self) -> Arc<Records> {
        self.inner.records.clone()
    }

    /// The running record sync, if any (tests, diagnostics).
    pub fn record_sync(&self) -> Option<RecordSync> {
        self.inner.session().map(|s| s.records.clone())
    }

    /// The desktop replica in `dir` (created): `replica.sqlite` and the
    /// private `local.json` (key, space keys, relays; mode 0600).
    #[cfg(not(target_family = "wasm"))]
    pub async fn open_native(dir: &std::path::Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let store = roostr_replica_store::SqliteStore::open(dir.join("replica.sqlite")).await?;
        let kv = crate::local::FileLocalKv::open(dir.join("local.json"))?;
        Self::open(ReplicaParts {
            engine: Engine::native()?,
            store: Arc::new(store),
            kv: Arc::new(kv),
        })
        .await
    }

    /// The default desktop replica directory: `$ROOSTR_REPLICA_DIR`, else
    /// `<data dir>/Roostr/replica`.
    #[cfg(not(target_family = "wasm"))]
    pub fn default_dir() -> std::path::PathBuf {
        if let Some(dir) = std::env::var_os("ROOSTR_REPLICA_DIR") {
            return dir.into();
        }
        dirs::data_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("Roostr")
            .join("replica")
    }

    /// The browser replica: IndexedDB `roostr-replica`, the page's
    /// `localStorage`, the site's engine.wasm from `source`.
    #[cfg(target_family = "wasm")]
    #[allow(clippy::arc_with_non_send_sync)]
    pub async fn open_browser(source: &roostr_engine::WebSource) -> Result<Self> {
        use roostr_replica_store::IdbStore;
        Self::open(ReplicaParts {
            engine: Engine::load(source).await?,
            store: Arc::new(IdbStore::open(IdbStore::DEFAULT_NAME).await?),
            kv: Arc::new(crate::local::BrowserLocalKv),
        })
        .await
    }

    pub fn kv(&self) -> Arc<dyn LocalKv> {
        self.inner.kv.clone()
    }

    pub fn has_key(&self) -> bool {
        identity::load(&*self.inner.kv).is_some()
    }

    /// The current sync status (`backend.status`).
    pub fn status(&self) -> SyncStatus {
        self.inner.state.lock().status.clone()
    }

    /// Start the replica now (lazily done by every read).
    pub async fn start(&self) -> Result<()> {
        self.inner.ready().await.map(|_| ())
    }

    pub fn stop(&self) {
        self.inner.stop();
    }

    /// Reconnect every relay and catch up (foregrounding, network changes).
    pub fn resume(&self) {
        if let Some(session) = self.inner.session() {
            session.account.resume();
            session.records.resume();
        }
    }

    /// Settings → "Reveal private key": `(nsec, hex)`.
    pub fn export_key(&self) -> Result<(String, String)> {
        let keys = identity::load(&*self.inner.kv).ok_or_else(|| anyhow!("no key"))?;
        Ok((keys.nsec(), keys.secret_hex()))
    }

    /// Log out on this device: refuses while changes are unpublished, then
    /// stops sync, erases the local replica and forgets the identity. The
    /// relays keep the encrypted history.
    pub async fn logout(&self) -> Result<()> {
        self.inner.logout().await
    }

    /// This identity's kind-0 profile from the relays (the cache when none answers).
    pub async fn profile(&self) -> Result<roostr_nostr::profile::Profile> {
        self.inner.profile().await
    }

    /// Merge-publish a kind-0 patch; resolves to the published profile.
    pub async fn save_profile(
        &self,
        patch: roostr_nostr::profile::Profile,
    ) -> Result<roostr_nostr::profile::Profile> {
        self.inner.save_profile(patch).await
    }

    pub fn cached_profile(&self) -> roostr_nostr::profile::Profile {
        self.inner.cached_profile()
    }

    pub fn relays(&self) -> Vec<String> {
        self.inner.relays()
    }

    pub fn keyring(&self) -> Arc<KvSpaceKeyring> {
        self.inner.keyring.clone()
    }

    /// This identity's keys, when it has one.
    pub fn keys(&self) -> Option<Keys> {
        identity::load(&*self.inner.kv)
    }

    /// Live recurring objects whose current occurrence is still ahead of
    /// `after` (epoch ms), soonest first, at most `limit`. The engine keeps
    /// `repeat.next`; this only reads it.
    pub async fn upcoming_occurrences(&self, after: i64, limit: usize) -> Result<Vec<Occurrence>> {
        self.inner.upcoming_occurrences(after, limit).await
    }
}

impl Inner {
    fn session(&self) -> Option<Arc<Session>> {
        self.session.lock().clone()
    }

    fn emit(&self, event: BackendEvent) {
        self.listeners
            .lock()
            .retain(|tx| tx.unbounded_send(event.clone()).is_ok());
    }

    fn notify(&self, ids: &[String]) {
        for id in ids {
            self.emit(BackendEvent::Committed(id.clone()));
        }
    }

    fn relays(&self) -> Vec<String> {
        stored_relays(&*self.kv)
    }

    // ------------------------------------------------------------ lifecycle

    /// Starts once per identity; every read goes through it.
    #[allow(clippy::arc_with_non_send_sync)]
    async fn ready(self: &Arc<Self>) -> Result<Arc<Session>> {
        if let Some(session) = self.session() {
            return Ok(session);
        }
        let _start = self.start_lock.lock().await;
        if let Some(session) = self.session() {
            return Ok(session);
        }
        if self.state.lock().logging_out {
            bail!("Logout in progress");
        }
        let keys = identity::load(&*self.kv).ok_or_else(|| anyhow!("no key"))?;
        self.upgrade(&keys).await?;
        self.state.lock().all_dirty = true;
        let session = Arc::new(self.new_session(keys)?);
        self.begin(session.clone()).await;
        Ok(session)
    }

    /// What the old sync left here becomes records ([`crate::records::upgrade`]).
    async fn upgrade(&self, keys: &Keys) -> Result<()> {
        let records = &self.records;
        let spaces: Vec<StreamKey> = self
            .keyring
            .all()
            .map_err(|e| anyhow!("{e}"))?
            .iter()
            .filter_map(|(id, entry)| StreamKey::space(id, &entry.key, "").ok())
            .collect();
        let progress = |done: usize, total: usize| {
            self.emit_detail(Some(format!(
                "Updating what this device holds · {} of {}",
                roostr_core::sync_status::count(done as u64),
                roostr_core::sync_status::count(total as u64)
            )));
        };
        let upgraded = async {
            if records.upgrade_due(Source::Replica).await? {
                records
                    .upgrade(Source::Replica, &*self.store, &self.engine, keys, &spaces, progress)
                    .await?;
            }
            #[cfg(target_family = "wasm")]
            if records.upgrade_due(Source::Svelte).await? {
                use roostr_replica_store::svelte_import::{SVELTE_DB, SvelteVault};
                let vault = SvelteVault::open(SVELTE_DB, &self.engine, keys.pubkey(), &keys.author_id()).await;
                match vault {
                    Ok(Some(vault)) => {
                        records
                            .upgrade(Source::Svelte, &vault, &self.engine, keys, &spaces, progress)
                            .await?
                    }
                    Ok(None) => records.upgrade_settled(Source::Svelte).await?,
                    // Never keeps this app's own vault shut: tried again on the next start.
                    Err(error) => log::warn!("[replica] the earlier app's vault is not readable: {error}"),
                }
            }
            anyhow::Ok(())
        }
        .await;
        if self.state.lock().status.detail.is_some() {
            self.emit_detail(None);
        }
        upgraded
    }

    #[allow(clippy::arc_with_non_send_sync)]
    fn new_session(self: &Arc<Self>, keys: Keys) -> Result<Session> {
        let host = Arc::new(Host(Arc::downgrade(self)));
        let records = RecordSync::new(keys.clone(), self.relays(), self.records.clone(), host.clone())?;
        let account = AccountSync::new(
            keys.clone(),
            self.relays(),
            self.keyring.clone(),
            self.kv.clone(),
            host,
        );
        Ok(Session {
            author: keys.author_id(),
            keys,
            account,
            records,
        })
    }

    /// `session` is the running one from here on: its spaces are known
    /// before its records sync, which asks which stream an object is in.
    async fn begin(self: &Arc<Self>, session: Arc<Session>) {
        *self.session.lock() = Some(session.clone());
        self.state.lock().device_written = false;
        self.refresh_shared().await;
        session.account.start();
        rt::spawn(async move {
            if let Err(error) = session.records.start().await {
                log::warn!("[replica] record sync start failed: {error:#}");
            }
        });
    }

    fn stop(&self) {
        if let Some(session) = self.session.lock().take() {
            session.account.stop();
            session.records.stop();
        }
    }

    /// Relays changed: the running sync moves to the new list.
    async fn restart_sync(self: &Arc<Self>) -> Result<()> {
        let _start = self.start_lock.lock().await;
        let Some(old) = self.session() else {
            return Ok(());
        };
        self.stop();
        let session = Arc::new(self.new_session(old.keys.clone())?);
        self.begin(session).await;
        Ok(())
    }

    async fn logout(self: &Arc<Self>) -> Result<()> {
        {
            let mut st = self.state.lock();
            if st.logging_out || st.mutations > 0 || st.shared_refreshes > 0 {
                bail!("Wait for the current save before logging out");
            }
            st.logging_out = true;
        }
        let result = async {
            if !self.records.store().journal().await?.is_empty() {
                bail!(
                    "Unpublished changes remain on this device. Connect to a relay or explicitly export them before logging out."
                );
            }
            self.refuse_losing_old().await?;
            self.stop();
            self.store.clear().await?;
            for key in [SPACE_KEYS, PROFILE] {
                self.kv.set(key, None);
            }
            identity::clear(&*self.kv);
            self.engine.reset_all().await;
            let mut st = self.state.lock();
            *st = State {
                all_dirty: true,
                logging_out: true,
                ..State::default()
            };
            Ok(())
        }
        .await;
        self.state.lock().logging_out = false;
        result
    }

    /// Fails while this device has the only copy of something from before
    /// records (`records/upgrade.rs`).
    async fn refuse_losing_old(self: &Arc<Self>) -> Result<()> {
        let mut only = self.records.only_here().await?;
        if only.is_empty() {
            return Ok(());
        }
        let gone = Host(Arc::downgrade(self)).vanished(only.clone()).await?;
        only.retain(|id| !gone.contains(id));
        let Some(first) = only.first() else {
            return Ok(());
        };
        let view = self.records.view(first).await?;
        let name = view.as_ref().map(|view| fstr(view, "name")).filter(|name| !name.is_empty()).unwrap_or(first);
        let rest = match only.len() - 1 {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        bail!(
            "Unpublished changes remain on this device: no relay has “{name}”{rest}, written before an update. Logging out would erase the only copy."
        );
    }

    // ---------------------------------------------------------------- states

    /// Recompute dirty states: a read waits for the pass already running and
    /// runs at most one more, covering everything dirtied before it was made.
    async fn ensure(self: &Arc<Self>) -> Result<()> {
        let _pass = self.ensure_lock.lock().await;
        let needed = {
            let st = self.state.lock();
            st.all_dirty || !st.dirty.is_empty()
        };
        if needed {
            self.rebuild_states().await?;
        }
        Ok(())
    }

    async fn rebuild_states(self: &Arc<Self>) -> Result<()> {
        let all = std::mem::take(&mut self.state.lock().all_dirty);
        let ids: Vec<String> = self.state.lock().dirty.drain().collect();
        let rebuilt = async {
            if all {
                self.state.lock().vanished.clear();
                self.restore_records().await?;
            } else {
                for id in &ids {
                    let view = self.records.view(id).await?;
                    self.set_state(id, view);
                }
            }
            self.enforce_vanished(all, &ids).await
        }
        .await;
        if rebuilt.is_err() {
            // An interrupted pass must run again, or objects it never
            // reached stay missing for the session.
            let mut st = self.state.lock();
            st.all_dirty |= all;
            st.dirty.extend(ids);
        }
        rebuilt
    }

    /// Shows `detail` as what the replica is doing before its sync runs
    /// (a backfill's detail, which the boot screen shows), or clears it.
    fn emit_detail(&self, detail: Option<String>) {
        let next = {
            let mut st = self.state.lock();
            st.status.phase = if detail.is_some() {
                SyncPhase::Backfill
            } else {
                SyncPhase::Idle
            };
            st.status.detail = detail;
            st.status.clone()
        };
        self.emit(BackendEvent::Status(next));
    }

    /// Every record's view is the state; states of objects without a record go.
    async fn restore_records(&self) -> Result<()> {
        let all = self.records.all().await?;
        let held: HashSet<&str> = all.iter().map(|r| r.object_id.as_str()).collect();
        let gone: Vec<String> = {
            let st = self.state.lock();
            st.states
                .keys()
                .filter(|id| !held.contains(id.as_str()))
                .cloned()
                .collect()
        };
        for id in gone {
            self.set_state(&id, None);
        }
        for record in &all {
            self.set_state(&record.object_id, Some(crate::records::view_of(record)));
        }
        Ok(())
    }

    /// One object's record view in (or, `None`, out of) the states.
    fn set_state(&self, id: &str, view: Option<Json>) {
        let mut st = self.state.lock();
        match view {
            None => {
                if st.states.remove(id).is_some() {
                    st.query_removed.insert(id.to_string());
                }
            }
            Some(view) => {
                if st
                    .states
                    .get(id)
                    .is_none_or(|previous| heads(previous) != heads(&view))
                {
                    st.query_upserted.insert(id.to_string());
                }
                st.states.insert(id.to_string(), Arc::new(view));
            }
        }
    }

    /// The ledger wins over whatever is held:
    /// every state when `all` (or the ledger is among `touched`), else
    /// `touched`. A full pass starts its vanished set afresh.
    async fn enforce_vanished(self: &Arc<Self>, all: bool, touched: &[String]) -> Result<()> {
        let ledger_changed = touched.iter().any(|id| id == VANISH_LOG_ID);
        let sweep = all || ledger_changed;
        let (ledger, candidates) = {
            let st = self.state.lock();
            if !sweep && st.vanished.is_empty() {
                return Ok(());
            }
            let pick = |o: &Arc<Json>| VanishCandidate {
                id: o["id"].as_str().unwrap_or("").to_string(),
                channel: fstr(o, "channel").to_string(),
            };
            let candidates: Vec<VanishCandidate> = if sweep {
                st.states.values().map(pick).collect()
            } else {
                touched
                    .iter()
                    .filter_map(|id| st.states.get(id))
                    .map(pick)
                    .collect()
            };
            (st.states.get(VANISH_LOG_ID).cloned(), candidates)
        };
        let entries = self.engine.vanished(ledger.as_deref(), &candidates).await?;
        {
            let mut st = self.state.lock();
            for entry in entries {
                if st.states.remove(&entry.object_id).is_some() {
                    st.query_removed.insert(entry.object_id.clone());
                }
                st.vanished.insert(entry.object_id);
            }
        }
        if ledger_changed && !all {
            self.spawn_refresh();
        }
        Ok(())
    }

    fn states_snapshot(&self) -> Vec<Arc<Json>> {
        self.state.lock().states.values().cloned().collect()
    }

    // --------------------------------------------------------------- shared

    /// [`Inner::refresh_shared`] in the background. Boxed with its bounds
    /// spelled out: the refresh reads states, and reading them can schedule one.
    fn spawn_refresh(self: &Arc<Self>) {
        let this = self.clone();
        let refresh: BoxFuture<()> = Box::pin(async move { this.refresh_shared().await });
        rt::spawn(refresh);
    }

    /// Hand the sync layer the shared view built
    /// from the keyring and member fields, publish allowlists, owe the
    /// h-deletions of vanished spaces and send owner key wraps.
    async fn refresh_shared(self: &Arc<Self>) {
        let Some(session) = self.session() else {
            return;
        };
        if self.state.lock().logging_out {
            return;
        }
        let _one = self.refresh_lock.lock().await;
        self.state.lock().shared_refreshes += 1;
        if let Err(error) = self.refresh_shared_inner(&session).await {
            log::warn!("[replica] shared-space refresh failed: {error:#}");
        }
        self.state.lock().shared_refreshes -= 1;
    }

    async fn refresh_shared_inner(self: &Arc<Self>, session: &Session) -> Result<()> {
        let my_pk = session.keys.pubkey().to_string();
        let keys = self.keyring.all().map_err(|e| anyhow!("{e}"))?;
        self.ensure().await?;
        let mut infos = Vec::new();
        let mut members_by_space: HashMap<String, Vec<String>> = HashMap::new();
        let mut name_by_space: HashMap<String, String> = HashMap::new();
        let mut members_unknown_spaces: HashSet<String> = HashSet::new();
        let (vanished, ledger) = {
            let st = self.state.lock();
            for (space_id, entry) in &keys {
                if entry.key.len() != 64 || st.vanished.contains(space_id) {
                    continue;
                }
                let state = st.states.get(space_id);
                let mut writers = vec![entry.owner.clone().unwrap_or_else(|| my_pk.clone())];
                let mut member_hexes = Vec::new();
                for e in state.into_iter().flat_map(|s| entries(s, "members")) {
                    if let Some(hex) = roostr_nostr::keys::npub_to_hex(entry_str(e, "npub")) {
                        if entry_str(e, "role") == "writer" && !writers.contains(&hex) {
                            writers.push(hex.clone());
                        }
                        member_hexes.push(hex);
                    }
                }
                if member_hexes.is_empty() {
                    // A key made here for a space nobody joined: the personal path.
                    if entry.owner.is_none() {
                        continue;
                    }
                    // A key from the account's keyring backup (owner = us): the
                    // space was shared on another device of the account, and its
                    // member list lives in its stream, where that device
                    // publishes the space object - follow it to learn them.
                    // Until then no allowlist, which would shut the members out.
                    if entry.owner.as_deref() == Some(my_pk.as_str()) {
                        members_unknown_spaces.insert(space_id.clone());
                    }
                }
                members_by_space.insert(space_id.clone(), member_hexes);
                name_by_space.insert(
                    space_id.clone(),
                    state.map_or("", |s| fstr(s, "name")).to_string(),
                );
                infos.push(SharedSpaceInfo {
                    space_id: space_id.clone(),
                    key_hex: entry.key.clone(),
                    key_id: entry.key_id as i64,
                    writers,
                    owner: entry.owner.clone(),
                });
            }
            (
                !st.vanished.is_empty(),
                st.states.get(VANISH_LOG_ID).cloned(),
            )
        };
        {
            // A space that is here and has no members is private, whatever its key says: every
            // space gets one as it is made. Its stream is only read, in case it is shared after all.
            let mut st = self.state.lock();
            let sent = infos.iter().map(|i| &i.space_id);
            let sent = sent.filter(|id| !(members_unknown_spaces.contains(*id) && st.states.contains_key(*id)));
            st.shared_spaces = sent.cloned().collect();
        }
        session.account.set_shared_spaces(infos.clone());
        let spaces = infos
            .iter()
            .map(|info| {
                let owner = info.owner.clone().unwrap_or_else(|| my_pk.clone());
                (info.space_id.clone(), info.key_hex.clone(), owner)
            })
            .collect();
        session.records.set_spaces(spaces).await?;

        // A vanished space whose key is still here owes the relays one h-deletion.
        if vanished {
            let ledger_entries = self.engine.vanished(ledger.as_deref(), &[]).await?;
            for entry in ledger_entries {
                let Some(key) = keys.get(&entry.object_id) else {
                    continue;
                };
                if entry.left || key.key.len() != 64 {
                    continue;
                }
                session
                    .account
                    .publish_space_deletion(entry.object_id.clone(), key.key.clone())
                    .await;
            }
        }

        // Owner duty: every member holds the current key.
        for info in &infos {
            if info.owner.as_deref().is_some_and(|o| o != my_pk) {
                continue;
            }
            let members = members_by_space
                .get(&info.space_id)
                .cloned()
                .unwrap_or_default();
            if members.is_empty() {
                continue;
            }
            session
                .account
                .send_invite_wraps(
                    info.space_id.clone(),
                    info.key_hex.clone(),
                    info.key_id,
                    name_by_space
                        .get(&info.space_id)
                        .cloned()
                        .unwrap_or_default(),
                    members,
                )
                .await;
        }

        let mut owned_writers: Vec<String> = Vec::new();
        let mut any_owned = false;
        // Publishing without knowing an owned space's members would shut them out.
        let mut members_unknown = false;
        for info in infos
            .iter()
            .filter(|i| i.owner.as_deref().is_none_or(|o| o == my_pk))
        {
            any_owned = true;
            members_unknown |= members_unknown_spaces.contains(&info.space_id);
            for w in &info.writers {
                if !owned_writers.contains(w) {
                    owned_writers.push(w.clone());
                }
            }
        }
        if any_owned && !members_unknown {
            session.account.publish_allowlist(owned_writers).await;
        }
        Ok(())
    }

    /// This install's stable id ([`DEVICE_ID`]), made on first use.
    fn device_id(&self) -> String {
        let _one = self.device_id_lock.lock();
        if let Some(id) = self.kv.get(DEVICE_ID).filter(|id| !id.is_empty()) {
            return id;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.kv.set(DEVICE_ID, Some(&id));
        id
    }

    // -------------------------------------------------------------- devices

    /// This device's record (`device_seen`, glonOdin `core/device.odin`),
    /// once a session and only when everything is here, so what another
    /// device wrote about it (a person's name for it) is known. The planner
    /// writes only what changed, and `last_seen` alone at most every 30 minutes.
    fn spawn_device_record(self: &Arc<Self>) {
        if std::mem::replace(&mut self.state.lock().device_written, true) {
            return;
        }
        let this = self.clone();
        let write: BoxFuture<()> = Box::pin(async move {
            let mut params = JsonMap::new();
            params.insert(
                "object_id".into(),
                json!(roostr_core::devices::record_id(&this.device_id())),
            );
            params.insert("name".into(), json!(this.device.name));
            params.insert("kind".into(), json!(this.device.kind));
            params.insert("holding".into(), json!("full"));
            params.insert("percent".into(), json!(100));
            if let Err(error) = this.mutate_inner("device_seen", params).await {
                log::warn!("[replica] device record: {error:#}");
            }
        });
        rt::spawn(write);
    }

    // ---------------------------------------------------------------- query

    /// Make the engine's query cache this replica's vault: every state once
    /// per engine generation, then only the deltas. Returns the result of
    /// the push (`body` queried). Caller holds `cache_lock`.
    async fn push_query(&self, body: Option<&Json>) -> Result<roostr_engine::QueryResult> {
        let generation = self.engine.generation();
        if self.state.lock().query_generation != Some(generation) {
            let states = self.states_snapshot();
            let upserts: Vec<Json> = states.iter().map(|s| query_state(s)).collect();
            let result = self
                .engine
                .query(QueryUpdate {
                    upserts: &upserts,
                    removed: &[],
                    reset: true,
                    body,
                    now_ms: now_ms(),
                })
                .await;
            if result.is_ok() {
                let mut st = self.state.lock();
                st.query_generation = Some(self.engine.generation());
                st.query_upserted.clear();
                st.query_removed.clear();
            }
            return Ok(result?);
        }
        let (upserts, removed) = {
            let st = self.state.lock();
            let upserts: Vec<Json> = st
                .query_upserted
                .iter()
                .filter_map(|id| st.states.get(id))
                .map(|s| query_state(s))
                .collect();
            let removed: Vec<String> = st
                .query_removed
                .iter()
                .filter(|id| !st.states.contains_key(*id))
                .cloned()
                .collect();
            (upserts, removed)
        };
        let result = self
            .engine
            .query(QueryUpdate {
                upserts: &upserts,
                removed: &removed,
                reset: false,
                body,
                now_ms: now_ms(),
            })
            .await;
        match result {
            // Cleared only after the push succeeds: a failed call leaves the
            // delta owing, or the engine keeps stale rows for good.
            Ok(result) => {
                let mut st = self.state.lock();
                st.query_upserted.clear();
                st.query_removed.clear();
                Ok(result)
            }
            Err(error) => {
                if self.engine.generation() != generation {
                    self.state.lock().query_generation = None;
                }
                Err(error.into())
            }
        }
    }

    async fn query(self: &Arc<Self>, body: &Json) -> Result<QueryResult> {
        self.ready().await?;
        self.ensure().await?;
        let result = {
            let _cache = self.cache_lock.lock().await;
            self.push_query(Some(body)).await?
        };
        let records = result
            .records
            .into_iter()
            .map(|row| serde_json::from_value(unpack_core_value_maps(row)))
            .collect::<Result<_, _>>()?;
        Ok(QueryResult {
            total: result.total.max(0) as u64,
            records,
        })
    }

    // ------------------------------------------------------------- mutation

    async fn mutate_inner(
        self: &Arc<Self>,
        action: &str,
        params: JsonMap,
    ) -> Result<JsonMap> {
        let session = self.ready().await?;
        {
            let mut st = self.state.lock();
            if st.logging_out {
                bail!("Logout in progress");
            }
            st.mutations += 1;
        }
        let result = async {
            let _claim = self.mutation_lock.lock().await;
            self.apply_mutation(&session, action, params).await
        }
        .await;
        self.state.lock().mutations -= 1;
        result
    }

    async fn apply_mutation(
        self: &Arc<Self>,
        session: &Session,
        action: &str,
        params: JsonMap,
    ) -> Result<JsonMap> {
        let pk = session.keys.pubkey();
        let channel_id = params
            .get("channel_id")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        // An owner deletes a space for everyone, a member only leaves it.
        if action == "space_leave" && !channel_id.is_empty() {
            let entry = self.keyring.get(&channel_id).map_err(|e| anyhow!("{e}"))?;
            if space_owner(entry.as_ref(), pk).is_empty() {
                bail!("You own this space: delete it for everyone instead of leaving it.");
            }
        }
        if action == "vanish" {
            let keys = self.keyring.all().map_err(|e| anyhow!("{e}"))?;
            let ids = params.get("object_id").into_iter().chain(
                params
                    .get("object_ids")
                    .and_then(Json::as_array)
                    .into_iter()
                    .flatten(),
            );
            for id in ids.filter_map(Json::as_str) {
                if !space_owner(keys.get(id), pk).is_empty() {
                    bail!("Only the space's owner can delete it for everyone: leave it instead.");
                }
            }
        }
        let rotating = action == "channel_member_remove" || action == "channel_key_rotate";
        let key_id = if rotating {
            self.keyring
                .get(&channel_id)
                .map_err(|e| anyhow!("{e}"))?
                .map_or(0, |k| k.key_id as i64)
                + 1
        } else {
            0
        };
        let params = Json::Object(params);
        let plan = self.plan(action, &params, &session.author, key_id).await?;
        let mut shared_changed = false;
        // Key material stays in the host; invalid requests never rotate keys.
        if rotating {
            self.keyring
                .rotate(&channel_id)
                .map_err(|e| anyhow!("{e}"))?;
            shared_changed = true;
        }
        for (index, change) in plan.changes.into_iter().enumerate() {
            let object_id = change.object_id.clone();
            self.commit(session, change).await?;
            if action == "channel_create" && index == 0 {
                self.keyring
                    .ensure(&object_id)
                    .map_err(|e| anyhow!("{e}"))?;
                shared_changed = true;
            }
            if object_id == VANISH_LOG_ID {
                shared_changed = true;
            }
        }
        // Leaving keeps nothing to sync the space with.
        if action == "space_leave" {
            self.keyring
                .remove(&channel_id)
                .map_err(|e| anyhow!("{e}"))?;
            shared_changed = true;
        }
        if !plan.vanish_changes.is_empty() {
            shared_changed = true;
        }
        for change in plan.vanish_changes {
            self.commit(session, change).await?;
        }
        // A vanish also drops the records here and on every
        // device (kind 1082), beside the ledger's own patch.
        if action == "vanish" {
            let ids: Vec<String> = params
                .get("object_id")
                .into_iter()
                .chain(
                    params
                        .get("object_ids")
                        .and_then(Json::as_array)
                        .into_iter()
                        .flatten(),
                )
                .filter_map(Json::as_str)
                .map(str::to_string)
                .collect();
            for id in &ids {
                if let Err(error) = session.records.vanish(id).await {
                    log::warn!("[replica] vanish of {id} not published: {error:#}");
                }
            }
            self.state.lock().dirty.extend(ids.iter().cloned());
            self.ensure().await?;
            self.notify(&ids);
        }
        if shared_changed {
            self.spawn_refresh();
        }
        let mut out = match unpack_core_value_maps(plan.result) {
            Json::Object(map) => map,
            Json::Null => JsonMap::new(),
            other => {
                let mut map = JsonMap::new();
                map.insert("result".into(), other);
                map
            }
        };
        out.insert("ok".into(), Json::Bool(true));
        Ok(out)
    }

    /// Plan over the engine's query cache. The one retry carries this
    /// replica's full states as overlay: of the ids the cache lacks (the rest
    /// named absent), or, after a refusal, of the objects the params name -
    /// the cache leaves out the blocks that are not text (`query_state`), so
    /// a table or a mailbox message is only found there.
    async fn plan(
        self: &Arc<Self>,
        action: &str,
        params: &Json,
        author: &str,
        key_id: i64,
    ) -> Result<roostr_engine::MutationPlan> {
        self.ensure().await?;
        let id_seed = uuid::Uuid::new_v4().to_string();
        let device = self.device_id();
        let request = MutationRequest {
            action,
            params,
            timestamp: now_ms(),
            author,
            id_seed: &id_seed,
            key_id,
            device: &device,
            objects: None,
            overlay: &[],
            absent: &[],
        };
        let first = {
            let _cache = self.cache_lock.lock().await;
            self.push_query(None).await?;
            self.engine.mutation(&request).await
        };
        let (wanted, refusal) = match first {
            Ok(MutationResponse::Plan(plan)) => return Ok(plan),
            Ok(MutationResponse::Missing(ids)) => (ids, None),
            Err(refusal) => {
                let mut ids = Vec::new();
                strings(params, &mut ids);
                (ids, Some(refusal))
            }
        };
        let overlay: Vec<Json> = {
            let st = self.state.lock();
            let held = wanted.iter().filter_map(|id| st.states.get(id));
            held.map(|s| (**s).clone()).collect()
        };
        let absent: Vec<String> = match refusal {
            Some(refusal) if overlay.is_empty() => return Err(refusal.into()),
            Some(_) => Vec::new(),
            None => {
                let held: HashSet<&str> = overlay.iter().filter_map(|s| s["id"].as_str()).collect();
                let lacking = wanted.iter().filter(|id| !held.contains(id.as_str()));
                lacking.cloned().collect()
            }
        };
        let retried = {
            let _cache = self.cache_lock.lock().await;
            self.push_query(None).await?;
            self.engine
                .mutation(&MutationRequest {
                    overlay: &overlay,
                    absent: &absent,
                    ..request
                })
                .await?
        };
        match retried {
            MutationResponse::Plan(plan) => Ok(plan),
            MutationResponse::Missing(ids) => bail!(
                "Mutation needs objects this replica cannot supply: {}",
                ids.join(", ")
            ),
        }
    }

    /// The change's patch merged into the record and journaled, the view
    /// refreshed, the journal sent in the background: an unreachable relay
    /// never turns a committed change into a failed one.
    async fn commit(self: &Arc<Self>, session: &Session, change: Change) -> Result<()> {
        let object_id = change.object_id.clone();
        // The planned change, as the engine encodes it.
        let bytes = self.engine.encode_change(&change).await?;
        let change = self.engine.decode_change(&bytes).await?;
        if !self.records.commit_local(&self.engine, &change).await? {
            return Ok(());
        }
        self.state.lock().dirty.insert(object_id.clone());
        self.ensure().await?;
        session.records.spawn_publish();
        self.notify(&[object_id]);
        Ok(())
    }

    // -------------------------------------------------------------- reads

    async fn settings(&self) -> Result<Settings> {
        let keys = identity::load(&*self.kv);
        Ok(Settings {
            has_key: keys.is_some(),
            relays: self.relays(),
            author_id: keys.as_ref().map(Keys::author_id).unwrap_or_default(),
            npub: keys.as_ref().map(Keys::npub),
            identity_pending: false,
            device_id: self.device_id(),
        })
    }

    async fn objects(self: &Arc<Self>) -> Result<Vec<ObjectSummary>> {
        self.ready().await?;
        self.ensure().await?;
        let st = self.state.lock();
        let mut out: Vec<ObjectSummary> = st
            .states
            .values()
            .filter(|o| !deleted(o) && !is_system_type(type_key(o)))
            .map(|o| ObjectSummary {
                id: o["id"].as_str().unwrap_or("").to_string(),
                type_key: type_key(o).to_string(),
                name: fstr(o, "name").to_string(),
                updated_at: int_of(&o["updatedAt"]).unwrap_or(0),
                channel_id: fstr(o, "channel").to_string(),
                icon: fstr(o, "iconEmoji").to_string(),
                done: Some(fbool(o, "done")),
            })
            .collect();
        // Newest first, id ascending on a tie - the daemon's order.
        out.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    async fn upcoming_occurrences(
        self: &Arc<Self>,
        after: i64,
        limit: usize,
    ) -> Result<Vec<Occurrence>> {
        self.ready().await?;
        self.ensure().await?;
        let st = self.state.lock();
        let mut out: Vec<Occurrence> = st
            .states
            .iter()
            // Only what asks to alert phones: its Mobile alert ticked.
            .filter(|(id, o)| {
                id.as_str() != VANISH_LOG_ID
                    && !st.vanished.contains(*id)
                    && !deleted(o)
                    && fbool(o, "mobile_alert")
            })
            .filter_map(|(id, o)| {
                let at = repeat_entry(o, "next").and_then(|next| int_of(&next["intValue"]))?;
                (at > after).then(|| Occurrence {
                    object_id: id.clone(),
                    name: fstr(o, "name").to_string(),
                    type_key: type_key(o).to_string(),
                    at,
                    agent_owned: !field(o, "assignee").is_null() || !field(o, "agent").is_null(),
                })
            })
            .collect();
        out.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.object_id.cmp(&b.object_id)));
        out.truncate(limit);
        Ok(out)
    }

    async fn object(self: &Arc<Self>, id: &str) -> Result<Object> {
        self.ready().await?;
        self.ensure().await?;
        let state = self
            .state
            .lock()
            .states
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown object {id}"))?;
        Ok(serde_json::from_value((*state).clone())?)
    }

    async fn channels(self: &Arc<Self>) -> Result<Vec<Space>> {
        let session = self.ready().await?;
        self.ensure().await?;
        let keys = self.keyring.all().map_err(|e| anyhow!("{e}"))?;
        let st = self.state.lock();
        let pins = pins_by_space(st.states.values());
        let mut out: Vec<Space> = st
            .states
            .values()
            .filter(|o| !deleted(o) && type_key(o) == "channel")
            .map(|o| {
                let id = o["id"].as_str().unwrap_or("").to_string();
                let image = fstr(o, "iconImage");
                Space {
                    name: fstr(o, "name").to_string(),
                    // An image icon (link or upload) wins over an emoji.
                    icon: if image.is_empty() {
                        fstr(o, "iconEmoji")
                    } else {
                        image
                    }
                    .to_string(),
                    pinned_ids: pins.get(&id).cloned().unwrap_or_default(),
                    members: entries(o, "members")
                        .map(|e| SpaceMember {
                            npub: entry_str(e, "npub").to_string(),
                            role: entry_str(e, "role").to_string(),
                        })
                        .collect(),
                    key_id: fint(o, "keyId").unwrap_or(1),
                    created_at: created_at(o),
                    owner: space_owner(keys.get(&id), session.keys.pubkey()),
                    id,
                }
            })
            .collect();
        // Creation order, oldest first: the first channel is the stable default space.
        out.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(out)
    }

    async fn relations(self: &Arc<Self>) -> Result<Vec<RelationDef>> {
        self.ready().await?;
        self.ensure().await?;
        let st = self.state.lock();
        Ok(st
            .states
            .values()
            .filter(|o| !deleted(o) && type_key(o) == "relation" && !fstr(o, "key").is_empty())
            .map(|o| {
                let format = fstr(o, "format");
                RelationDef {
                    id: o["id"].as_str().unwrap_or("").to_string(),
                    key: fstr(o, "key").to_string(),
                    format: if format.is_empty() {
                        "shorttext"
                    } else {
                        format
                    }
                    .to_string(),
                    name: fstr(o, "name").to_string(),
                    icon_emoji: Some(fstr(o, "iconEmoji").to_string()),
                    space: Some(fstr(o, "channel").to_string()),
                    hidden: fbool(o, "hidden"),
                    read_only: fbool(o, "readOnly"),
                    role: fstr(o, "role").to_string(),
                    max_count: fint(o, "maxCount").unwrap_or(0),
                    object_types: Some(
                        field(o, "object_types")["valuesValue"]["items"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|i| i["stringValue"].as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect(),
                    ),
                    options: entries(o, "options")
                        .map(|e| RelationOption {
                            id: entry_str(e, "id").to_string(),
                            text: entry_str(e, "text").to_string(),
                            color: entry_str(e, "color").to_string(),
                            order_id: entry_str(e, "orderId").to_string(),
                        })
                        .collect(),
                }
            })
            .collect())
    }

    /// The daemon's `POST /api/serving`: the engine's serving rule over this
    /// replica's agents, machines, skills and capabilities.
    async fn serving(self: &Arc<Self>, object_ids: &[String]) -> Result<JsonMap> {
        self.ready().await?;
        self.ensure().await?;
        let (objects, agents, machines, skills, capabilities) = {
            let st = self.state.lock();
            let of = |kind: &str| -> Vec<Json> {
                st.states
                    .values()
                    .filter(|o| type_key(o) == kind)
                    .map(|o| (**o).clone())
                    .collect()
            };
            let objects: Vec<(String, Option<Json>)> = object_ids
                .iter()
                .filter(|id| !id.is_empty())
                .map(|id| (id.clone(), st.states.get(id).map(|o| (**o).clone())))
                .collect();
            (
                objects,
                of("agent"),
                of("machine"),
                of("skill"),
                of("capability"),
            )
        };
        let mut out = JsonMap::new();
        for (id, object) in objects {
            let serving = self
                .engine
                .resolve_serving(&ServingInputs {
                    object: object.as_ref(),
                    agents: &agents,
                    machines: &machines,
                    skills: &skills,
                    capabilities: &capabilities,
                })
                .await?;
            out.insert(
                id,
                json!({
                    "machineId": serving.machine_id,
                    "reason": serving.reason,
                    "skills": serving.skills,
                    "candidates": serving.candidates,
                }),
            );
        }
        Ok(out)
    }

    // ----------------------------------------------------- platform actions

    /// `nostr_key_import`: make `key` this device's identity. A different
    /// identity logs the old one out first: its replica must not leak.
    async fn import_key(self: &Arc<Self>, key: &str) -> Result<JsonMap> {
        let next = Keys::parse(key).map_err(|_| anyhow!(identity::INVALID_KEY))?;
        if let Some(current) = identity::load(&*self.kv) {
            if current.pubkey() == next.pubkey() {
                return Ok(ok_map());
            }
            self.logout().await?;
        }
        identity::save(&*self.kv, key)?;
        Ok(ok_map())
    }

    async fn set_relays(self: &Arc<Self>, relays: Vec<String>) -> Result<JsonMap> {
        self.kv.set(RELAYS, Some(&serde_json::to_string(&relays)?));
        self.restart_sync().await?;
        Ok(ok_map())
    }

    fn cached_profile(&self) -> roostr_nostr::profile::Profile {
        self.kv
            .get(PROFILE)
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn profile_relays(&self) -> Vec<roostr_nostr::Relay> {
        let mut urls = self.relays();
        if urls.is_empty() {
            urls = roostr_nostr::DEFAULT_RELAYS
                .iter()
                .map(|s| s.to_string())
                .collect();
        }
        urls.into_iter().map(roostr_nostr::Relay::new).collect()
    }

    async fn profile(&self) -> Result<roostr_nostr::profile::Profile> {
        let Some(keys) = identity::load(&*self.kv) else {
            return Ok(Default::default());
        };
        let relays = self.profile_relays();
        match roostr_nostr::profile::fetch(&relays, keys.pubkey(), PROFILE_TIMEOUT).await {
            Ok(found) => {
                let profile = found.unwrap_or_default();
                self.kv
                    .set(PROFILE, Some(&Json::Object(profile.clone()).to_string()));
                Ok(profile)
            }
            Err(_) => Ok(self.cached_profile()),
        }
    }

    async fn save_profile(
        &self,
        patch: roostr_nostr::profile::Profile,
    ) -> Result<roostr_nostr::profile::Profile> {
        let keys = identity::load(&*self.kv).ok_or_else(|| anyhow!("no key"))?;
        let relays = self.profile_relays();
        let next = roostr_nostr::profile::save(
            &relays,
            &keys,
            patch,
            self.cached_profile(),
            PROFILE_TIMEOUT,
        )
        .await
        .map_err(|e| anyhow!("{e}"))?;
        self.kv
            .set(PROFILE, Some(&Json::Object(next.clone()).to_string()));
        Ok(next)
    }
}

const PROFILE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

fn ok_map() -> JsonMap {
    let mut map = JsonMap::new();
    map.insert("ok".into(), Json::Bool(true));
    map
}

/// Each space's pins, over the states.
fn pins_by_space<'a>(states: impl Iterator<Item = &'a Arc<Json>>) -> HashMap<String, Vec<String>> {
    let all: Vec<&Json> = states.map(|s| &**s).filter(|s| !deleted(s)).collect();
    let fallback = all
        .iter()
        .filter(|s| type_key(s) == "channel")
        .min_by(|a, b| {
            created_at(a)
                .cmp(&created_at(b))
                .then(a["id"].as_str().cmp(&b["id"].as_str()))
        })
        .and_then(|s| s["id"].as_str())
        .unwrap_or("");
    let mut by_space: HashMap<String, Vec<(&str, &str)>> = HashMap::new();
    for s in &all {
        let key = fstr(s, roostr_core::pins::PIN_KEY);
        if key.is_empty() {
            continue;
        }
        let space = match fstr(s, "channel") {
            "" => fallback,
            space => space,
        };
        by_space
            .entry(space.to_string())
            .or_default()
            .push((s["id"].as_str().unwrap_or(""), key));
    }
    by_space
        .into_iter()
        .map(|(space, mut list)| {
            list.sort_by(|x, y| x.1.cmp(y.1).then(x.0.cmp(y.0)));
            (
                space,
                list.into_iter().map(|(id, _)| id.to_string()).collect(),
            )
        })
        .collect()
}

/// The sync layer's view of the backend; weak, so a dropped backend stops it.
struct Host(Weak<Inner>);

impl AccountHost for Host {
    fn on_space_key(&self) {
        if let Some(inner) = self.0.upgrade() {
            inner.spawn_refresh();
        }
    }

    fn space_gone(&self, space_id: &str) -> bool {
        self.0
            .upgrade()
            .is_some_and(|inner| inner.state.lock().vanished.contains(space_id))
    }

    fn on_live(&self, event: roostr_core::live::LiveEvent) {
        if let Some(inner) = self.0.upgrade() {
            inner.emit(BackendEvent::Live(event));
        }
    }

    fn on_signal(&self, signal: Json, space: Option<String>) {
        if let Some(inner) = self.0.upgrade() {
            inner.emit(BackendEvent::Signal { signal, space });
        }
    }
}

impl RecordHost for Host {
    fn on_records(&self, ids: Vec<String>) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let shared = {
            let mut st = inner.state.lock();
            st.dirty.extend(ids.iter().cloned());
            ids.iter().any(|id| {
                // A followed space may be arriving only now: no state of it yet.
                id == VANISH_LOG_ID
                    || st.shared_spaces.contains(id)
                    || st.states.get(id).is_some_and(|s| type_key(s) == "channel")
            })
        };
        inner.notify(&ids);
        // A synced edit of a space object can change members or keys.
        if shared {
            inner.spawn_refresh();
        }
    }

    fn space_of(&self, object_id: &str) -> Option<String> {
        let inner = self.0.upgrade()?;
        let st = inner.state.lock();
        let space = st.states.get(object_id).map(|s| space_of_state(s))?;
        st.shared_spaces.contains(&space).then_some(space)
    }

    fn vanished(&self, ids: Vec<String>) -> BoxFuture<Result<HashSet<String>>> {
        let inner = self.0.upgrade();
        Box::pin(async move {
            let inner = inner.ok_or_else(|| anyhow!("the replica stopped"))?;
            let ledger = inner.records.view(VANISH_LOG_ID).await?;
            let mut candidates = Vec::with_capacity(ids.len());
            for id in ids {
                let view = inner.records.view(&id).await?;
                let channel = view.map(|view| space_of_state(&view)).unwrap_or_default();
                candidates.push(VanishCandidate { id, channel });
            }
            let gone = inner.engine.vanished(ledger.as_ref(), &candidates).await?;
            Ok(gone.into_iter().map(|entry| entry.object_id).collect())
        })
    }

    fn on_status(&self, status: SyncStatus) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let caught_up = status.phase == SyncPhase::Live && status.bootstrapped;
        inner.state.lock().status = status.clone();
        inner.emit(BackendEvent::Status(status));
        if caught_up {
            inner.spawn_device_record();
        }
    }
}

impl Backend for ReplicaBackend {

    fn settings(&self) -> BoxFuture<Result<Settings>> {
        let inner = self.inner.clone();
        Box::pin(async move { inner.settings().await })
    }

    fn objects(&self) -> BoxFuture<Result<Vec<ObjectSummary>>> {
        let inner = self.inner.clone();
        Box::pin(async move { inner.objects().await })
    }

    fn object(&self, id: &str) -> BoxFuture<Result<Object>> {
        let (inner, id) = (self.inner.clone(), id.to_string());
        Box::pin(async move { inner.object(&id).await })
    }

    fn channels(&self) -> BoxFuture<Result<Vec<Space>>> {
        let inner = self.inner.clone();
        Box::pin(async move { inner.channels().await })
    }

    fn relations(&self) -> BoxFuture<Result<Vec<RelationDef>>> {
        let inner = self.inner.clone();
        Box::pin(async move { inner.relations().await })
    }

    fn query(&self, body: &Json) -> BoxFuture<Result<QueryResult>> {
        let (inner, body) = (self.inner.clone(), body.clone());
        Box::pin(async move { inner.query(&body).await })
    }

    fn mutate(&self, action: &str, params: JsonMap) -> BoxFuture<Result<JsonMap>> {
        let (inner, action) = (self.inner.clone(), action.to_string());
        Box::pin(async move {
            match action.as_str() {
                "nostr_key_import" => {
                    let key = params.get("key").and_then(Json::as_str).unwrap_or("");
                    inner.import_key(key.trim()).await
                }
                "nostr_relays_set" => {
                    let relays = params
                        .get("relays")
                        .and_then(Json::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Json::as_str)
                        .map(str::to_string)
                        .collect();
                    inner.set_relays(relays).await
                }
                _ => inner.mutate_inner(&action, params).await,
            }
        })
    }

    fn serving(&self, object_ids: &[String]) -> BoxFuture<Result<JsonMap>> {
        let (inner, ids) = (self.inner.clone(), object_ids.to_vec());
        Box::pin(async move { inner.serving(&ids).await })
    }


    /// One subscription to commits and status: `Hello` and the current
    /// status first, then every change as it lands. It never fails.
    fn events(&self) -> BoxStream<Result<BackendEvent>> {
        let (tx, rx) = mpsc::unbounded();
        let _ = tx.unbounded_send(BackendEvent::Hello);
        let _ = tx.unbounded_send(BackendEvent::Status(self.status()));
        self.inner.listeners.lock().push(tx);
        let inner = self.inner.clone();
        // Starting here too: a store that only listens still syncs.
        rt::spawn(async move {
            if inner.session().is_none()
                && identity::load(&*inner.kv).is_some()
                && let Err(error) = inner.ready().await
            {
                log::warn!("[replica] start failed: {error:#}");
            }
        });
        Box::pin(rx.map(Ok))
    }

    fn direct_lines(&self) -> bool {
        true
    }

    fn reports_sync_status(&self) -> bool {
        true
    }

    /// Sealed and sent by the relay sync, once the session is up.
    fn publish_signal(&self, signal: Json, space: Option<String>) -> BoxFuture<Result<()>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            inner
                .ready()
                .await?
                .account
                .publish_signal(signal, space)
                .await
        })
    }

    #[allow(clippy::arc_with_non_send_sync)]
    fn account(&self) -> Option<Arc<dyn roostr_core::account::Account>> {
        Some(Arc::new(self.clone()))
    }
}

impl roostr_core::account::Account for ReplicaBackend {
    fn export_key(&self) -> Result<(String, String)> {
        ReplicaBackend::export_key(self)
    }

    fn logout(&self) -> BoxFuture<Result<()>> {
        let inner = self.inner.clone();
        Box::pin(async move { inner.logout().await })
    }

    fn profile(&self) -> BoxFuture<Result<Json>> {
        let inner = self.inner.clone();
        Box::pin(async move { Ok(Json::Object(inner.profile().await?)) })
    }

    fn save_profile(&self, patch: Json) -> BoxFuture<Result<Json>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let Json::Object(patch) = patch else {
                bail!("a profile patch is an object");
            };
            Ok(Json::Object(inner.save_profile(patch).await?))
        })
    }

    fn join_requests(&self) -> BoxFuture<Result<Vec<Json>>> {
        let rows = invite::list_join_requests(&*self.inner.kv);
        Box::pin(async move {
            Ok(rows
                .into_iter()
                .map(serde_json::to_value)
                .collect::<Result<_, _>>()?)
        })
    }

    fn clear_join_request(&self, key: &str) -> BoxFuture<Result<()>> {
        invite::clear_join_request(&*self.inner.kv, key);
        Box::pin(async { Ok(()) })
    }

    fn send_join_request(
        &self,
        link: &roostr_core::invite::SpaceJoinLink,
    ) -> BoxFuture<Result<()>> {
        let keys = identity::load(&*self.inner.kv);
        let link = invite::JoinLink {
            space: link.space.clone(),
            owner: link.owner.clone(),
            relays: link.relays.clone(),
        };
        Box::pin(async move {
            let keys =
                keys.ok_or_else(|| anyhow!("no local identity - open the app once first"))?;
            invite::send_join_request(&keys, &link).await
        })
    }

    fn blossom_upload_authorization(&self, sha256: &str, name: &str) -> Result<String> {
        let keys = identity::load(&*self.inner.kv)
            .ok_or_else(|| anyhow!("Sign in with your key to add files."))?;
        let now = (now_ms() / 1000) as u64;
        let event = keys.sign(roostr_nostr::blossom::upload_auth_template(
            sha256, name, now,
        ));
        Ok(roostr_nostr::blossom::authorization_header(&event))
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests;
