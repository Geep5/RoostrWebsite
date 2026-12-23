//! What vault the app opens with.

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_family = "wasm")]
mod router;
#[cfg(target_family = "wasm")]
mod web;

#[cfg(not(target_family = "wasm"))]
use std::sync::Arc;

use nsh_core::prelude::untracked;
use roostr_core::State;
use roostr_core::nav::Route;

use crate::shell::is_phone;

/// The state over this computer's store (`GLON_DATA`, `ROOSTR_API`); on an iPhone over the
/// phone's own replica, unless a simulator run names a store.
#[cfg(not(target_family = "wasm"))]
pub fn state() -> State {
    #[cfg(target_os = "ios")]
    if std::env::var_os("GLON_DATA").is_none() {
        return ios::state();
    }
    use roostr_core::daemon::{DaemonBackend, DaemonConfig};
    use roostr_core::harness::Harness;
    let mut s = match DaemonConfig::from_env() {
        Ok(config) => {
            let harness = Arc::new(Harness::new(config.clone()));
            State::new(Arc::new(DaemonBackend::new(config)), Some(harness))
        }
        Err(error) => {
            log::error!("no store: {error:#}");
            State::unopened()
        }
    };
    // A test run: the account's shared tabs stay as they are.
    if std::env::var_os("ROOSTR_ALONE").is_some() {
        s.nav.set_alone();
    }
    let asked = std::env::args().skip(1).find(|a| a.starts_with('/'));
    register(&mut s, asked.or_else(|| std::env::var("ROOSTR_OPEN").ok()));
    s
}

#[cfg(target_family = "wasm")]
pub use web::state;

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

/// The route asked for, at launch or by a link, opened once a space is picked.
#[derive(Default)]
struct Asked(Option<Route>);

pub(crate) fn register(s: &mut State, path: Option<String>) {
    s.slot::<Asked>().0 = path.map(|p| Route::parse(&p));
    s.on_poll(settle);
    roostr_files::register(s);
    crate::files::register(s);
    crate::table::register(s);
    crate::chat::register(s);
    roostr_finder::register(s);
}

/// Once the vault loaded: the space shown last (or the first), the page asked for at launch, a
/// space's top pin where nothing is open, and no tab of another space.
fn settle(s: &mut State) -> bool {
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
