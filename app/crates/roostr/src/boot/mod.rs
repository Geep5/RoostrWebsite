//! What vault the app opens with.

#[cfg(not(target_family = "wasm"))]
mod desktop;
#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_family = "wasm")]
mod router;
#[cfg(target_family = "wasm")]
mod web;

use nsh_core::prelude::*;
use roostr_core::State;
use roostr_core::nav::{Route, SitePage};

use crate::shell::is_phone;

/// The state over this computer's store (`GLON_DATA`, `ROOSTR_API`) or this app's own copy; on an
/// iPhone over the phone's own copy, unless a simulator run names a store.
#[cfg(not(target_family = "wasm"))]
pub fn state() -> State {
    #[cfg(target_os = "ios")]
    if ios::own() {
        return ios::state();
    }
    let mut s = State::unopened();
    desktop::open(&mut s);
    // A test run: the account's shared tabs stay as they are.
    if std::env::var_os("ROOSTR_ALONE").is_some() {
        s.nav.set_alone();
    }
    let asked = std::env::args().skip(1).find(|a| a.starts_with('/'));
    register(&mut s, asked.or_else(|| std::env::var("ROOSTR_OPEN").ok()));
    s
}

#[cfg(not(target_family = "wasm"))]
pub(crate) use desktop::chosen;
#[cfg(target_family = "wasm")]
pub(crate) use router::name_shown;
#[cfg(target_family = "wasm")]
pub(crate) use web::{base, chosen};
#[cfg(target_family = "wasm")]
pub use web::state;

/// Tries to open the vault once more.
pub(crate) fn again() {
    crate::live::act(|s| {
        if !matches!(s.get::<Stage>(), Some(Stage::Failed(_))) {
            return s.store.reconnect();
        }
        #[cfg(target_os = "ios")]
        if ios::own() {
            return Owner::detached().run(|| ios::open_vault(s));
        }
        #[cfg(not(target_family = "wasm"))]
        desktop::open(s);
        // A page that could not open starts over whole.
        #[cfg(target_family = "wasm")]
        web::reload();
    });
}

/// The account is another one now, or none: nothing of the one before stays.
pub(crate) fn start_over() {
    crate::live::act(State::start_over);
    // A signed-in tab may ask the serving computer instead: that is chosen as the page starts.
    #[cfg(target_family = "wasm")]
    web::reload();
}

/// Where opening the vault stands, before its store has anything to show.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Stage {
    /// It is opening, or open.
    #[default]
    Opening,
    /// This browser has to be paired with the Roostr on this computer.
    Pair,
    /// It can't open, and why.
    Failed(String),
}

/// Present when this browser was paired and no longer is.
#[cfg(target_family = "wasm")]
pub(crate) struct Lapsed;

/// Present in Roostr Ext's side panel where the extension carries what the app asks to the
/// person's computer: this browser then has neither key nor pairing, and no way for files.
#[cfg_attr(not(target_family = "wasm"), allow(dead_code))]
pub(crate) struct Bridged;

/// The object whose chat Roostr Ext's side panel frames alone, under its own header.
#[cfg_attr(not(target_family = "wasm"), allow(dead_code))]
pub(crate) struct Framed(pub String);

/// The route asked for, at launch or by a link, opened once a space is picked.
#[derive(Default)]
struct Asked(Option<Route>);

pub(crate) fn register(s: &mut State, path: Option<String>) {
    s.slot::<Asked>().0 = path.map(|p| Route::parse(&p));
    s.on_poll(settle);
    // What was opened lately comes first where objects are looked up.
    s.on_nav(|s, _| {
        if let Route::Object(id) = s.nav.route().clone() {
            roostr_core::recent::mark_opened(&id, s);
        }
    });
    crate::moves::register(s);
    roostr_files::register(s);
    crate::files::register(s);
    crate::table::register(s);
    crate::chat::register(s);
    roostr_finder::register(s);
}

/// Once the vault loaded: the space shown last (or the first), the page asked for at launch, a
/// space's top pin where nothing is open, and no tab of another space.
fn settle(s: &mut State) -> bool {
    // A link to join a space shows whatever the vault holds, or does not hold yet.
    if let Some(Route::Site(SitePage::Join(blob))) = &s.slot::<Asked>().0 {
        let blob = blob.clone();
        s.slot::<Asked>().0 = None;
        crate::join::ask(s, blob);
        return true;
    }
    if !s.store.loaded || s.store.channels.is_empty() {
        return false;
    }
    let mut changed = false;
    if s.nav.space().is_empty() {
        let remembered = roostr_core::Navigator::remembered_space(&s.ui);
        let found = remembered.clone().filter(|id| s.store.space(id).is_some());
        if found.is_none() && remembered.is_some() && s.store.status.preparing.is_some() {
            return false;
        }
        let space = found.unwrap_or_else(|| s.store.channels[0].id.clone());
        s.nav.use_space(&space, &mut s.ui);
        // A phone starts at its spaces, not at the page open last.
        if untracked(is_phone) {
            s.nav.set_phone(true, &mut s.ui);
            s.nav.navigate(Route::Home, &mut s.ui);
        }
        changed = true;
    }
    if let Some(route) = s.slot::<Asked>().0.take() {
        roostr_core::nav::navigate(route, s);
        changed = true;
    }
    if *s.nav.route() == Route::Home
        && !untracked(is_phone)
        && let Some(pin) = roostr_core::nav::top_pin(&s.nav.space().to_owned(), s)
    {
        s.nav.replace(Route::Object(pin), &mut s.ui);
        changed = true;
    }
    changed | roostr_core::nav::close_foreign_tabs(s)
}
