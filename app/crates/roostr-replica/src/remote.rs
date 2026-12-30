//! Remote mode: roostr.space on a computer without Roostr runs on the
//! person's serving computer instead of keeping its own copy of the account.
//! The tab holds the account key (signed in as for a replica, [`crate::identity`]),
//! and every request the app would send a daemon goes over the account's relays
//! to that computer, whose harness answers it from its own store
//! (glonOdin `harness/src/remote.ts`, the same pipe Roostr Ext's side panel uses).
//! So a new browser opens in seconds and asks only for what it shows.
//!
//! The pipe: kind 25081 (ephemeral), content NIP-44 encrypted to the account
//! itself and signed by it - holding the key is the access. Everything this
//! tab sends is tagged `["c", <this tab's client id>]`, a request for one
//! computer also `["m", <its machine_id>]`; every answer carries our `c`.
//!
//! - `who` → `here {machine, host}` from every computer serving the account;
//! - `req {id, method, path, body, zip: "gzip"}` → `res {id, status, body}`
//!   (`status: 0` and `error` when the store couldn't answer);
//! - `events {ttl, zip: "gzip"}` → `event {data}` for each store commit-stream
//!   payload until the ttl runs out (renewed while the stream is held).
//!
//! A body over the host's limit comes gzipped and base64'd (`zip: "gzip"`),
//! and one too big for an event in parts `{part, parts}` (an event's parts
//! share an `eid`).
//!
//! [`Remote`] is the protocol, driven by [`Remote::receive`] and sending
//! through the function it was built with; [`Remote::connect`] wires it to the
//! relays. It is the app's daemon transport ([`Transport`]), as Roostr Ext's
//! bridge is.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use base64::Engine as _;
use futures::StreamExt as _;
use futures::channel::{mpsc, oneshot};
use parking_lot::Mutex;
use roostr_core::backend::{Backend, BackendEvent, parse_event};
use roostr_core::daemon_api::{Answer, Transport};
use roostr_nostr::relay::{LiveItem, Pacer, live};
use roostr_nostr::{Event, EventTemplate, Filter, Keys, Relay, RelayError, nip44};
use roostr_rt::{BoxFuture, BoxStream, boxed, boxed_stream};
use serde_json::{Value as Json, json};
use web_time::Instant;

/// Ephemeral: relays pass it on and keep nothing.
pub const REMOTE_KIND: u32 = 25081;
/// How long a tab waits for a computer to answer `who` before keeping its own copy instead.
pub const FIND_TIMEOUT: Duration = Duration::from_secs(8);
/// A request with no word from the computer for this long has failed.
pub const HOST_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the computer streams commits for one `events` subscription; renewed at half of it.
const EVENTS_TTL: Duration = Duration::from_secs(120);
/// The relay takes at most 30 events a second per connection: send at most 20.
const SEND_SPACING: Duration = Duration::from_millis(50);
/// A rate-limited send goes again a second later, at most this many times.
const RATE_RETRIES: u32 = 6;
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(10);
const PROFILE_TIMEOUT: Duration = Duration::from_secs(8);
/// Unfinished parts older than this are dropped: a part was lost on the way.
const PARTS_MAX_AGE: Duration = Duration::from_secs(120);
/// Relay event ids remembered, so the same answer through two relays is heard once.
const SEEN_MAX: usize = 2048;
/// `localStorage` key: the computer this browser used last, asked first next time.
pub const LAST_HOST: &str = "roostr-remote-machine";

/// A computer serving the account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub machine: String,
    /// Its name ("Mac Studio"), else its machine id.
    pub host: String,
    /// The account's main computer: a browser runs on it whenever it answers.
    pub main: bool,
}

/// The account's identity on the pipe.
struct Account {
    keys: Keys,
    conversation: [u8; 32],
}

impl Account {
    fn new(keys: Keys) -> Result<Self> {
        let conversation = nip44::conversation_key(&keys, keys.pubkey())
            .map_err(|e| anyhow!("the account key can't encrypt: {e}"))?;
        Ok(Self { keys, conversation })
    }
}

