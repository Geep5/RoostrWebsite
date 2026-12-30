//! What devices of an account tell each other beside records: live progress
//! and direct-line signals reach the host with their scope and a stranger's
//! never does, a signal goes out sealed for its scope, and a shared space's
//! key, invites and join requests travel by gift wrap.
#![cfg(not(target_family = "wasm"))]

#[path = "support/relay.rs"]
mod relay;
mod support;

use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use relay::TestRelay;
use roostr_core::live::LiveEvent;
use roostr_nostr::spacekeys::{InMemorySpaceKeyring, KeyFile, SpaceKeyring as _};
use roostr_nostr::{Event, EventTemplate, Keys, kinds, nip44};
use roostr_replica::account::invite::{JoinLink, list_join_requests, send_join_request};
use roostr_replica::account::{AccountHost, AccountSync, SharedSpaceInfo};
use roostr_replica::local::InMemoryLocalKv;
use roostr_replica::records::blind;
use serde_json::{Value, json};
use support::{block_on, eventually};

#[derive(Default)]
struct Host {
    signals: Mutex<Vec<(Value, Option<String>)>>,
    lives: Mutex<Vec<LiveEvent>>,
}

impl AccountHost for Host {
    fn on_space_key(&self) {}
    fn space_gone(&self, _: &str) -> bool {
        false
    }
    fn on_live(&self, event: LiveEvent) {
        self.lives.lock().push(event);
    }
    fn on_signal(&self, signal: Value, space: Option<String>) {
        self.signals.lock().push((signal, space));
    }
}

struct Device {
    sync: AccountSync,
    host: Arc<Host>,
    keyring: Arc<InMemorySpaceKeyring>,
    local: Arc<InMemoryLocalKv>,
}

fn device(keys: &Keys, relay: &TestRelay) -> Device {
    let host = Arc::new(Host::default());
    let keyring = Arc::new(InMemorySpaceKeyring::new(KeyFile::default()));
    let local = Arc::new(InMemoryLocalKv::new());
    let relays = vec![relay.url.clone()];
    let sync = AccountSync::new(keys.clone(), relays, keyring.clone(), local.clone(), host.clone());
    Device { sync, host, keyring, local }
}

/// Every relay event of `kind`.
fn of_kind(relay: &TestRelay, kind: u32) -> Vec<Event> {
    relay.world().events.iter().filter(|e| e.kind == kind).cloned().collect()
}

/// The device's ephemeral subscription with `filters` filters is up.
async fn listening(relay: &TestRelay, filters: usize) {
    let up = eventually(WAIT, async || relay.listens(kinds::SIGNAL, filters)).await;
    assert!(up, "never subscribed");
}

const WAIT: Duration = Duration::from_secs(30);

fn space(owner: &Keys) -> SharedSpaceInfo {
    SharedSpaceInfo {
        space_id: "sp".into(),
        key_hex: hex::encode([5u8; 32]),
        key_id: 1,
        writers: vec![owner.pubkey().to_string()],
        owner: Some(owner.pubkey().to_string()),
    }
}

fn payload(from: &str) -> Value {
    json!({"v":1,"type":"offer","from":from,"to":"phone","session":"s1","role":"host",
        "sdp":"v=0","candidate":"","mid":"","ts":1})
}

fn self_key(keys: &Keys) -> [u8; 32] {
    nip44::conversation_key(keys, keys.pubkey()).unwrap()
}

fn space_key() -> [u8; 32] {
    [5u8; 32]
}

fn signal(signer: &Keys, key: &[u8; 32], tags: Vec<Vec<String>>, body: &Value) -> Event {
    signer.sign(EventTemplate {
        kind: kinds::SIGNAL,
        created_at: roostr_nostr::now_s() + 1,
        tags,
        content: nip44::encrypt(&body.to_string(), key).unwrap(),
    })
}

fn progress(signer: &Keys, key: &[u8; 32], tags: &[&str], object: &str, seq: u64) -> Event {
    let body = json!({"v":1,"run":"r1","agent":"a","object":object,"thread":"__discussion__",
        "seq":seq,"kind":"step","text":"shell_exec: git status","ts":1});
    signer.sign(EventTemplate {
        kind: kinds::LIVE,
        created_at: roostr_nostr::now_s() + 1,
        tags: tags.iter().map(|tag| vec!["h".to_string(), tag.to_string()]).collect(),
        content: nip44::encrypt(&body.to_string(), key).unwrap(),
    })
}

