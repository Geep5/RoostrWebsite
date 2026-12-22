use std::collections::{HashMap, HashSet};

use roostr_core::types::{Block, pos};
use roostr_doc::{Op, Place};

use crate::Page;

/// The edits that turn `old` into `new`, in the order to apply them: new blocks and moves from
/// the top of the page down, then removals. A block that only stayed is not named.
pub fn diff(old: &Page, new: &Page) -> Vec<Op> {
    let before: HashMap<&str, &Block> = old.blocks.iter().map(|b| (b.id.as_str(), b)).collect();
    let after: HashMap<&str, &Block> = new.blocks.iter().map(|b| (b.id.as_str(), b)).collect();
    let mut ops = Vec::new();
    level("", &old.roots, &new.roots, &before, &after, &mut ops);
    for block in &new.blocks {
        let was = before.get(block.id.as_str());
        let kids = was.map_or(&[][..], |b| &b.children_ids);
        level(&block.id, kids, &block.children_ids, &before, &after, &mut ops);
        let looks = |b: &Block| (b.align.unwrap_or(0), b.background_color.clone().unwrap_or_default());
        if was.is_some_and(|b| looks(b) != looks(block)) {
            ops.push(Op::Attrs {
                id: block.id.clone(),
                align: block.align,
                background: block.background_color.clone(),
            });
        }
        if was.is_some_and(|b| b.content != block.content) {
            ops.push(Op::Content {
                id: block.id.clone(),
                content: block.content.clone(),
            });
        }
    }
    // Removing a block removes what is under it, so only the topmost is named. What stayed has
    // been moved out by now.
    let mut under_gone = HashSet::new();
    for block in &old.blocks {
        let gone = !after.contains_key(block.id.as_str());
        if gone {
            if !under_gone.contains(block.id.as_str()) {
                ops.push(Op::Remove { id: block.id.clone() });
            }
            under_gone.extend(block.children_ids.iter().map(String::as_str));
        }
    }
    ops
}

/// The inserts and moves among one parent's children ("" the page's roots). Children still in
/// order stay where they are, and the others are placed around them.
fn level(
    parent: &str,
    old: &[String],
    new: &[String],
    before: &HashMap<&str, &Block>,
    after: &HashMap<&str, &Block>,
    ops: &mut Vec<Op>,
) {
    if old == new {
        return;
    }
    let was_at: HashMap<&str, usize> = old.iter().enumerate().map(|(i, c)| (c.as_str(), i)).collect();
    let stays = in_order(new, &was_at);
    for (i, id) in new.iter().enumerate() {
        if stays.contains(id.as_str()) {
            continue;
        }
        let place = if i > 0 {
            Place::new(new[i - 1].clone(), pos::BOTTOM)
        } else if !parent.is_empty() {
            Place::new(parent, pos::INNER_FIRST)
        } else if let Some(next) = old.first() {
            // Above whatever is first now, which may be a block about to go.
            Place::new(next.clone(), pos::TOP)
        } else {
            Place::new("", pos::BOTTOM)
        };
        if before.contains_key(id.as_str()) {
            if place.target != *id {
                ops.push(Op::Move { id: id.clone(), to: place });
            }
        } else {
            ops.push(Op::Insert {
                block: Block {
                    children_ids: Vec::new(),
                    ..after[id.as_str()].clone()
                },
                at: place,
            });
        }
    }
}

/// The most of `new` whose old places already ascend (a longest increasing subsequence).
fn in_order<'a>(new: &'a [String], was_at: &HashMap<&str, usize>) -> HashSet<&'a str> {
    let kept: Vec<(&str, usize)> = new
        .iter()
        .filter_map(|id| Some((id.as_str(), *was_at.get(id.as_str())?)))
        .collect();
    let mut ends: Vec<usize> = Vec::new();
    let mut back = vec![usize::MAX; kept.len()];
    for (i, (_, at)) in kept.iter().enumerate() {
        let len = ends.partition_point(|e| kept[*e].1 < *at);
        if len > 0 {
            back[i] = ends[len - 1];
        }
        if len == ends.len() {
            ends.push(i);
        } else {
            ends[len] = i;
        }
    }
    let mut out = HashSet::new();
    let mut next = ends.last().copied().unwrap_or(usize::MAX);
    while next != usize::MAX {
        out.insert(kept[next].0);
        next = back[next];
    }
    out
}