/// `message` as a relay event: encrypted to the account, signed by it, tagged for `client` (and `machine`).
pub fn seal(
    keys: &Keys,
    conversation: &[u8; 32],
    client: &str,
    machine: Option<&str>,
    message: &Json,
    now_s: u64,
) -> Result<Event> {
    let mut tags = vec![vec!["c".to_string(), client.to_string()]];
    if let Some(machine) = machine {
        tags.push(vec!["m".to_string(), machine.to_string()]);
    }
    let content =
        nip44::encrypt(&message.to_string(), conversation).map_err(|e| anyhow!("encrypt: {e}"))?;
    Ok(keys.sign(EventTemplate {
        kind: REMOTE_KIND,
        created_at: now_s,
        tags,
        content,
    }))
}

/// The message in a relay event, or `None`: only the account's own, signed, for `client`, decryptable JSON with a `type`.
pub fn unseal(keys: &Keys, conversation: &[u8; 32], client: &str, event: &Event) -> Option<Json> {
    if event.kind != REMOTE_KIND
        || event.pubkey != keys.pubkey()
        || event.tag("c") != Some(client)
        || !event.verify()
    {
        return None;
    }
    let message: Json =
        serde_json::from_str(&nip44::decrypt(&event.content, conversation).ok()?).ok()?;
    message
        .get("type")
        .and_then(Json::as_str)
        .is_some()
        .then_some(message)
}

/// The text of a gzipped, base64'd body.
pub fn gunzip_base64(text: &str) -> Result<String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(text.trim())?;
    let deflated = gzip_payload(&bytes).ok_or_else(|| anyhow!("not gzip"))?;
    let inflated =
        miniz_oxide::inflate::decompress_to_vec(deflated).map_err(|e| anyhow!("gzip: {e:?}"))?;
    let mut out = String::new();
    inflated.as_slice().read_to_string(&mut out)?;
    Ok(out)
}

/// The deflate stream inside a gzip member (RFC 1952): after the header and its optional fields, before the 8-byte trailer.
fn gzip_payload(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 18 || bytes[0] != 0x1f || bytes[1] != 0x8b || bytes[2] != 8 {
        return None;
    }
    let flags = bytes[3];
    let mut at = 10;
    if flags & 0x04 != 0 {
        let extra = u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]) as usize;
        at += 2 + extra;
    }
    for flag in [0x08, 0x10] {
        if flags & flag != 0 {
            at += bytes.get(at..)?.iter().position(|&b| b == 0)? + 1;
        }
    }
    if flags & 0x02 != 0 {
        at += 2;
    }
    bytes.get(at..bytes.len().checked_sub(8)?)
}

/// Why a request must not go to the serving computer: only its store answers there, and changing
/// the account's key or relays would change that computer's own identity, not this browser's.
pub fn refusal(method: &str, path: &str, body: Option<&str>) -> Option<String> {
    let bare = path.split(['?', '#']).next().unwrap_or(path);
    if !bare.starts_with("/api/") {
        return Some(format!(
            "{bare} isn't available over the remote connection."
        ));
    }
    roostr_core::daemon_api::account_change(method, path, body)
}

/// Split answers put back together: a `res` (by id) or `event` (by `eid`) with `part`/`parts`
/// is kept until every part arrived, then given back whole, its body (`data` for an event) joined.
#[derive(Default)]
pub struct Parts {
    open: HashMap<String, (Instant, Vec<Option<String>>)>,
}