/// `blind(key, "space:sp")`: the space stream's tag.
fn space_tag() -> String {
    blind(hex::encode(space_key()).as_bytes(), "space:sp")
}

#[test]
fn signals_reach_the_host_with_their_scope_and_strangers_are_dropped() {
    let relay = TestRelay::start();
    let (me, host, stranger) = (Keys::generate(), Keys::generate(), Keys::generate());
    block_on(async {
        let d = device(&me, &relay);
        d.sync.start();
        // A space learned while running is listened to as well.
        d.sync.set_shared_spaces(vec![space(&host)]);
        listening(&relay, 2).await;
        let h = vec![vec!["h".to_string(), space_tag()]];

        // Own, personal: its own scope.
        relay.insert(signal(&me, &self_key(&me), vec![], &payload("own")));
        // A stranger cannot speak in this account's own scope.
        relay.insert(signal(&stranger, &self_key(&stranger), vec![], &payload("x1")));
        // The space's writer: the space's scope.
        relay.insert(signal(&host, &space_key(), h.clone(), &payload("host")));
        // Someone holding the key but not a writer: dropped.
        relay.insert(signal(&stranger, &space_key(), h.clone(), &payload("x2")));
        // This account in the space: still its own scope.
        relay.insert(signal(&me, &space_key(), h, &payload("own-in-space")));

        let all = eventually(WAIT, async || d.host.signals.lock().len() >= 3).await;
        assert!(all, "three signals arrived: {:?}", d.host.signals.lock());
        roostr_nostr::sleep(Duration::from_millis(300)).await;
        let heard: Vec<(String, Option<String>)> = d
            .host
            .signals
            .lock()
            .iter()
            .map(|(p, space)| (p["from"].as_str().unwrap().to_string(), space.clone()))
            .collect();
        assert_eq!(
            heard,
            [
                ("own".to_string(), None),
                ("host".to_string(), Some("sp".to_string())),
                ("own-in-space".to_string(), None),
            ]
        );
        d.sync.stop();
    });
}

#[test]
fn live_progress_reaches_the_host_from_this_account_and_a_spaces_writers_only() {
    let relay = TestRelay::start();
    let (me, writer, stranger) = (Keys::generate(), Keys::generate(), Keys::generate());
    block_on(async {
        let d = device(&me, &relay);
        d.sync.set_shared_spaces(vec![space(&writer)]);
        d.sync.start();
        listening(&relay, 2).await;
        let mine = blind(&me.secret_bytes()[..], "mine");
        let theirs = blind(hex::encode(space_key()).as_bytes(), "theirs");
        let tag = space_tag();

        relay.insert(progress(&me, &self_key(&me), &[&mine], "mine", 1));
        relay.insert(progress(&writer, &space_key(), &[&theirs, &tag], "theirs", 2));
        relay.insert(progress(&stranger, &space_key(), &[&theirs, &tag], "theirs", 3));
        // Tagged as another object than it says.
        relay.insert(progress(&me, &self_key(&me), &[&theirs], "mine", 4));

        assert!(eventually(WAIT, async || d.host.lives.lock().len() >= 2).await);
        roostr_nostr::sleep(Duration::from_millis(300)).await;
        let heard: Vec<(String, u64)> = d.host.lives.lock().iter().map(|e| (e.object.clone(), e.seq)).collect();
        assert_eq!(heard, [("mine".to_string(), 1), ("theirs".to_string(), 2)]);

        // After the sockets were dropped it listens again.
        d.sync.resume();
        roostr_nostr::sleep(Duration::from_millis(300)).await;
        listening(&relay, 2).await;
        relay.insert(progress(&me, &self_key(&me), &[&mine], "mine", 5));
        assert!(eventually(WAIT, async || d.host.lives.lock().iter().any(|e| e.seq == 5)).await);
        d.sync.stop();
    });
}

