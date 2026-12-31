//! Blocks side by side: putting them there, carrying blocks about, and taking away the columns
//! that are left empty or alone.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use nsh_base::rich_editor::model::{Fragment, Node, Slice};
use nsh_base::rich_editor::state::{EditorState, Plugin, PluginSpec, TextSelection, Transaction};
use nsh_base::rich_editor::transform::ReplaceAroundStep;
use roostr_core::types::Block;
use serde_json::json;

use crate::diff::side_by_side;
use crate::keys::{TEXT, blank};
use crate::picks::Picked;
use crate::write::make;
use crate::{Fresh, Page};

/// Where a block goes against another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
    /// First among the blocks under it.
    Inside,
    Left,
    Right,
}

fn is(node: &Node, name: &str) -> bool {
    node.ty().name() == name
}

/// Whether the block starting at `to` can have a block put at `side`.
pub fn takes(doc: &Node, to: usize, side: Side) -> bool {
    let Some(target) = doc.node_at(to) else { return false };
    match side {
        Side::Inside => is(&target, "block") && target.child(0).is_textblock(),
        _ => is(&target, "block") || is(&target, "row"),
    }
}

/// Puts `nodes` at the `side` of the block starting at `to`; says where the first one is.
pub fn beside(tr: &mut Transaction, nodes: Vec<Node>, to: usize, side: Side) -> Option<usize> {
    if nodes.is_empty() || !takes(tr.doc(), to, side) {
        return None;
    }
    let target = tr.doc().node_at(to)?;
    let rp = tr.doc().resolve(to).ok()?;
    let in_column = is(rp.parent(), "column");
    // Columns hold blocks, never columns again.
    let nodes = match side {
        Side::Left | Side::Right => flat(nodes),
        _ if in_column => flat(nodes),
        _ => nodes,
    };
    let after = to + target.node_size();
    let at = match side {
        Side::Above => to,
        Side::Below => after,
        Side::Inside => to + 1 + target.child(0).node_size(),
        Side::Left | Side::Right => {
            let column = make("column", Default::default(), nodes);
            let left = side == Side::Left;
            let (at, row) = if in_column {
                let (start, end) = (rp.before(rp.depth), rp.after(rp.depth));
                (if left { start } else { end }, rp.before(rp.depth - 1))
            } else if is(&target, "row") {
                (if left { to + 1 } else { after - 1 }, to)
            } else {
                let there = make("column", Default::default(), vec![target.clone()]);
                let (at, both) = match left {
                    true => (to + 2, vec![column, there]),
                    false => (to + 2 + there.node_size(), vec![there, column]),
                };
                let row = make("row", Default::default(), both);
                tr.replace(to, after, Slice::new(Fragment::from(vec![row]), 0, 0)).ok()?;
                return Some(at);
            };
            tr.insert(at, column.into()).ok()?;
            share_evenly(tr, row);
            return Some(at + 1);
        }
    };
    tr.insert(at, Fragment::from(nodes)).ok()?;
    Some(at)
}

/// Moves the blocks starting at `blocks` to the `side` of the one starting at `to`.
pub fn carry(tr: &mut Transaction, blocks: &[usize], to: usize, side: Side) -> bool {
    let nodes: Vec<(usize, Node)> = blocks.iter().filter_map(|at| Some((*at, tr.doc().node_at(*at)?))).collect();
    let within = |(at, node): &(usize, Node)| (*at..at + node.node_size()).contains(&to);
    if nodes.is_empty() || nodes.iter().any(within) || !takes(tr.doc(), to, side) {
        return false;
    }
    let done = tr.mapping.maps.len();
    for (at, node) in nodes.iter().rev() {
        if tr.delete(*at, at + node.node_size()).is_err() {
            return false;
        }
    }
    let to = tr.mapping.slice_from(done).map(to, 1);
    land(tr, nodes.into_iter().map(|(_, node)| node).collect(), to, side)
}