impl Parts {
    pub fn add(&mut self, mut message: Json) -> Option<Json> {
        let Some(parts) = message.get("parts").and_then(Json::as_u64) else {
            return Some(message);
        };
        let part = message.get("part").and_then(Json::as_u64)?;
        if parts == 0 || part >= parts {
            return None;
        }
        let event = message.get("type").and_then(Json::as_str) == Some("event");
        let field = if event { "data" } else { "body" };
        let key = match event {
            true => format!("event:{}", message.get("eid")?),
            false => format!("res:{}", message.get("id")?),
        };
        self.open.retain(|_, (at, _)| at.elapsed() < PARTS_MAX_AGE);
        let entry = self
            .open
            .entry(key.clone())
            .or_insert_with(|| (Instant::now(), vec![None; parts as usize]));
        if entry.1.len() != parts as usize {
            *entry = (Instant::now(), vec![None; parts as usize]);
        }
        let text = message
            .get(field)
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string();
        entry.1[part as usize].get_or_insert(text);
        if entry.1.iter().any(Option::is_none) {
            return None;
        }
        let (_, chunks) = self.open.remove(&key)?;
        let whole: String = chunks.into_iter().flatten().collect();
        let object = message.as_object_mut()?;
        object.remove("part");
        object.remove("parts");
        object.insert(field.into(), Json::String(whole));
        Some(message)
    }

    fn drop_res(&mut self, id: &str) {
        self.open
            .remove(&format!("res:{}", Json::String(id.into())));
    }
}

/// How a message leaves: put on the relays for `machine` (`None`: every computer).
#[cfg(not(target_family = "wasm"))]
type Send = Box<dyn Fn(Json, Option<String>) + std::marker::Send + Sync>;
#[cfg(target_family = "wasm")]
type Send = Box<dyn Fn(Json, Option<String>)>;

struct Pending {
    tx: oneshot::Sender<Result<Answer>>,
    heard: Instant,
}

#[derive(Default)]
struct Pipe {
    host: Option<Host>,
    /// While finding a host: where each `here` goes.
    finding: Option<mpsc::UnboundedSender<Host>>,
    pending: HashMap<String, Pending>,
    parts: Parts,
    streams: Vec<mpsc::UnboundedSender<Result<BackendEvent>>>,
    renewing: bool,
    seen: HashSet<String>,
    seen_order: VecDeque<String>,
}

struct Shared {
    send: Send,
    prefix: String,
    next: AtomicU64,
    pipe: Mutex<Pipe>,
}

/// The account's profile, from the relays themselves: the serving computer answers for its store
/// alone.
pub struct RelayProfile {
    keys: Keys,
    relays: Vec<Relay>,
}

impl RelayProfile {
    pub fn new(keys: Keys, relays: &[String]) -> Self {
        Self { keys, relays: relays.iter().map(Relay::new).collect() }
    }
}

impl roostr_core::profile::Source for RelayProfile {
    fn profile(&self) -> BoxFuture<Result<Json>> {
        let (keys, relays) = (self.keys.clone(), self.relays.clone());
        Box::pin(async move {
            let found = roostr_nostr::profile::fetch(&relays, keys.pubkey(), PROFILE_TIMEOUT).await?;
            Ok(Json::Object(found.unwrap_or_default()))
        })
    }

    fn save_profile(&self, patch: Json) -> BoxFuture<Result<Json>> {
        let (keys, relays) = (self.keys.clone(), self.relays.clone());
        Box::pin(async move {
            let Json::Object(patch) = patch else { bail!("a profile patch is an object") };
            // Unread, what is there would be written over.
            let now = roostr_nostr::profile::fetch(&relays, keys.pubkey(), PROFILE_TIMEOUT).await?.unwrap_or_default();
            let next = roostr_nostr::profile::save(&relays, &keys, patch, now, PROFILE_TIMEOUT).await?;
            Ok(Json::Object(next))
        })
    }
}

/// The account's profile where its key is not at hand (Roostr Ext's side panel): the store names
/// the account and its relays, and anybody may read the profile there.
pub struct PublicProfile(pub Arc<dyn Backend>);

impl roostr_core::profile::Source for PublicProfile {
    fn profile(&self) -> BoxFuture<Result<Json>> {
        let settings = self.0.settings();
        Box::pin(async move {
            let settings = settings.await?;
            let npub = settings.npub.unwrap_or_default();
            let Some(pubkey) = roostr_nostr::keys::npub_to_hex(&npub) else { bail!("the store names no account") };
            let relays: Vec<Relay> = settings.relays.iter().map(Relay::new).collect();
            let found = roostr_nostr::profile::fetch(&relays, &pubkey, PROFILE_TIMEOUT).await?;
            Ok(Json::Object(found.unwrap_or_default()))
        })
    }

