//! One-time moves of what earlier versions kept elsewhere: a space's own `order` field into the
//! preferences' space order, and this device's folded pins onto the pinned objects.

use std::collections::HashMap;

use crate::pins::{self, COLLAPSED_KEY};
use crate::store::ObjectSlot;
use crate::types::Value;
use crate::{State, api};

/// The device-local map earlier builds kept (object id -> folded).
pub const LEGACY_FOLDS: &str = "widget-collapsed";

/// What is still to move, while the app runs.
#[derive(Default)]
pub struct Moves {
    order_moved: bool,
    /// The folds still to move, read once.
    folds: Option<HashMap<String, bool>>,
}

impl Moves {
    /// Moves what can be moved by now: asked at each poll.
    pub fn step(&mut self, s: &mut State) {
        if !s.store.loaded || s.store.channels.is_empty() {
            return;
        }
        if !self.order_moved && s.store.status.preparing.is_none() {
            self.order_moved = true;
            space_order(s);
        }
        self.folds(s);
    }

    /// Writes the folds onto pinned objects with no `pin_collapsed` yet, once each (the local
    /// key goes when all are done; ids the vault no longer lists are dropped once history has
    /// synced).
    fn folds(&mut self, s: &mut State) {
        let folds = self.folds.get_or_insert_with(|| {
            let kept: HashMap<String, bool> = s.ui.get(LEGACY_FOLDS).unwrap_or_default();
            if kept.is_empty() {
                s.ui.remove(LEGACY_FOLDS);
            }
            kept
        });
        if folds.is_empty() {
            return;
        }
        let mut load = Vec::new();
        let mut writes = Vec::new();
        let bootstrapped = s.store.status.bootstrapped;
        folds.retain(|id, collapsed| {
            if s.store.summary(id).is_none() {
                return !bootstrapped;
            }
            match s.store.object_slot(id) {
                None => {
                    load.push(id.clone());
                    true
                }
                Some(ObjectSlot::Loading) => true,
                Some(ObjectSlot::Failed(_)) => false,
                Some(ObjectSlot::Ready(object)) => {
                    // Open is the default: only a fold needs writing.
                    if *collapsed && pins::collapsed(&object.fields).is_none() {
                        writes.push(id.clone());
                    }
                    false
                }
            }
        });
        let done = folds.is_empty();
        for id in &load {
            s.store.ensure_object(id);
        }
        for id in writes {
            api::note::set_field(&id, COLLAPSED_KEY, Value::bool(true), s).detach_and_log_err(&s.rt);
        }
        if done {
            s.ui.remove(LEGACY_FOLDS);
        }
    }
}

/// `moveSpaceOrder`: the legacy `order` field on owned spaces moves into the preferences' space
/// order.
fn space_order(s: &mut State) {
    let fetches: Vec<_> = s
        .store
        .channels
        .iter()
        .filter(|c| c.owner.is_empty())
        .map(|c| (c.id.clone(), s.store.fetch_object(&c.id)))
        .collect();
    s.rt.spawn(async move |cx| {
        let mut found: Vec<(String, f64)> = Vec::new();
        for (id, fetch) in fetches {
            if let Ok(object) = fetch.await
                && let Some(n) = object.field("order").and_then(|v| v.as_number())
            {
                found.push((id, n));
            }
        }
        if found.is_empty() {
            return;
        }
        cx.update(|s| {
            let missing: Vec<(String, f64)> = found
                .iter()
                .filter(|(id, _)| !s.store.space_order.contains_key(id))
                .cloned()
                .collect();
            if !missing.is_empty() {
                for (id, n) in missing {
                    s.store.space_order.insert(id, n);
                }
                let order = s.store.space_order.clone();
                api::user_prefs::set_space_order(&order, s).detach_and_log_err(&s.rt);
            }
            for (id, _) in &found {
                api::note::delete_field(id, "order", s).detach_and_log_err(&s.rt);
            }
        });
    })
    .detach();
}