#[test]
fn a_signal_goes_out_sealed_for_its_scope_and_a_hello_in_every_scope() {
    let relay = TestRelay::start();
    let (me, owner) = (Keys::generate(), Keys::generate());
    block_on(async {
        let d = device(&me, &relay);
        d.sync.set_shared_spaces(vec![space(&owner)]);
        let signals = || of_kind(&relay, kinds::SIGNAL);
        let open = |e: &Event, key: &[u8; 32]| -> Value {
            serde_json::from_str(&nip44::decrypt(&e.content, key).unwrap()).unwrap()
        };

        let answer = json!({"v":1,"type":"answer","from":"phone","to":"host-1","session":"s1",
            "role":"viewer","sdp":"v=0","candidate":"","mid":"","ts":1});
        d.sync.publish_signal(answer.clone(), Some("sp".into())).await.unwrap();
        let sent = signals();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].pubkey, me.pubkey());
        assert_eq!(sent[0].tags, vec![vec!["h".to_string(), space_tag()]]);
        assert_eq!(open(&sent[0], &space_key()), answer);

        d.sync.publish_signal(answer.clone(), None).await.unwrap();
        let sent = signals();
        assert_eq!(sent.len(), 2);
        assert!(sent[1].tags.is_empty(), "the account's own scope has no tags");
        assert_eq!(open(&sent[1], &self_key(&me)), answer);

        assert!(
            d.sync.publish_signal(answer.clone(), Some("unknown".into())).await.is_err(),
            "no key for that space"
        );

        let hello = json!({"v":1,"type":"hello","from":"phone","to":"","session":"",
            "role":"viewer","sdp":"","candidate":"","mid":"","ts":2});
        d.sync.publish_signal(hello.clone(), None).await.unwrap();
        let sent = signals();
        assert_eq!(sent.len(), 4, "personal + the space");
        let scopes: Vec<bool> = sent[2..].iter().map(|e| e.tags.is_empty()).collect();
        assert_eq!(scopes, [true, false]);
        assert_eq!(open(&sent[2], &self_key(&me)), hello);
        assert_eq!(open(&sent[3], &space_key()), hello);
    });
}

#[test]
fn a_space_key_reaches_its_member_once_and_a_join_request_its_owner() {
    let relay = TestRelay::start();
    let (owner, member) = (Keys::generate(), Keys::generate());
    block_on(async {
        let a = device(&owner, &relay);
        let key = a.keyring.ensure("garden").unwrap();
        a.sync.set_shared_spaces(vec![SharedSpaceInfo {
            space_id: "garden".into(),
            key_hex: key.key.clone(),
            key_id: 1,
            writers: vec![owner.pubkey().into(), member.pubkey().into()],
            owner: None,
        }]);
        for _ in 0..2 {
            a.sync
                .send_invite_wraps("garden".into(), key.key.clone(), 1, "Garden".into(), vec![member.pubkey().into()])
                .await;
        }
        assert_eq!(of_kind(&relay, kinds::GIFT_WRAP).len(), 1, "one wrap per member and key");

        let b = device(&member, &relay);
        b.sync.start();
        assert!(eventually(WAIT, async || b.keyring.get("garden").unwrap().is_some()).await);
        let entry = b.keyring.get("garden").unwrap().unwrap();
        assert_eq!((entry.key, entry.owner.as_deref()), (key.key, Some(owner.pubkey())));
        b.sync.stop();

        let link = JoinLink { space: "garden".into(), owner: owner.npub(), relays: vec![relay.url.clone()] };
        send_join_request(&member, &link).await.unwrap();
        a.sync.start();
        assert!(eventually(WAIT, async || !list_join_requests(&*a.local).is_empty()).await);
        let requests = list_join_requests(&*a.local);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].requester, member.pubkey());
        assert_eq!(requests[0].key, format!("garden/{}", member.pubkey()));
        a.sync.stop();
    });
}

/// Field report: with the app running on a computer over the relay, "@Grant" from an agent did not
/// stand out: it did not know whose name that is.
#[test]
fn over_the_relay_the_profile_is_read_and_written_there() {
    use roostr_core::profile::Source as _;
    block_on(async {
        let relay = TestRelay::start();
        let keys = Keys::generate();
        let profile = roostr_replica::remote::RelayProfile::new(keys.clone(), &[relay.url.clone()]);
        assert_eq!(profile.profile().await.unwrap(), json!({}), "none yet");
        let first = keys.sign(EventTemplate {
            kind: kinds::METADATA,
            created_at: roostr_nostr::now_s() - 60,
            tags: vec![],
            content: json!({ "name": "Grant Farwell", "about": "kept" }).to_string(),
        });
        roostr_nostr::Relay::new(relay.url.as_str()).publish(&first, WAIT).await.unwrap();
        assert_eq!(profile.profile().await.unwrap()["name"], "Grant Farwell");
        let saved = profile.save_profile(json!({ "name": "Grant" })).await.unwrap();
        assert_eq!(saved, json!({ "name": "Grant", "about": "kept" }));
        assert_eq!(profile.profile().await.unwrap(), saved);
    });
}