    fn save_profile(&self, _: Json) -> BoxFuture<Result<Json>> {
        Box::pin(async { bail!("Open Roostr itself to change your name or picture.") })
    }
}

/// The serving computer over the relays: see the module docs.
#[derive(Clone)]
pub struct Remote {
    shared: Arc<Shared>,
}

impl Remote {
    /// The protocol over `send`; feed it what arrives with [`Remote::receive`].
    pub fn new(send: Send) -> Self {
        Self {
            shared: Arc::new(Shared {
                send,
                prefix: hex::encode(random_id()),
                next: AtomicU64::new(0),
                pipe: Mutex::new(Pipe::default()),
            }),
        }
    }

    /// The protocol on the account's `relays`: listens for this tab's answers and sends, paced,
    /// to every relay.
    pub fn connect(keys: Keys, relays: &[String]) -> Result<Self> {
        let account = Arc::new(Account::new(keys)?);
        let client = hex::encode(random_id());
        let relays: Arc<Vec<Relay>> = Arc::new(relays.iter().map(Relay::new).collect());
        let pacer = Arc::new(Pacer::new(SEND_SPACING));
        let send: Send = {
            let (account, client, relays) = (account.clone(), client.clone(), relays.clone());
            Box::new(move |message, machine| {
                let event = match seal(
                    &account.keys,
                    &account.conversation,
                    &client,
                    machine.as_deref(),
                    &message,
                    roostr_nostr::now_s(),
                ) {
                    Ok(event) => event,
                    Err(error) => return log::warn!("[remote] {error:#}"),
                };
                let (relays, pacer) = (relays.clone(), pacer.clone());
                crate::rt::spawn(async move { publish(&relays, &pacer, &event).await });
            })
        };
        let remote = Self::new(send);
        for relay in relays.iter().cloned() {
            let (remote, account, client) = (remote.clone(), account.clone(), client.clone());
            crate::rt::spawn(async move {
                let filter = {
                    let (pk, client) = (account.keys.pubkey().to_string(), client.clone());
                    move || {
                        vec![
                            Filter::new()
                                .kinds([REMOTE_KIND])
                                .authors([pk.clone()])
                                .tag('c', [client.clone()])
                                .since(roostr_nostr::now_s().saturating_sub(60)),
                        ]
                    }
                };
                let mut items = std::pin::pin!(live(relay, filter));
                while let Some(item) = items.next().await {
                    match item {
                        LiveItem::Event(event) => {
                            if !remote.first_sighting(&event.id) {
                                continue;
                            }
                            if let Some(message) =
                                unseal(&account.keys, &account.conversation, &client, &event)
                            {
                                remote.receive(message);
                            }
                        }
                        // The socket came back: the commit stream missed what happened meanwhile.
                        LiveItem::Up { reconnected: true } => remote.reconnected(),
                        _ => {}
                    }
                }
            });
        }
        Ok(remote)
    }

    /// Ask the account's computers who serves it. The main computer (its Computer's "Main
    /// computer") wins, then `prefer` (the one used last), then the first to answer; after the
    /// first answer the others get a second to. `None` when none answers within `within`.
    pub async fn find_host(&self, prefer: Option<&str>, within: Duration) -> Option<Host> {
        let (tx, mut rx) = mpsc::unbounded::<Host>();
        self.shared.pipe.lock().finding = Some(tx);
        (self.shared.send)(json!({"type": "who"}), None);
        let first = roostr_nostr::timeout(within, rx.next()).await.flatten()?;
        let rank = |h: &Host| (h.main, prefer == Some(h.machine.as_str()));
        let mut chosen = first;
        if !chosen.main {
            let others = async {
                while let Some(host) = rx.next().await {
                    if rank(&host) > rank(&chosen) {
                        chosen = host;
                    }
                    if chosen.main {
                        return;
                    }
                }
            };
            roostr_nostr::timeout(Duration::from_secs(1), others).await;
        }
        let mut pipe = self.shared.pipe.lock();
        pipe.finding = None;
        pipe.host = Some(chosen.clone());
        Some(chosen)
    }