/// Puts copies of the blocks starting at `blocks` at the `side` of the one starting at `to`.
pub fn copy(tr: &mut Transaction, blocks: &[usize], to: usize, side: Side) -> bool {
    let nodes: Vec<Node> = blocks.iter().filter_map(|at| Some(anew(&tr.doc().node_at(*at)?))).collect();
    !nodes.is_empty() && takes(tr.doc(), to, side) && land(tr, nodes, to, side)
}

/// `node` without the ids of what it was copied from; it gets its own when the page is saved.
fn anew(node: &Node) -> Node {
    if node.is_text() || node.is_textblock() {
        return node.clone();
    }
    let mut attrs = node.attrs().clone();
    for name in ["id", "column", "columns", "rows"] {
        if let Some(id) = attrs.get_mut(name) {
            *id = json!("");
        }
    }
    make(node.ty().name(), attrs, node.content().iter().map(anew).collect())
}

/// Puts `nodes` there and leaves them picked, or the caret in the only one.
fn land(tr: &mut Transaction, nodes: Vec<Node>, to: usize, side: Side) -> bool {
    let many = nodes.len() > 1;
    let text = nodes[0].child(0).is_textblock();
    let sizes: Vec<usize> = nodes.iter().map(Node::node_size).collect();
    let Some(first) = beside(tr, nodes, to, side) else { return false };
    if many {
        let starts = sizes.iter().scan(first, |at, size| {
            *at += size;
            Some(*at - size)
        });
        if let Some(picked) = Picked::new(tr.doc(), &starts.collect::<Vec<_>>()) {
            tr.set_selection(picked);
        }
    } else if text {
        let caret = TextSelection::create(tr.doc(), first + TEXT, None);
        tr.set_selection(caret);
    }
    true
}

/// The blocks of `nodes`, those in columns one under the other.
pub(crate) fn flat(nodes: Vec<Node>) -> Vec<Node> {
    let mut out = Vec::new();
    for node in nodes {
        if is(&node, "row") {
            for column in node.content().iter() {
                out.extend(flat(column.content().children().to_vec()));
            }
        } else {
            out.push(node);
        }
    }
    out
}

/// Columns whose number changed share the room again, as the store has them do.
fn share_evenly(tr: &mut Transaction, row: usize) {
    let Some(node) = tr.doc().node_at(row) else { return };
    let mut at = row + 1;
    for column in node.content().iter() {
        if let Some(mut fields) = column.attrs().get("fields").cloned()
            && fields["entries"].as_object_mut().is_some_and(|e| e.remove("width").is_some())
        {
            let _ = tr.set_node_attribute(at, "fields", fields);
        }
        at += column.node_size();
    }
}

/// Takes away empty columns, and the columns of a row that has only one.
pub fn tidy(tr: &mut Transaction) -> bool {
    let mut any = false;
    loop {
        let mut found = None;
        tr.doc().descendants(&mut |node, pos, _, _| {
            let loose = || node.child_count() < 2 || node.content().iter().any(|c| c.child_count() == 0);
            if found.is_none() && is(node, "row") && loose() {
                found = Some((pos, node.clone()));
            }
            found.is_none() && matches!(node.ty().name(), "block" | "row" | "column")
        });
        let Some((at, row)) = found else { return any };
        if !settle(tr, at, &row) {
            return any;
        }
        any = true;
    }
}

fn settle(tr: &mut Transaction, at: usize, row: &Node) -> bool {
    let kept = row.content().iter().filter(|c| c.child_count() > 0).count();
    if kept == 0 {
        let end = at + row.node_size();
        let alone = tr.doc().child_count() == 1 && tr.doc().content().size() == row.node_size();
        return match alone {
            true => crate::keys::put(tr, at, end, vec![blank()], TEXT),
            false => tr.delete(at, end).is_ok(),
        };
    }
    let mut end = at + row.node_size() - 1;
    for column in row.content().iter().rev() {
        let start = end - column.node_size();
        if column.child_count() == 0 && tr.delete(start, end).is_err() {
            return false;
        }
        end = start;
    }
    if kept > 1 {
        share_evenly(tr, at);
        return true;
    }
    // The one column's blocks take the row's place, the caret in them where it is.
    let Some(row) = tr.doc().node_at(at) else { return false };
    let end = at + row.node_size();
    tr.step(Box::new(ReplaceAroundStep::new(at, end, at + 2, end - 2, Slice::empty(), 0, true))).is_ok()
}

