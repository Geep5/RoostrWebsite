//! Managing a space: its default type, its bin, the link others join by, deleting or leaving it.

use anyhow::Result;
use roostr_core::create::{FALLBACK_TYPE, NOT_DEFAULTABLE};
use roostr_core::objects::type_glyph;
use roostr_core::store::Store;
use roostr_core::types::{QueryRow, field_str};
use roostr_core::{State, api};
use roostr_rt::Task;
use serde_json::json;

/// Whether this account administers the space (`Space::owner` is "" then).
pub fn is_owner(store: &Store, id: &str) -> bool {
    store.space(id).is_none_or(|sp| sp.owner.is_empty())
}

/// Whether the space can be deleted or left: an owner keeps at least one space, a member may
/// always leave.
pub fn can_go(store: &Store, id: &str) -> bool {
    !is_owner(store, id) || store.channels.len() > 1
}

fn name(store: &Store, id: &str) -> String {
    store.object(id).map(|o| o.field_str("name").trim().to_string()).unwrap_or_default()
}

/// What has to be typed to delete or leave the space: its own name, so the gate costs a look at
/// WHICH space this is. A space with no name keeps the action's word.
pub fn phrase(store: &Store, id: &str) -> String {
    phrase_for(&name(store, id), is_owner(store, id))
}

fn phrase_for(name: &str, owner: bool) -> String {
    match (name.is_empty(), owner) {
        (false, _) => name.to_string(),
        (true, true) => "delete".into(),
        (true, false) => "leave".into(),
    }
}

/// Whether what was typed is the phrase, whatever its case.
pub fn matches(typed: &str, phrase: &str) -> bool {
    typed.trim().to_lowercase() == phrase.to_lowercase()
}

/// The types a space can make by default, by name, each a key and "<icon> <name>".
pub fn default_types(store: &Store, id: &str) -> Vec<(String, String)> {
    let mut types: Vec<_> = store
        .types
        .iter()
        .filter(|t| t.space == id && !NOT_DEFAULTABLE.contains(&t.key.as_str()))
        .map(|t| {
            let icon = if t.icon.is_empty() { type_glyph(store, &t.key, id) } else { t.icon.clone() };
            (t.key.clone(), icon, if t.name.is_empty() { t.key.clone() } else { t.name.clone() })
        })
        .collect();
    types.sort_by_key(|t| t.2.to_lowercase());
    types.into_iter().map(|(key, icon, name)| (key, format!("{icon} {name}"))).collect()
}

pub fn default_type(store: &Store, id: &str) -> String {
    let kept = store.object(id).map(|o| o.field_str("default_type").to_string());
    kept.filter(|k| !k.is_empty()).unwrap_or_else(|| FALLBACK_TYPE.to_string())
}

/// Every deleted object of the space, the last deleted first. Emptying the bin removes exactly this list, so a page of
/// it would leave the rest behind.
pub fn bin(id: &str, s: &mut State) -> Task<Result<Vec<QueryRow>>> {
    let all = api::query_all(
        json!({ "includeDeleted": true, "filters": [{ "key": "channel", "condition": "equal", "value": id }] }),
        s,
    );
    s.rt.spawn(async move |_| {
        let mut gone: Vec<QueryRow> = all.await?.into_iter().filter(|r| r.deleted == Some(true)).collect();
        gone.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
        Ok(gone)
    })
}

/// The link another account asks to join by; "" while this account's own key isn't known.
pub fn join_link(id: &str, s: &State) -> String {
    let settings = s.store.settings.as_ref();
    let owner = settings.and_then(|s| s.npub.clone()).unwrap_or_default();
    if owner.is_empty() {
        return String::new();
    }
    roostr_core::invite::join_url(&roostr_core::invite::SpaceJoinLink {
        space: id.to_owned(),
        name: Some(name(&s.store, id)).filter(|n| !n.is_empty()),
        owner,
        relays: settings.map(|s| s.relays.clone()).unwrap_or_default(),
    })
}

/// An owner's space goes with every object in it, everywhere; a member's own copy goes.
pub fn remove(id: &str, s: &mut State) -> Task<Result<()>> {
    let (id, owner) = (id.to_owned(), is_owner(&s.store, id));
    s.rt.spawn(async move |cx| {
        if owner {
            // Every object, not a page of them: anything left behind is unreachable.
            let filter = json!({ "filters": [{ "key": "channel", "condition": "equal", "value": id }] });
            let held = cx.update(|s| api::query_all(filter, s)).await?;
            let mut ids = vec![id.clone()];
            ids.extend(held.into_iter().map(|r| r.id));
            cx.update(|s| api::note::vanish(&ids, s)).await?;
        } else {
            cx.update(|s| api::space::leave(&id, s)).await?;
        }
        cx.update(|s| {
            s.store.refresh_all();
            s.nav.forget(&id, &mut s.ui);
            let next = s.store.channels.iter().find(|c| c.id != id).map(|c| c.id.clone());
            match next {
                Some(next) => s.nav.use_space(&next, &mut s.ui),
                None => roostr_core::nav::navigate(roostr_core::Route::Home, s),
            }
        });
        Ok(())
    })
}

/// An object's name in the bin.
pub fn binned_name(row: &QueryRow) -> String {
    match field_str(&row.fields, "name") {
        "" => "Untitled".to_string(),
        name => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_space_goes_only_by_its_own_name() {
        assert_eq!(phrase_for("Farwell Castle", true), "Farwell Castle");
        assert_eq!((phrase_for("", true), phrase_for("", false)), ("delete".to_string(), "leave".to_string()));
        assert!(matches("  farwell castle ", "Farwell Castle"));
        assert!(!matches("Farwell", "Farwell Castle"));
    }
}
