//! A browser tab's vault: the account's serving computer over the relay, the browser's own
//! replica, the Roostr on this computer once paired, or, in Roostr Ext's side panel, the
//! serving computer through the extension.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use roostr_core::State;
use roostr_core::daemon_api::DaemonApi;
use roostr_core::harness::Harness;
use roostr_core::mode::{self, Mode};
use roostr_core::web::{self as transport, WebDaemonBackend};
use roostr_replica::ReplicaBackend;
use roostr_replica::local::{BrowserLocalKv, LocalKv as _};
use roostr_replica::remote::{self, Remote};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::closure::Closure;

use super::{Stage, register, router};

pub fn state() -> State {
    // What Roostr Ext hands over in the address is taken before the router reads the address.
    let embedded = transport::embedded();
    let browser = transport::browser_handover();
    transport::take_fragment_pairing();
    transport::take_fragment_bridge();
    let mut s = State::unopened();
    if let Some(source) = browser {
        s.put(source);
    }
    if embedded {
        s.put(roostr_core::launch::Embedded);
        s.nav.set_alone();
    }
    register(&mut s, None);
    let base = base();
    router::start(&mut s, &base);
    router::open_when_ready(&mut s, router::initial_route(&base));
    open(&mut s, &base);
    s
}

/// The path the app is served under, "" at the site's root.
fn base() -> String {
    let document = web_sys::window().and_then(|w| w.document());
    document
        .and_then(|d| d.query_selector("base").ok().flatten())
        .and_then(|b| b.get_attribute("href"))
        .map(|href| href.trim_end_matches('/').to_owned())
        .filter(|href| href.starts_with('/'))
        .unwrap_or_default()
}

/// A choice made here, else the pairing this tab has, else what the page's server says, else
/// the browser's own.
fn chosen_mode() -> Mode {
    let page = || {
        let document = web_sys::window()?.document()?;
        let meta = document.query_selector(r#"meta[name="roostr-mode"]"#).ok()??;
        Mode::parse(&meta.get_attribute("content")?)
    };
    mode::saved()
        .or_else(|| transport::paired_session().map(|_| Mode::Daemon))
        .or_else(page)
        .unwrap_or(Mode::Replica)
}

#[allow(clippy::arc_with_non_send_sync)]
fn open(s: &mut State, base: &str) {
    if transport::bridge_mode() {
        s.open(Arc::new(DaemonApi::over(transport::open_bridge())), None);
        return;
    }
    if chosen_mode() == Mode::Daemon {
        watch_pairing();
        if transport::paired_session().is_some() {
            s.open(Arc::new(WebDaemonBackend::default()), Some(Arc::new(Harness::web())));
        } else {
            s.put(Stage::Pair);
        }
        return;
    }
    match roostr_replica::identity::load(&BrowserLocalKv) {
        Some(keys) => open_remote(s, keys, base.to_owned()),
        None => open_replica(s, base),
    }
}

/// The serving computer over the relay; when none answers, this browser's own replica.
#[allow(clippy::arc_with_non_send_sync)]
fn open_remote(s: &mut State, keys: roostr_nostr::Keys, base: String) {
    let relays = roostr_replica::stored_relays(&BrowserLocalKv);
    let remote = match Remote::connect(keys, &relays) {
        Ok(remote) => remote,
        Err(error) => {
            log::warn!("remote mode can't start: {error:#}");
            return open_replica(s, &base);
        }
    };
    let last = BrowserLocalKv.get(remote::LAST_HOST);
    let within = if last.is_some() { remote::FIND_TIMEOUT } else { Duration::from_secs(3) };
    s.rt.spawn(async move |cx| {
        let host = remote.find_host(last.as_deref(), within).await;
        cx.update(|s| match host {
            Some(host) => {
                BrowserLocalKv.set(remote::LAST_HOST, Some(&host.machine));
                s.put(mode::Remote { host: host.host });
                s.open(Arc::new(DaemonApi::over(remote)), None);
            }
            None => open_replica(s, &base),
        });
    })
    .detach();
}

#[allow(clippy::arc_with_non_send_sync)]
fn open_replica(s: &mut State, base: &str) {
    let source = roostr_engine::WebSource::under(&format!("{base}/"));
    s.rt.spawn(async move |cx| {
        let opened = ReplicaBackend::open_browser(&source).await;
        cx.update(|s| match opened {
            Ok(backend) => {
                watch_visibility(backend.clone());
                if backend.keys().is_none() {
                    start_over_once_signed_in(backend.clone());
                }
                s.open(Arc::new(backend), None);
            }
            Err(error) => {
                log::error!("could not open the browser replica: {error:#}");
                s.put(Stage::Failed(format!("{error:#}")));
            }
        });
    })
    .detach();
}

/// Signing in gives the tab a key, with which it asks the serving computer instead of copying
/// the whole account.
fn start_over_once_signed_in(backend: ReplicaBackend) {
    roostr_replica::rt::spawn(async move {
        while backend.keys().is_none() {
            roostr_nostr::sleep(Duration::from_millis(500)).await;
        }
        reload();
    });
}

/// Pairing or unpairing, here or in another tab, starts the tab over.
fn watch_pairing() {
    let was = Cell::new(transport::paired_session().is_some());
    transport::on_pairing_change(move || {
        let paired = transport::paired_session().is_some();
        if was.replace(paired) != paired {
            reload();
        }
    });
}

/// Coming back to the tab reconnects the relays and catches up.
fn watch_visibility(backend: ReplicaBackend) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let shown = document.clone();
    let listener = Closure::<dyn FnMut()>::new(move || {
        if shown.visibility_state() == web_sys::VisibilityState::Visible {
            backend.resume();
        }
    });
    let _ = document
        .add_event_listener_with_callback("visibilitychange", listener.as_ref().unchecked_ref());
    // Lives as long as the page.
    listener.forget();
}

fn reload() {
    if let Some(window) = web_sys::window() {
        let _ = window.location().reload();
    }
}
