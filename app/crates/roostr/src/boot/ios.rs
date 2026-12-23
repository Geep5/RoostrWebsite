//! An iPhone's vault: its own replica, with nothing else to ask. It syncs again when the app
//! comes back to the front or the way to the network changes, reminds of what repeats, and
//! opens the page a link or a tapped reminder names.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use futures::StreamExt as _;
use futures::channel::mpsc;
use nsh_core::platform::Lifecycle;
use nsh_core::prelude::*;
use nsh_platform_apple::notifications::{ForeignNotification, ForeignNotificationHandler, Presentation, set_foreign_handler};
use roostr_core::State;
use roostr_core::layout::SyncNow;
use roostr_core::nav::Route;
use roostr_phone::links::link_path;
use roostr_phone::{network, reminders};
use roostr_replica::ReplicaBackend;

use super::{Asked, Stage, register};
use crate::live::act;

/// Runs as the app loads: its window connects before [`state`] is asked for.
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static BEFORE_UIKIT: extern "C" fn() = {
    extern "C" fn follow() {
        roostr_phone::scene::take_over_restored();
    }
    follow
};

/// Whether the phone keeps its own copy; a simulator run may name a store instead.
pub fn own() -> bool {
    std::env::var_os("GLON_DATA").is_none()
}

pub fn state() -> State {
    let mut s = State::unopened();
    register(&mut s, None);
    open_vault(&mut s);
    follow_taps();
    follow_links();
    s
}

/// Opens the phone's copy, or says why it can't.
pub fn open_vault(s: &mut State) {
    let backend = match roostr_phone::open() {
        Ok(backend) => backend,
        Err(error) => {
            log::error!("could not open the replica: {error:#}");
            return s.put(Stage::Failed(format!("{error:#}")));
        }
    };
    s.put(Stage::Opening);
    let again = backend.clone();
    s.sync_now = Some(SyncNow(Rc::new(move |_| again.resume())));
    s.open(Arc::new(backend.clone()), None);
    reminders::follow(backend.clone(), s);
    follow_network(backend.clone());
    follow_front(backend);
}

/// Opens `route` with the next poll that has a space picked.
fn open(route: Route) {
    act(|s| s.slot::<Asked>().0 = Some(route));
}

/// The links that open the app, the one that launched it included.
fn follow_links() {
    spawn(async {
        loop {
            let url = next_url_scheme_open().await;
            match link_path(&url) {
                Some(path) => open(Route::parse(path)),
                None => log::warn!("not a Roostr link"),
            }
        }
    });
}

/// Taps on reminders, which NSH's notification delegate hands to the app. It keeps the one that
/// launched the app until it has a handler.
fn follow_taps() {
    let (tapped, mut taps) = mpsc::unbounded();
    // It runs whether or not its answer is awaited.
    drop(run_on_main_thread(move || set_foreign_handler(Reminders(tapped))));
    spawn(async move {
        while let Some(object_id) = taps.next().await {
            open(Route::Object(object_id));
        }
    });
}

struct Reminders(mpsc::UnboundedSender<String>);

impl ForeignNotificationHandler for Reminders {
    fn presentation(&self, _: &ForeignNotification) -> Presentation {
        Presentation::default().list(false).badge(false)
    }

    fn pressed(&self, reminder: &ForeignNotification) {
        if let Some(object_id) = reminder.user_info[reminders::OBJECT_KEY].as_str() {
            let _ = self.0.unbounded_send(object_id.to_owned());
        }
    }
}

/// Another way to the network leaves the old one's sockets dead: sync connects again.
fn follow_network(backend: ReplicaBackend) {
    let mut changes = network::watch();
    spawn(async move {
        while changes.next().await.is_some() {
            backend.resume();
        }
    });
}

/// iOS stops the app soon after it leaves the screen, and its sockets can be dead without
/// knowing it when it comes back: sync connects again.
fn follow_front(backend: ReplicaBackend) {
    let away = Cell::new(false);
    effect(move || match lifecycle() {
        Lifecycle::Background => away.set(true),
        Lifecycle::Active | Lifecycle::Inactive => {
            if away.replace(false) {
                backend.resume();
            }
        }
    });
}