/// Keeps columns tidy while the page is edited. What another device wrote is shown as it is.
pub(crate) fn plugin() -> Plugin {
    Arc::new(Tidy)
}

struct Tidy;

impl PluginSpec for Tidy {
    fn append_transaction(&self, trs: &[Transaction], _: &EditorState, new: &EditorState) -> Option<Transaction> {
        if !trs.iter().any(|tr| tr.doc_changed() && tr.add_to_history()) {
            return None;
        }
        let mut tr = new.tr();
        tidy(&mut tr).then_some(tr)
    }
}

/// The ids the store gave the rows and columns it made, by the ids they have in `page`: found
/// from what is in them.
pub fn adopted(page: &Page, stored: &[Block]) -> HashMap<String, String> {
    let by_id: HashMap<&str, &Block> = stored.iter().map(|b| (b.id.as_str(), b)).collect();
    let parents: HashMap<&str, &Block> =
        stored.iter().flat_map(|b| b.children_ids.iter().map(move |c| (c.as_str(), b))).collect();
    let mut names = HashMap::new();
    // From the last: a column in a column is named before what it is in.
    for block in page.blocks.iter().rev() {
        let Some(kind) = side_by_side(block) else { continue };
        if by_id.get(block.id.as_str()).is_some_and(|b| b.children_ids == block.children_ids) {
            continue;
        }
        let first = block.children_ids.first().map(|c| names.get(c).unwrap_or(c));
        let parent = first.and_then(|c| parents.get(c.as_str()));
        if let Some(parent) = parent.filter(|p| side_by_side(p) == Some(kind) && p.id != block.id) {
            names.insert(block.id.clone(), parent.id.clone());
        }
    }
    names
}

impl Page {
    /// Gives blocks the ids of [`adopted`].
    pub fn rename(&mut self, names: &HashMap<String, String>) {
        let to = |id: &mut String| {
            if let Some(name) = names.get(id) {
                *id = name.clone();
            }
        };
        for block in &mut self.blocks {
            to(&mut block.id);
            block.children_ids.iter_mut().for_each(to);
        }
        self.roots.iter_mut().for_each(to);
    }
}

/// The nodes of `doc` that have one of the ids `names` replaces.
pub fn renamed(doc: &Node, names: &HashMap<String, String>) -> Vec<Fresh> {
    let mut found = Vec::new();
    doc.descendants(&mut |node, pos, _, _| {
        if let Some(id) = node.attrs().get("id").and_then(|v| v.as_str()).and_then(|id| names.get(id)) {
            found.push(Fresh { pos, attr: "id", id: id.clone() });
        }
        !node.is_textblock()
    });
    found
}

/// Writes ids into the nodes they were given to, outside the undo steps.
pub fn give_ids(tr: &mut Transaction, fresh: &[Fresh]) {
    for made in fresh {
        // The position is one the document was read at.
        let _ = tr.set_node_attribute(made.pos, made.attr, json!(made.id));
    }
    tr.set_add_to_history(false);
}

/// The topmost of the blocks starting at `at`: one inside another goes with it.
pub fn topmost(doc: &Node, at: &[usize]) -> Vec<usize> {
    let starts: HashSet<usize> = at.iter().copied().collect();
    let mut starts: Vec<usize> = starts.into_iter().collect();
    starts.sort_unstable();
    let mut end = 0;
    starts.retain(|at| {
        let Some(node) = doc.node_at(*at).filter(|n| is(n, "block") || is(n, "row")) else { return false };
        let free = *at >= end;
        if free {
            end = at + node.node_size();
        }
        free
    });
    starts
}
