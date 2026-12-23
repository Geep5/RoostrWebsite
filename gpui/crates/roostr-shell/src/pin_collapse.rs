//! Folded pinned widgets (sidebar and space-home cards): the state is the
//! pinned object's own `pin_collapsed` field, so it syncs with the vault. A
//! fold shows at once and holds until the mutation lands and the object is
//! refetched; a change from elsewhere shows when the object's commit arrives.
//! The per-device map of earlier builds is moved onto the objects
//! (`roostr_core::moves`).

use std::collections::HashMap;
use std::sync::Arc;

use roostr_core::moves::Moves;
use roostr_core::pins::{self, COLLAPSED_KEY};
use roostr_core::types::{Object, Value};
use roostr_core::{State, api};

/// A fold this device asked for, shown until the object reflects it.
struct PendingFold {
    collapsed: bool,
    /// The cached object when the mutation landed; a newer one settles the fold.
    landed: Option<Option<Arc<Object>>>,
}

/// This device's folds.
#[derive(Default)]
pub(crate) struct PinFolds {
    pending: HashMap<String, PendingFold>,
}

fn same_object(a: &Option<Arc<Object>>, b: &Option<Arc<Object>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// The object's stored fold: `None` = not loaded, `Some(None)` = never folded.
fn stored(s: &State, id: &str) -> (Option<Arc<Object>>, Option<Option<bool>>) {
    let object = s.store.object(id);
    let stored = object.as_deref().map(|o| pins::collapsed(&o.fields));
    (object, stored)
}

/// A pending fold that the object now reflects (or that a newer object replaced).
fn settled(pending: &PendingFold, s: &State, id: &str) -> bool {
    let (object, stored) = stored(s, id);
    match &pending.landed {
        None => false,
        Some(at) => {
            stored.flatten().unwrap_or(false) == pending.collapsed || !same_object(at, &object)
        }
    }
}

/// Whether pin `id`'s widget is folded: this device's unsettled fold, else the
/// object's field (absent = open; not loaded yet = folded, so a folded widget
/// never flashes open).
pub(crate) fn collapsed(s: &State, id: &str) -> bool {
    if let Some(pending) = s.get::<PinFolds>().and_then(|f| f.pending.get(id))
        && !settled(pending, s, id)
    {
        return pending.collapsed;
    }
    let (_, stored) = stored(s, id);
    stored.is_none_or(|s| s.unwrap_or(false))
}

/// This device folded or unfolded pin `id` and that hasn't settled: its fold animates.
pub(crate) fn own(s: &State, id: &str) -> bool {
    s.get::<PinFolds>()
        .is_some_and(|f| f.pending.contains_key(id))
}

/// Fold or unfold pin `id`: one `set_field` on the object.
pub(crate) fn toggle(s: &mut State, id: &str) {
    let collapsed = !collapsed(s, id);
    s.slot::<PinFolds>().pending.insert(
        id.to_string(),
        PendingFold {
            collapsed,
            landed: None,
        },
    );
    let task = api::note::set_field(id, COLLAPSED_KEY, Value::bool(collapsed), s);
    let id = id.to_string();
    s.rt.spawn(async move |cx| {
        let result = task.await;
        cx.update(|s| {
            let at = s.store.object(&id);
            let folds = s.slot::<PinFolds>();
            let Some(pending) = folds.pending.get_mut(&id) else {
                return;
            };
            if pending.collapsed != collapsed {
                return; // A later toggle owns it.
            }
            match result {
                Ok(_) => pending.landed = Some(at),
                Err(error) => {
                    log::warn!("folding pin {id}: {error:#}");
                    folds.pending.remove(&id);
                }
            }
        });
    })
    .detach();
}

/// Keep the folds current (an `on_poll` listener's work): ask for the pinned
/// objects of `pinned` the store was never asked for, drop settled folds, and
/// move what earlier versions kept elsewhere. True when anything the view
/// reads changed.
pub(crate) fn sync(s: &mut State, pinned: &[String]) -> bool {
    let mut changed = false;
    for id in pinned {
        if s.store.object_slot(id).is_none() {
            s.store.ensure_object(id);
        }
    }
    let done: Vec<String> = s
        .get::<PinFolds>()
        .map(|f| {
            f.pending
                .iter()
                .filter(|(id, p)| settled(p, s, id))
                .map(|(id, _)| id.clone())
                .collect()
        })
        .unwrap_or_default();
    if !done.is_empty() {
        let folds = s.slot::<PinFolds>();
        for id in done {
            folds.pending.remove(&id);
        }
        changed = true;
    }
    let mut moves = std::mem::take(s.slot::<Moves>());
    moves.step(s);
    s.put(moves);
    changed
}
