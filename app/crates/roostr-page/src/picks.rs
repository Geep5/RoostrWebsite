//! Whole blocks picked, side by side or apart: a selection of its own kind, so copying, cutting,
//! pasting, deleting and typing work on it as on any other.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use nsh_base::rich_editor::model::{Fragment, Node, ResolvedPos, Slice};
use nsh_base::rich_editor::state::{
    CustomBookmark, CustomSelection, Decoration, DecorationSet, EditorState, KeyEvent, Plugin, PluginSpec, Selection,
    SelectionBookmark, SelectionRange, TextSelection, Transaction,
};
use nsh_base::rich_editor::tables::is_in_table;
use nsh_base::rich_editor::transform::Mappable;
use roostr_core::types::style;
use serde_json::{Value, json};

use crate::columns::topmost;
use crate::insert::remove;
use crate::keys::{IsOpen, TEXT, blank, fresh, line};

/// The picked blocks, by where they start, from the top of the page down.
#[derive(Clone, Debug)]
pub struct Picked {
    starts: Vec<usize>,
    ranges: Vec<SelectionRange>,
    /// It grows from its top: that is what is kept in sight.
    up: bool,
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
        (!ranges.is_empty()).then(|| Selection::custom(Arc::new(Picked { starts, ranges, up: false })))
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

/// The blocks that show: those in a closed toggle do not.
fn seen(doc: &Node, is_open: &IsOpen) -> Vec<usize> {
    let mut starts = Vec::new();
    doc.descendants(&mut |node, pos, _, _| {
        if node.ty().name() != "block" {
            return matches!(node.ty().name(), "row" | "column");
        }
        starts.push(pos);
        let toggle = node.child(0).attrs().get("style") == Some(&json!(style::TOGGLE));
        !toggle || is_open(node.attrs().get("id").and_then(Value::as_str).unwrap_or(""))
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
        if self.up { &self.ranges[self.ranges.len() - 1].to } else { &self.ranges[0].from }
    }

    fn head(&self) -> &ResolvedPos {
        if self.up { &self.ranges[0].from } else { &self.ranges[self.ranges.len() - 1].to }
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

/// Draws the picked blocks, picks them with the keyboard, and lets them go with Escape.
pub(crate) fn plugin(is_open: IsOpen) -> Plugin {
    Arc::new(Show { is_open, trail: Mutex::default(), leaving: Mutex::default() })
}

struct Show {
    is_open: IsOpen,
    trail: Mutex<Trail>,
    /// Shift and an arrow (up or not) went to the editor with the caret inside a line.
    leaving: Mutex<Option<bool>>,
}

/// What Shift and the arrows picked, step by step: the other way goes back.
#[derive(Default)]
struct Trail {
    /// The page's size and the blocks it left picked; with others, it starts anew.
    last: (usize, Vec<usize>),
    up: bool,
    before: Vec<Vec<usize>>,
}

impl Trail {
    /// The blocks picked after one more step.
    fn step(&mut self, doc: &Node, now: Vec<usize>, up: bool, is_open: &IsOpen) -> Option<Vec<usize>> {
        let size = doc.content().size();
        if self.last.0 != size || self.last.1 != now {
            *self = Trail { up, ..Trail::default() };
        }
        let next = match self.before.pop_if(|_| self.up != up) {
            Some(before) => before,
            None => {
                self.up = up;
                let (first, last) = (*now.first()?, *now.last()?);
                let end = last + doc.node_at(last)?.node_size();
                let mut near = seen(doc, is_open).into_iter();
                let one = if up { near.take_while(|at| *at < first).last() } else { near.find(|at| *at >= end) }?;
                let all: Vec<usize> = now.iter().copied().chain([one]).collect();
                self.before.push(now);
                topmost(doc, &all)
            }
        };
        self.last = (size, next.clone());
        Some(next)
    }
}

/// The one line a text selection is in, as the ends of its text.
fn line_of(selection: &Selection) -> Option<(usize, usize)> {
    let (from, to) = (selection.resolved_from(), selection.resolved_to());
    let start = from.start(from.depth);
    let same = from.parent().is_textblock() && from.depth == to.depth && start == to.start(to.depth);
    same.then(|| (start, start + from.parent().content().size()))
}

impl Show {
    /// Shift with an arrow picks whole blocks: from a line's end on, and one more each time.
    fn extend(&self, state: &EditorState, up: bool, dispatch: &mut dyn FnMut(Transaction)) -> bool {
        let now = picked(state);
        let mut tr = state.tr();
        if now.is_empty() {
            let Some((start, end)) = line_of(state.selection()).filter(|_| !is_in_table(state)) else { return false };
            if state.selection().head() != if up { start } else { end } {
                *self.leaving.lock().expect("no panic holds this") = Some(up);
                return false;
            }
            let Some(one) = Picked::new(tr.doc(), &[start - TEXT]) else { return false };
            tr.set_selection(one);
        } else {
            let mut trail = self.trail.lock().expect("no panic holds this");
            let Some(next) = trail.step(state.doc(), now, up, &self.is_open) else { return true };
            let grown = Picked::new(tr.doc(), &next);
            let Some(grown) = grown.as_ref().and_then(Picked::of) else { return true };
            tr.set_selection(Selection::custom(Arc::new(Picked { up: trail.up, ..grown.clone() })));
        }
        tr.scroll_into_view();
        dispatch(tr);
        true
    }
}

/// All of the line's text, and when it is selected already, or there is none, the whole page.
fn everything(state: &EditorState, dispatch: &mut dyn FnMut(Transaction)) -> bool {
    let mut tr = state.tr();
    let selection = state.selection();
    if picked(state).is_empty() {
        if is_in_table(state) {
            return false;
        }
        if let Some((start, end)) = line_of(selection).filter(|line| *line != (selection.from(), selection.to())) {
            let text = TextSelection::create(tr.doc(), start, Some(end));
            tr.set_selection(text);
            dispatch(tr);
            return true;
        }
    }
    let Some(page) = Picked::new(tr.doc(), &all(state.doc())) else { return false };
    tr.set_selection(page);
    dispatch(tr);
    true
}

impl PluginSpec for Show {
    fn handle_key_down(&self, state: &EditorState, event: &KeyEvent, dispatch: &mut dyn FnMut(Transaction)) -> bool {
        *self.leaving.lock().expect("no panic holds this") = None;
        let held = (event.mod_key, event.ctrl || event.alt, event.shift);
        match (event.key.as_str(), held) {
            ("ArrowUp", (false, false, true)) => return self.extend(state, true, dispatch),
            ("ArrowDown", (false, false, true)) => return self.extend(state, false, dispatch),
            ("a", (true, _, false)) if !event.alt => return everything(state, dispatch),
            _ => {}
        }
        let starts = picked(state);
        let Some(last) = starts.last() else { return false };
        match event.key.as_str() {
            "Escape" => {
                dispatch(pick(state, &[]));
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

    /// Shift with an arrow stops at the line's own end first; the next press picks the line.
    fn append_transaction(&self, trs: &[Transaction], old: &EditorState, new: &EditorState) -> Option<Transaction> {
        let up = self.leaving.lock().expect("no panic holds this").take()?;
        let (start, end) = line_of(old.selection())?;
        let anchor = old.selection().anchor();
        let went = !(start..=end).contains(&new.selection().head());
        if !went || new.selection().anchor() != anchor || trs.iter().any(|tr| tr.doc_changed()) {
            return None;
        }
        let mut tr = new.tr();
        let rest = TextSelection::create(tr.doc(), anchor, Some(if up { start } else { end }));
        tr.set_selection(rest);
        Some(tr)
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
