use std::collections::{HashMap, HashSet};

use roostr_core::types::{Block, layout, pos};
use roostr_doc::{Op, Place};

use crate::Page;

/// The edits that turn `old` into `new`, in the order to apply them: new blocks and moves from
/// the top of the page down, then removals. A block that only stayed is not named.
///
/// The store makes rows and columns itself, when a block is put to the side of another, and
/// takes away one left empty or alone after every single edit. So a row or a column made here
/// is never named: what is in it is put side by side, and its ids are learned from the store
/// afterwards ([`crate::adopted`]).
pub fn diff(old: &Page, new: &Page) -> Vec<Op> {
    let mut edits = Edits { before: by_id(old), after: by_id(new), ops: Vec::new() };
    edits.level("", &old.roots, &new.roots);
    for block in &new.blocks {
        let was = edits.before.get(block.id.as_str()).copied();
        if is(block, layout::ROW) {
            if edits.stays(&block.id) {
                edits.columns(block);
            }
        } else if !is(block, layout::COLUMN) || edits.holds(&block.id) {
            let kids = was.map_or(&[][..], |b| &b.children_ids);
            edits.level(&block.id, kids, &block.children_ids);
        }
        // A row or a column that is made anew is gone by now.
        let Some(was) = was.filter(|_| side_by_side(block).is_none() || edits.holds(&block.id)) else { continue };
        let looks = |b: &Block| (b.align.unwrap_or(0), b.background_color.clone().unwrap_or_default());
        if looks(was) != looks(block) {
            edits.ops.push(Op::Attrs {
                id: block.id.clone(),
                align: block.align,
                background: block.background_color.clone(),
            });
        }
        if was.content != block.content {
            edits.ops.push(Op::Content { id: block.id.clone(), content: block.content.clone() });
        }
    }
    let Edits { after, mut ops, .. } = edits;
    // Removing a block removes what is under it, so only the topmost is named. What stayed has
    // been moved out by now. Rows and columns go by themselves once they are empty.
    let mut under_gone = HashSet::new();
    for block in old.blocks.iter().filter(|b| !after.contains_key(b.id.as_str())) {
        let covered = under_gone.contains(block.id.as_str());
        let bare = side_by_side(block).is_some();
        if !covered && !bare {
            ops.push(Op::Remove { id: block.id.clone() });
        }
        if covered || !bare {
            under_gone.extend(block.children_ids.iter().map(String::as_str));
        }
    }
    ops
}

fn by_id(page: &Page) -> HashMap<&str, &Block> {
    page.blocks.iter().map(|b| (b.id.as_str(), b)).collect()
}

fn is(block: &Block, kind: u32) -> bool {
    side_by_side(block) == Some(kind)
}

/// Which of a row and a column a block is, when it is one.
pub(crate) fn side_by_side(block: &Block) -> Option<u32> {
    let style = block.content.layout.as_ref()?.style;
    matches!(style, layout::ROW | layout::COLUMN).then_some(style)
}

struct Edits<'a> {
    before: HashMap<&'a str, &'a Block>,
    after: HashMap<&'a str, &'a Block>,
    ops: Vec<Op>,
}

