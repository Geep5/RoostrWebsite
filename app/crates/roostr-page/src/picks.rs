//! Whole blocks picked, side by side or apart: a selection of its own kind, so copying, cutting,
//! pasting, deleting and typing work on it as on any other.

use std::collections::BTreeMap;
use std::sync::Arc;

use nsh_base::rich_editor::model::{Fragment, Node, ResolvedPos, Slice};
use nsh_base::rich_editor::state::{
    CustomBookmark, CustomSelection, Decoration, DecorationSet, EditorState, KeyEvent, Plugin, PluginSpec, Selection,
    SelectionBookmark, SelectionRange, TextSelection, Transaction,
};
use nsh_base::rich_editor::transform::Mappable;
use roostr_core::types::style;
use serde_json::{Value, json};

use crate::columns::topmost;
use crate::insert::remove;
use crate::keys::{TEXT, blank, fresh, line};

/// The picked blocks, by where they start, from the top of the page down.
#[derive(Clone, Debug)]
pub struct Picked {
    starts: Vec<usize>,
    ranges: Vec<SelectionRange>,
}

impl Picked {
    /// The blocks starting at `at`; none when there are none.
    pub fn new(doc: &Node, at: &[usize]) -> Option<Selection> {
        let starts = topmost(doc, at);
        let range = |at: &usize| {
            let end = at + doc.node_at(*at)?.node_size();
            Some(SelectionRange::new(doc.resolve(*at).ok()?, doc.resolve(end).ok()?))
        };
        let ranges: Vec<SelectionRange> = starts.iter().filter_map(range).collect();
        (!ranges.is_empty()).then(|| Selection::custom(Arc::new(Picked { starts, ranges })))
    }

    pub fn of(selection: &Selection) -> Option<&Picked> {
        selection.as_custom()
    }

    pub fn starts(&self) -> &[usize] {
        &self.starts
    }

    fn nodes(&self) -> Vec<Node> {
        self.ranges.iter().filter_map(|r| r.from.node_after()).collect()
    }
}

/// The picked blocks of `state`, or none.
pub fn picked(state: &EditorState) -> Vec<usize> {
    Picked::of(state.selection()).map(|p| p.starts.clone()).unwrap_or_default()
}

/// Picks the block starting at `at`, or lets it go when it is picked.
pub fn toggle(state: &EditorState, at: usize) -> Transaction {
    let mut starts = picked(state);
    match starts.iter().position(|s| *s == at) {
        Some(i) => {
            starts.remove(i);
        }
        None => starts.push(at),
    }
    pick(state, &starts)
}

/// Picks the blocks starting at `at`; with none, the caret comes back.
pub fn pick(state: &EditorState, at: &[usize]) -> Transaction {
    let mut tr = state.tr();
    let selection = Picked::new(tr.doc(), at)
        .unwrap_or_else(|| Selection::near(state.selection().resolved_head(), 1));
    tr.set_selection(selection);
    tr
}

/// Every block one could press, from the top of the page down.
pub fn all(doc: &Node) -> Vec<usize> {
    let mut starts = Vec::new();
    doc.descendants(&mut |node, pos, _, _| {
        if node.ty().name() == "block" {
            starts.push(pos);
        }
        matches!(node.ty().name(), "block" | "row" | "column")
    });
    starts
}

/// The blocks from the one starting at `a` to the one starting at `b`.
pub fn between(doc: &Node, a: usize, b: usize) -> Vec<usize> {
    let (from, to) = (a.min(b), a.max(b));
    all(doc).into_iter().filter(|at| (from..=to).contains(at)).collect()
}

const KIND: &str = "blocks";

impl CustomSelection for Picked {
    fn json_id(&self) -> &str {
        KIND
    }

    fn anchor(&self) -> &ResolvedPos {
        &self.ranges[0].from
    }

    fn head(&self) -> &ResolvedPos {
        &self.ranges[self.ranges.len() - 1].to
    }

    fn ranges(&self) -> &[SelectionRange] {
        &self.ranges
    }

    fn map(&self, doc: &Node, mapping: &dyn Mappable) -> Selection {
        Marks(self.starts.clone()).mapped(mapping).resolve(doc)
    }

