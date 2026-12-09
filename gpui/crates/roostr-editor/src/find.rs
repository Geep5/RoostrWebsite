//! Find in page over the body (`roostr_core::page_find`): every text block's
//! live text in reading order, table cells row by row and the content of
//! closed toggles included, and opening the toggles a match is inside.

use std::collections::HashMap;

use roostr_core::State;
use roostr_core::page_find;
use roostr_core::types::{Block, style};

use crate::editor::{Editor, editor};
use crate::toggles;

/// `(spot, text)` of every text `object_id`'s body shows, in reading order:
/// headings, paragraphs, list items, checkboxes, table cells, the content of
/// closed toggles too. Empty while the body is not open.
pub fn find_texts(s: &State, object_id: &str) -> Vec<(String, String)> {
    let Some(e) = editor(s, object_id) else {
        return Vec::new();
    };
    let by_id: HashMap<&str, &Block> = e.blocks.iter().map(|b| (b.id.as_str(), b)).collect();
    let mut out = Vec::new();
    for root in e.root_ids() {
        walk(e, &by_id, &root, &mut out);
    }
    out
}

fn walk(e: &Editor, by_id: &HashMap<&str, &Block>, id: &str, out: &mut Vec<(String, String)>) {
    let Some(block) = by_id.get(id) else {
        return;
    };
    if block.content.table.is_some() {
        let (cols, rows) = e.table_shape(id);
        for row in &rows {
            for col in &cols {
                push_text(e, by_id, &format!("{row}-{col}"), out);
            }
        }
        return;
    }
    push_text(e, by_id, id, out);
    for child in &block.children_ids {
        walk(e, by_id, child, out);
    }
}

fn push_text(e: &Editor, by_id: &HashMap<&str, &Block>, id: &str, out: &mut Vec<(String, String)>) {
    let Some(stored) = by_id.get(id).and_then(|b| b.content.text.as_ref()) else {
        return;
    };
    let text = e
        .texts
        .get(id)
        .map_or(stored.text.as_str(), |live| live.text());
    if !text.is_empty() {
        out.push((page_find::block(id), text.to_string()));
    }
}

/// Open every closed toggle `block_id` of `object_id`'s body sits inside, so
/// a match there shows. Returns whether one opened.
pub fn reveal_block(s: &mut State, object_id: &str, block_id: &str) -> bool {
    let toggles: Vec<String> = {
        let Some(e) = editor(s, object_id) else {
            return false;
        };
        let parent: HashMap<&str, &Block> = e
            .blocks
            .iter()
            .flat_map(|b| b.children_ids.iter().map(move |c| (c.as_str(), b)))
            .collect();
        let mut out = Vec::new();
        let mut at = block_id;
        // Bounded: a malformed body listing a block under its own subtree must not hang.
        for _ in 0..e.blocks.len() {
            let Some(up) = parent.get(at) else {
                break;
            };
            if up
                .content
                .text
                .as_ref()
                .is_some_and(|t| t.style == style::TOGGLE)
                && !toggles::is_toggle_open(object_id, &up.id, &s.ui)
            {
                out.push(up.id.clone());
            }
            at = up.id.as_str();
        }
        out
    };
    for id in &toggles {
        toggles::set_toggle_open(object_id, id, true, &mut s.ui);
    }
    !toggles.is_empty()
}