    /// The computer this tab talks to, once found.
    pub fn host(&self) -> Option<Host> {
        self.shared.pipe.lock().host.clone()
    }

    /// First time this relay event id is seen (the same answer arrives once per relay).
    fn first_sighting(&self, id: &str) -> bool {
        let mut pipe = self.shared.pipe.lock();
        if !pipe.seen.insert(id.to_string()) {
            return false;
        }
        pipe.seen_order.push_back(id.to_string());
        if pipe.seen_order.len() > SEEN_MAX
            && let Some(old) = pipe.seen_order.pop_front()
        {
            pipe.seen.remove(&old);
        }
        true
    }

    /// One message from a computer (already unsealed).
    pub fn receive(&self, message: Json) {
        match message.get("type").and_then(Json::as_str) {
            Some("here") => {
                let Some(machine) = message
                    .get("machine")
                    .and_then(Json::as_str)
                    .filter(|m| !m.is_empty())
                else {
                    return;
                };
                let host = message
                    .get("host")
                    .and_then(Json::as_str)
                    .filter(|h| !h.is_empty())
                    .unwrap_or(machine);
                if let Some(finding) = &self.shared.pipe.lock().finding {
                    let _ = finding.unbounded_send(Host {
                        machine: machine.into(),
                        host: host.into(),
                        main: message.get("main").and_then(Json::as_bool) == Some(true),
                    });
                }
            }
            Some("res") => {
                let Some(id) = message.get("id").and_then(Json::as_str).map(str::to_string) else {
                    return;
                };
                let mut pipe = self.shared.pipe.lock();
                let Some(pending) = pipe.pending.get_mut(&id) else {
                    return;
                };
                pending.heard = Instant::now();
                let Some(whole) = pipe.parts.add(message) else {
                    return;
                };
                let Some(pending) = pipe.pending.remove(&id) else {
                    return;
                };
                drop(pipe);
                let _ = pending.tx.send(answer_of(&whole));
            }
            Some("event") => {
                let whole = self.shared.pipe.lock().parts.add(message);
                let Some(data) = whole.as_ref().and_then(|w| unpacked(w, "data").ok()) else {
                    return;
                };
                let Some(event) = parse_event(&data) else {
                    return;
                };
                self.shared
                    .pipe
                    .lock()
                    .streams
                    .retain(|tx| tx.unbounded_send(Ok(event.clone())).is_ok());
            }
            _ => {}
        }
    }

    /// The relay socket came back: renew the subscription and have the app catch up.
    fn reconnected(&self) {
        let streams = {
            let mut pipe = self.shared.pipe.lock();
            pipe.streams.retain(|tx| !tx.is_closed());
            !pipe.streams.is_empty()
        };
        if streams {
            self.subscribe();
            self.shared
                .pipe
                .lock()
                .streams
                .retain(|tx| tx.unbounded_send(Ok(BackendEvent::Hello)).is_ok());
        }
    }

    fn subscribe(&self) {
        let Some(host) = self.host() else { return };
        (self.shared.send)(
            json!({"type": "events", "ttl": EVENTS_TTL.as_millis() as u64, "zip": "gzip"}),
            Some(host.machine),
        );
    }