    fn eq(&self, other: &Selection) -> bool {
        Picked::of(other).is_some_and(|o| o.starts == self.starts)
    }

    fn to_json(&self) -> Value {
        json!({ "type": KIND, "at": self.starts })
    }

    fn bookmark(&self) -> SelectionBookmark {
        SelectionBookmark::Custom(Arc::new(Marks(self.starts.clone())))
    }

    fn content(&self) -> Slice {
        Slice::new(Fragment::from(self.nodes()), 0, 0)
    }

    /// The blocks are drawn as picked, not their text.
    fn visible(&self) -> bool {
        false
    }

    fn replace(&self, tr: &mut Transaction, content: &Slice) -> bool {
        let done = tr.mapping.maps.len();
        let at = self.starts[0];
        if content.content.size() == 0 {
            return remove(tr, &self.starts);
        }
        // Typed words go in a line where the first block was.
        let nodes = match content.content.child(0).is_text() {
            true => vec![fresh(line(0, content.content.clone(), false, None))],
            false => content.content.children().to_vec(),
        };
        let caret = at + TEXT + nodes[0].child(0).content().size();
        let words = nodes[0].child(0).is_textblock() && nodes.len() == 1;
        if tr.insert(at, Fragment::from(nodes)).is_err() {
            return false;
        }
        let mapping = tr.mapping.slice_from(done);
        let gone: Vec<usize> = self.starts.iter().map(|s| mapping.map(*s, 1)).collect();
        remove(tr, &gone);
        if words {
            let caret = TextSelection::create(tr.doc(), caret, None);
            tr.set_selection(caret);
        }
        true
    }
}

/// Picked blocks without their page: positions that follow its changes.
#[derive(Debug)]
struct Marks(Vec<usize>);

impl Marks {
    fn mapped(&self, mapping: &dyn Mappable) -> Marks {
        Marks(self.0.iter().map(|at| mapping.map_result(*at, 1)).filter(|r| !r.deleted).map(|r| r.pos).collect())
    }
}

impl CustomBookmark for Marks {
    fn map(&self, mapping: &dyn Mappable) -> SelectionBookmark {
        SelectionBookmark::Custom(Arc::new(self.mapped(mapping)))
    }

    fn resolve(&self, doc: &Node) -> Selection {
        Picked::new(doc, &self.0).unwrap_or_else(|| Selection::at_start(doc))
    }
}

/// Draws the picked blocks, and lets them go with Escape.
pub(crate) fn plugin() -> Plugin {
    Arc::new(Show)
}

struct Show;

impl PluginSpec for Show {
    fn handle_key_down(&self, state: &EditorState, event: &KeyEvent, dispatch: &mut dyn FnMut(Transaction)) -> bool {
        let starts = picked(state);
        let Some(last) = starts.last() else { return false };
        match event.key.as_str() {
            "Escape" => {
                let mut tr = pick(state, &[]);
                tr.scroll_into_view();
                dispatch(tr);
                true
            }
            // A line to write on, under what is picked.
            "Enter" => {
                let mut tr = state.tr();
                let end = last + state.doc().node_at(*last).map_or(0, |n| n.node_size());
                if tr.insert(end, blank().into()).is_ok() {
                    let caret = TextSelection::create(tr.doc(), end + TEXT, None);
                    tr.set_selection(caret);
                    dispatch(tr);
                }
                true
            }
            _ => false,
        }
    }

    fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
        let starts = picked(state);
        let class = BTreeMap::from([("class".to_owned(), json!("bg-primary/20 rounded-md"))]);
        let mut marks = Vec::new();
        for at in &starts {
            let Some(block) = state.doc().node_at(*at) else { continue };
            marks.push(Decoration::node(*at, at + block.node_size(), class.clone()));
            // What has a background of its own would hide it.
            block.descendants(&mut |node, pos, _, _| {
                let boxed = node.ty().name() == "code" || node.attrs().get("style") == Some(&json!(style::CALLOUT));
                if boxed {
                    let from = at + 1 + pos;
                    marks.push(Decoration::node(from, from + node.node_size(), class.clone()));
                }
                !node.is_textblock()
            });
        }
        (!marks.is_empty()).then(|| DecorationSet::create(state.doc(), marks))
    }
}
