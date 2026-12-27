//! Emoji reactions on messages: the ones offered first, and yours while they are on their way.

use std::hash::{Hash, Hasher};

use roostr_core::State;
use roostr_core::types::field_str;
use roostr_rt::Task;
use serde_json::json;

use crate::chat::{ChatMessage, Reaction};

/// The bar's quick emoji when the space and your recent ones leave room.
const DEFAULTS: [&str; 6] = ["👍", "❤️", "😂", "✅", "👀", "🔥"];

/// How many quick emoji the bar shows.
const QUICK: usize = 6;

/// Your recently used reactions in the UI state, newest first.
const RECENT_KEY: &str = "chat.recentReactions";

const RECENT_MAX: usize = 12;

/// One of your reactions sent and not yet in the object.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingReaction {
    pub message_id: String,
    pub emoji: String,
    pub removed: bool,
}

/// The emoji of the active space's Reaction objects, as last loaded.
#[derive(Default)]
struct SpaceReactions {
    space: String,
    /// The space's Reaction summaries (ids, edit times) the emoji were loaded for.
    sig: u64,
    emojis: Vec<String>,
    loading: Option<Task<()>>,
}

fn space_sig(s: &State, space: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for o in s
        .store
        .summaries
        .iter()
        .filter(|o| o.type_key == "reaction" && o.channel_id == space)
    {
        (&o.id, o.updated_at).hash(&mut h);
    }
    h.finish()
}

/// Loads the active space's Reaction emoji when they changed (or the space did).
pub fn load_space_reactions(s: &mut State) {
    let space = s.nav.space().to_string();
    let sig = space_sig(s, &space);
    let known = s.get::<SpaceReactions>();
    if known.is_some_and(|r| r.space == space && r.sig == sig) {
        return;
    }
    let rows = roostr_core::api::query_all(
        json!({ "type": "reaction", "filters": [{ "key": "channel", "condition": "equal", "value": space }] }),
        s,
    );
    let loaded = space.clone();
    let task = s.rt.spawn(async move |cx| {
        let Ok(rows) = rows.await else {
            return;
        };
        cx.update(|s| {
            let r = s.slot::<SpaceReactions>();
            if r.space != loaded {
                return;
            }
            r.emojis.clear();
            for row in &rows {
                let emoji = field_str(&row.fields, "emoji").trim();
                if !emoji.is_empty() && !r.emojis.iter().any(|e| e == emoji) {
                    r.emojis.push(emoji.to_string());
                }
            }
        });
    });
    let r = s.slot::<SpaceReactions>();
    if r.space != space {
        r.emojis.clear();
    }
    r.space = space;
    r.sig = sig;
    r.loading = Some(task);
}

/// The bar's quick emoji: the space's Reaction objects' first, then your recent ones, then
/// [`DEFAULTS`].
pub fn quick_emojis(s: &State) -> Vec<String> {
    let space = s.nav.space();
    let configured = s
        .get::<SpaceReactions>()
        .filter(|r| r.space == space)
        .map(|r| r.emojis.clone())
        .unwrap_or_default();
    let recent: Vec<String> = s.ui.get(RECENT_KEY).unwrap_or_default();
    let mut out: Vec<String> = Vec::with_capacity(QUICK);
    let defaults = DEFAULTS.iter().map(|e| e.to_string());
    for emoji in configured.into_iter().chain(recent).chain(defaults) {
        if out.len() == QUICK {
            break;
        }
        if !out.contains(&emoji) {
            out.push(emoji);
        }
    }
    out
}

/// `emoji` leads your recent reactions.
pub fn remember(s: &mut State, emoji: &str) {
    let mut recent: Vec<String> = s.ui.get(RECENT_KEY).unwrap_or_default();
    recent.retain(|e| e != emoji);
    recent.insert(0, emoji.to_string());
    recent.truncate(RECENT_MAX);
    s.ui.set(RECENT_KEY, &recent);
}

/// Shows your pending reactions on `messages`; each goes once the object carries it.
pub fn show_pending(pending: &mut Vec<PendingReaction>, messages: &mut [ChatMessage], me: &str) {
    pending.retain(|p| {
        let Some(m) = messages.iter_mut().find(|m| m.id == p.message_id) else {
            return false;
        };
        let at = m.reactions.iter().position(|r| r.emoji == p.emoji);
        let carried = at.is_some_and(|i| m.reactions[i].authors.iter().any(|a| a == me));
        if carried != p.removed {
            return false;
        }
        match (at, p.removed) {
            (Some(i), true) => {
                m.reactions[i].authors.retain(|a| a != me);
                if m.reactions[i].authors.is_empty() {
                    m.reactions.remove(i);
                }
            }
            (Some(i), false) => m.reactions[i].authors.push(me.to_string()),
            (None, false) => m.reactions.push(Reaction {
                emoji: p.emoji.clone(),
                authors: vec![me.to_string()],
            }),
            (None, true) => {}
        }
        true
    });
}