impl<'a> Edits<'a> {
    /// A block that was in the column `id` and still is: while there is one, the store keeps
    /// the column.
    fn kept(&self, id: &str) -> Option<&'a str> {
        let (was, now) = (self.before.get(id)?, self.after.get(id)?);
        let stays = |b: &&String| now.children_ids.contains(b) && self.after.get(b.as_str()).is_some_and(|b| side_by_side(b).is_none());
        was.children_ids.iter().find(stays).map(String::as_str)
    }

    /// Whether the row `id` is still the store's row: one of its columns stayed, and those that
    /// did kept their order. Any other row is made anew.
    fn stays(&self, id: &str) -> bool {
        let (Some(was), Some(now)) = (self.before.get(id), self.after.get(id)) else { return false };
        let place = |c: &String| was.children_ids.iter().position(|o| o == c);
        let places: Vec<usize> = now.children_ids.iter().filter_map(place).collect();
        let from_elsewhere = now.children_ids.iter().any(|c| place(c).is_none() && self.before.contains_key(c.as_str()));
        let still = |c: &&String| self.before.contains_key(c.as_str());
        !places.is_empty()
            && !from_elsewhere
            && places.is_sorted()
            && now.children_ids.len() > 1
            && now.children_ids.iter().filter(still).all(|c| self.kept(c).is_some())
    }

    /// Whether the row or column `id` is one the store has and keeps.
    fn holds(&self, id: &str) -> bool {
        self.stays(id) || {
            let row = self.after.values().find(|b| is(b, layout::ROW) && b.children_ids.iter().any(|c| c == id));
            self.before.contains_key(id) && row.is_some_and(|r| self.stays(&r.id))
        }
    }

    /// The block to name in place of `id`: itself, or the first one in a row made anew.
    fn stand(&self, id: &str) -> Option<&'a str> {
        let block = *self.after.get(id)?;
        if !is(block, layout::ROW) || self.stays(id) {
            return Some(&block.id);
        }
        self.lists(block).first()?.first().copied()
    }

    /// The columns of `row` that hold something, each as the blocks to name for what it holds.
    fn lists(&self, row: &Block) -> Vec<Vec<&'a str>> {
        let list = |c: &String| -> Vec<&'a str> {
            let kids = self.after.get(c.as_str()).map(|c| &c.children_ids[..]).unwrap_or_default();
            kids.iter().filter_map(|b| self.stand(b)).collect()
        };
        row.children_ids.iter().map(list).filter(|l| !l.is_empty()).collect()
    }

    /// Puts `id` at `place`: a move of a block that was there, else a new block.
    fn put(&mut self, id: &str, place: Place) {
        if self.before.contains_key(id) {
            if place.target != id {
                self.ops.push(Op::Move { id: id.to_owned(), to: place });
            }
        } else {
            let block = Block {
                children_ids: Vec::new(),
                ..(*self.after[id]).clone()
            };
            self.ops.push(Op::Insert { block, at: place });
        }
    }

    /// The inserts and moves among one parent's children ("" the page's roots). Children still in
    /// order stay where they are, and the others are placed around them.
    fn level(&mut self, parent: &str, old: &[String], new: &[String]) {
        if old == new && new.iter().all(|id| self.stand(id) == Some(id)) {
            return;
        }
        let stands: Vec<&'a str> = new.iter().filter_map(|id| self.stand(id)).collect();
        let was_at: HashMap<&str, usize> = old.iter().enumerate().map(|(i, c)| (c.as_str(), i)).collect();
        let stays = in_order(&stands, &was_at);
        for (i, id) in stands.iter().enumerate() {
            if stays.contains(id) {
                continue;
            }
            let place = if i > 0 {
                Place::new(stands[i - 1], pos::BOTTOM)
            } else if let Some(kept) = self.kept(parent).filter(|k| k != id) {
                // A column may go while its blocks are being moved; the one that stays does not.
                Place::new(kept, pos::TOP)
            } else if !parent.is_empty() {
                Place::new(parent, pos::INNER_FIRST)
            } else if let Some(next) = old.first() {
                // Above whatever is first now, which may be a block about to go.
                Place::new(next.clone(), pos::TOP)
            } else {
                Place::new("", pos::BOTTOM)
            };
            self.put(id, place);
        }
        for id in new {
            self.row(id);
        }
    }

    /// Puts what is in the row `id` side by side, when the row is made anew. Its first block is
    /// in its place already.
    fn row(&mut self, id: &str) {
        let Some(row) = self.after.get(id).copied().filter(|b| is(b, layout::ROW) && !self.stays(id)) else { return };
        let lists = self.lists(row);
        for pair in lists.windows(2) {
            self.put(pair[1][0], Place::new(pair[0][0], pos::RIGHT));
        }
        for list in &lists {
            self.rest(list);
        }
        for column in &row.children_ids {
            for id in self.after.get(column.as_str()).map(|c| &c.children_ids[..]).unwrap_or_default() {
                self.row(id);
            }
        }
    }

    /// What comes under a new column's first block.
    fn rest(&mut self, list: &[&str]) {
        for pair in list.windows(2) {
            self.put(pair[1], Place::new(pair[0], pos::BOTTOM));
        }
    }

    /// New columns among those a row keeps.
    fn columns(&mut self, row: &Block) {
        for (i, id) in row.children_ids.iter().enumerate() {
            if self.before.contains_key(id.as_str()) {
                continue;
            }
            let list = self.lists(&Block { children_ids: vec![id.clone()], ..Default::default() });
            let Some(list) = list.into_iter().next() else { continue };
            let anchor = |c: &String| -> Option<&'a str> {
                self.kept(c).or_else(|| self.stand(self.after.get(c.as_str())?.children_ids.first()?))
            };
            let left = row.children_ids[..i].iter().rev().find_map(anchor);
            let right = row.children_ids[i + 1..].iter().find_map(|c| self.kept(c));
            let place = match (left, right) {
                (Some(left), _) => Place::new(left, pos::RIGHT),
                (None, Some(right)) => Place::new(right, pos::LEFT),
                (None, None) => continue,
            };
            self.put(list[0], place);
            self.rest(&list);
            for id in &self.after[id.as_str()].children_ids {
                self.row(id);
            }
        }
    }
}

/// The most of `new` whose old places already ascend (a longest increasing subsequence).
fn in_order<'a>(new: &[&'a str], was_at: &HashMap<&str, usize>) -> HashSet<&'a str> {
    let kept: Vec<(&str, usize)> = new
        .iter()
        .filter_map(|id| Some((*id, *was_at.get(id)?)))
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