    async fn request(
        &self,
        method: &'static str,
        path: &str,
        body: Option<String>,
    ) -> Result<Answer> {
        if let Some(why) = refusal(method, path, body.as_deref()) {
            return Err(anyhow!(why));
        }
        let host = self
            .host()
            .ok_or_else(|| anyhow!("No computer serving this account answered."))?;
        let id = format!(
            "{}-{}",
            self.shared.prefix,
            self.shared.next.fetch_add(1, Ordering::Relaxed) + 1
        );
        let (tx, mut rx) = oneshot::channel();
        self.shared.pipe.lock().pending.insert(
            id.clone(),
            Pending {
                tx,
                heard: Instant::now(),
            },
        );
        (self.shared.send)(
            json!({"type": "req", "id": id, "method": method, "path": path, "body": body, "zip": "gzip"}),
            Some(host.machine.clone()),
        );
        loop {
            match roostr_nostr::timeout(Duration::from_secs(1), &mut rx).await {
                Some(Ok(answer)) => return answer,
                Some(Err(_)) => return Err(anyhow!("{} stopped answering.", host.host)),
                None => {
                    let mut pipe = self.shared.pipe.lock();
                    if pipe
                        .pending
                        .get(&id)
                        .is_some_and(|p| p.heard.elapsed() >= HOST_TIMEOUT)
                    {
                        pipe.pending.remove(&id);
                        pipe.parts.drop_res(&id);
                        return Err(anyhow!(
                            "{} isn't answering. Is it on, with Roostr running?",
                            host.host
                        ));
                    }
                }
            }
        }
    }
}

/// 8 random bytes (ids on the pipe).
fn random_id() -> [u8; 8] {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..8]);
    bytes
}

/// `field` of a whole message, gunzipped when the computer zipped it.
fn unpacked(whole: &Json, field: &str) -> Result<String> {
    let text = whole.get(field).and_then(Json::as_str).unwrap_or_default();
    match whole.get("zip").and_then(Json::as_str) {
        Some("gzip") => gunzip_base64(text),
        _ => Ok(text.to_string()),
    }
}

/// A whole `res` as the app's answer.
fn answer_of(whole: &Json) -> Result<Answer> {
    let status = whole.get("status").and_then(Json::as_u64).unwrap_or(0);
    if status == 0 {
        let error = whole
            .get("error")
            .and_then(Json::as_str)
            .unwrap_or("The computer gave no answer.");
        return Err(anyhow!("{error}"));
    }
    Ok(Answer {
        status: status as u16,
        body: unpacked(whole, "body")?,
    })
}

/// `event` on the first relay that takes it, paced; a rate-limited refusal goes again a second later.
async fn publish(relays: &[Relay], pacer: &Pacer, event: &Event) {
    for _ in 0..=RATE_RETRIES {
        pacer.ready().await;
        match roostr_nostr::relay::publish_any(relays, event, PUBLISH_TIMEOUT).await {
            Ok(()) => return,
            Err(RelayError::Rejected(why)) if why.contains("rate") => {
                roostr_nostr::sleep(Duration::from_secs(1)).await
            }
            Err(error) => return log::warn!("[remote] no relay took a message: {error}"),
        }
    }
}

impl Transport for Remote {
    fn direct_lines(&self) -> bool {
        false
    }


    fn send(
        &self,
        method: &'static str,
        path: &str,
        body: Option<String>,
    ) -> BoxFuture<Result<Answer>> {
        let (remote, path) = (self.clone(), path.to_string());
        boxed(async move { remote.request(method, &path, body).await })
    }

    /// A `Hello` (the computer's stream is shared, so this one may have missed anything), then
    /// every commit the computer streams while this is held; renewed every minute.
    fn events(&self) -> BoxStream<Result<BackendEvent>> {
        let (tx, rx) = mpsc::unbounded();
        let _ = tx.unbounded_send(Ok(BackendEvent::Hello));
        let renew = {
            let mut pipe = self.shared.pipe.lock();
            pipe.streams.retain(|tx| !tx.is_closed());
            pipe.streams.push(tx);
            !std::mem::replace(&mut pipe.renewing, true)
        };
        self.subscribe();
        if renew {
            let remote = self.clone();
            crate::rt::spawn(async move {
                loop {
                    roostr_nostr::sleep(EVENTS_TTL / 2).await;
                    let held = {
                        let mut pipe = remote.shared.pipe.lock();
                        pipe.streams.retain(|tx| !tx.is_closed());
                        pipe.renewing = !pipe.streams.is_empty();
                        pipe.renewing
                    };
                    if !held {
                        return;
                    }
                    remote.subscribe();
                }
            });
        }
        boxed_stream(rx)
    }
}

#[cfg(test)]
mod tests;
