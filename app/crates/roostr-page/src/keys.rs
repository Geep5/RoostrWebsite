//! What Enter, Tab, Backspace and the mark shortcuts do in a page.
//!
//! Each rule changes a transaction, so it is one undo step and works the same whichever view
//! shows the page. A rule that does not apply answers false and leaves the key to the editor.

use std::sync::Arc;

use nsh_base::rich_editor::commands::{BoxCommand, base_keymap, command, toggle_mark};
use nsh_base::rich_editor::extensions::{InputMatch, InputRule, input_rules, keymap, redo, undo};
use nsh_base::rich_editor::model::{Attrs, Fragment, Node, ResolvedPos, Slice};
use nsh_base::rich_editor::state::{EditorState, Plugin, PluginSpec, TextSelection, Transaction};
use nsh_base::rich_editor::tables::{TableEditingOptions, fix_tables_plugin, is_in_table, table_editing};
use roostr_core::types::style;
use roostr_doc::embed;
use serde_json::json;

use crate::insert::{self, Paste, Pasted};
use crate::write::make;
use crate::{clip, columns, picks, table};
use crate::schema::schema;

pub(crate) const LISTS: [u32; 4] = [style::BULLET, style::NUMBERED, style::CHECKBOX, style::TOGGLE];
const DIVIDERS: [&str; 3] = ["---", "—-", "***"];

/// Whether the toggle with this block id is open: a viewing choice kept on the device.
pub type IsOpen = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Hears of a link pasted by itself, which can still become something else.
pub type OnPasted = Arc<dyn Fn(Pasted) + Send + Sync>;

/// The keys and typing rules of a page.
pub fn plugins(is_open: IsOpen, pasted: OnPasted) -> Vec<Plugin> {
    let bind = |key: &str, command: BoxCommand| (key.to_owned(), command);
    let mark = |name: &str| toggle_mark(schema().mark_type(name).expect("a page mark"), None, true);
    let mut keys = vec![
        bind("Enter", in_cell(table::down(), rule(move |tr| enter(tr, &is_open)))),
        bind("Shift-Enter", rule(new_line)),
        bind("Tab", in_cell(table::next(false), rule(indent))),
        bind("Shift-Tab", in_cell(table::next(true), rule(outdent))),
        bind("Backspace", in_cell(rule(|tr| at_edge(tr, true)), rule(backspace))),
        bind("Delete", in_cell(rule(|tr| at_edge(tr, false)), rule(delete))),
        bind("Mod-b", mark("bold")),
        bind("Mod-i", mark("italic")),
        bind("Mod-u", mark("underline")),
        bind("Mod-e", mark("inline_code")),
        bind("Mod-Shift-s", mark("strike")),
        bind("Mod-z", command(undo)),
        bind("Mod-Shift-z", command(redo)),
    ];
    if cfg!(not(target_vendor = "apple")) {
        keys.push(bind("Mod-y", command(redo)));
    }
    let divider = InputRule::new(
        regex::Regex::new(r"^\s*(---|—-|\*\*\*)\s$").expect("a valid expression"),
        |state: &EditorState, _: &InputMatch, _, _| {
            let mut tr = state.tr();
            divide(&mut tr).then_some(tr)
        },
    );
    vec![
        picks::plugin(),
        columns::plugin(),
        clip::plugin(),
        table_editing(TableEditingOptions::default()),
        fix_tables_plugin(),
        keymap(keys),
        input_rules(vec![divider]),
        Arc::new(PasteLink(pasted)),
        clip::blocks(),
        keymap(base_keymap()),
    ]
}

/// `cell` in a table, `line` anywhere else.
fn in_cell(cell: BoxCommand, line: BoxCommand) -> BoxCommand {
    command(move |state, dispatch| if is_in_table(state) { cell(state, dispatch) } else { line(state, dispatch) })
}

/// At a cell's start Backspace has nothing to take, nor has Delete at its end.
fn at_edge(tr: &mut Transaction, start: bool) -> bool {
    let selection = tr.selection();
    let edge = |at: &ResolvedPos| if start { at.parent_offset == 0 } else { at.parent_offset == at.parent().content().size() };
    selection.cursor().is_some_and(edge)
}

/// Another line of the same block.
fn new_line(tr: &mut Transaction) -> bool {
    if !tr.selection().resolved_from().parent().is_textblock() {
        return false;
    }
    tr.insert_text("\n", None, None);
    true
}

/// A link pasted alone is more than its letters.
struct PasteLink(OnPasted);

impl PluginSpec for PasteLink {
    fn handle_paste(&self, state: &EditorState, slice: &Slice, dispatch: &mut dyn FnMut(Transaction)) -> bool {
        let text: Vec<String> = slice.content.children().iter().map(Node::text_content).collect();
        let text = text.join("\n");
        if !embed::is_single_url(&text) {
            return false;
        }
        let mut tr = state.tr();
        let done = insert::paste_link(&mut tr, text.trim());
        if done != Paste::No {
            tr.scroll_into_view();
            dispatch(tr);
        }
        if let Paste::Put(pasted) = &done {
            self.0(pasted.clone());
        }
        done != Paste::No
    }
}

pub(crate) fn rule(f: impl Fn(&mut Transaction) -> bool + Send + Sync + 'static) -> BoxCommand {
    command(move |state, dispatch| {
        let mut tr = state.tr();
        if !f(&mut tr) {
            return false;
        }
        if let Some(dispatch) = dispatch {
            tr.scroll_into_view();
            dispatch(tr);
        }
        true
    })
}

/// The caret in a line or a code block: its block, and where that is.
pub(crate) struct Caret {
    pub at: ResolvedPos,
    /// The caret's place in the line.
    pub offset: usize,
    /// The block's depth.
    pub depth: usize,
}

impl Caret {
    pub fn of(tr: &Transaction) -> Option<Caret> {
        let selection = tr.selection();
        let at = selection.cursor()?.clone();
        let depth = at.depth.checked_sub(1).filter(|_| at.parent().is_textblock())?;
        // A table's cell is no block: it has rules of its own.
        if at.node(depth).ty().name() != "block" {
            return None;
        }
        Some(Caret { offset: at.pos - at.start(at.depth), depth, at })
    }

    pub fn block(&self) -> &Node {
        self.at.node(self.depth)
    }

    pub fn body(&self) -> &Node {
        self.at.parent()
    }

    fn style(&self) -> u32 {
        style_of(self.body())
    }

    pub fn start(&self) -> usize {
        self.at.before(self.depth)
    }

    pub fn end(&self) -> usize {
        self.at.after(self.depth)
    }

    /// The block this one is in, when it is nested.
    fn parent(&self) -> Option<&Node> {
        let depth = self.depth.checked_sub(1).filter(|d| *d > 0)?;
        Some(self.at.node(depth)).filter(|n| n.ty().name() == "block")
    }

    fn is_last_in_parent(&self) -> bool {
        let up = self.depth - 1;
        self.at.index(up) + 1 == self.at.node(up).child_count()
    }
}

fn style_of(body: &Node) -> u32 {
    match body.ty().name() {
        "code" => style::CODE,
        _ => body.attrs().get("style").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
    }
}

pub(crate) fn children(block: &Node) -> Vec<Node> {
    (1..block.child_count()).map(|i| block.child(i).clone()).collect()
}

pub(crate) fn ticked(body: &Node) -> bool {
    body.attrs().get("checked").and_then(|v| v.as_bool()).unwrap_or(false)
}

pub(crate) fn line(kind: u32, text: Fragment, checked: bool, color: Option<&serde_json::Value>) -> Node {
    let checked = if checked && text.size() > 0 { json!(true) } else { json!(null) };
    let color = color.cloned().unwrap_or_default();
    let mut attrs = Attrs::from([("checked".to_owned(), checked), ("color".to_owned(), color)]);
    let name = if kind == style::CODE {
        "code"
    } else {
        attrs.insert("style".to_owned(), json!(kind));
        "line"
    };
    schema().node(name, Some(attrs), text, Vec::new()).expect("a page line")
}

/// An empty line of its own.
pub(crate) fn blank() -> Node {
    fresh(line(style::PARAGRAPH, Fragment::empty(), false, None))
}

/// A new block; it gets its id when the page is saved.
pub(crate) fn fresh(body: Node) -> Node {
    make("block", Attrs::new(), vec![body])
}

/// `block` with another body and other children.
pub(crate) fn with(block: &Node, body: Node, children: Vec<Node>) -> Node {
    let mut content = vec![body];
    content.extend(children);
    block.copy(Fragment::from(content))
}

/// Puts `nodes` in place of `from..to`, the caret `caret` past `from`.
pub(crate) fn put(tr: &mut Transaction, from: usize, to: usize, nodes: Vec<Node>, caret: usize) -> bool {
    if tr.replace(from, to, Slice::new(Fragment::from(nodes), 0, 0)).is_err() {
        return false;
    }
    let selection = TextSelection::create(tr.doc(), from + caret, None);
    tr.set_selection(selection);
    true
}

/// A block's own opening and its line's: where the first letter is.
pub(crate) const TEXT: usize = 2;

fn enter(tr: &mut Transaction, is_open: &IsOpen) -> bool {
    if !tr.selection().empty() {
        tr.delete_selection();
    }
    let Some(caret) = Caret::of(tr) else {
        return false;
    };
    let (block, body, kind) = (caret.block(), caret.body(), caret.style());
    if kind == style::CODE {
        tr.insert_text("\n", None, None);
        return true;
    }
    if divide(tr) {
        return true;
    }
    let (from, to, at) = (caret.start(), caret.end(), caret.offset);
    let (kids, size) = (children(block), body.content().size());
    let (empty, at_end) = (size == 0, at == size);
    let color = body.attrs().get("color");
    let is_list = LISTS.contains(&kind);
    let is_header = matches!(kind, style::HEADER1 | style::HEADER2 | style::HEADER3);
    let framed = matches!(kind, style::QUOTE | style::CALLOUT);
    let toggle = kind == style::TOGGLE;
    let open = toggle && is_open(block.attrs().get("id").and_then(|v| v.as_str()).unwrap_or(""));
    let parent = caret.parent().map(|p| style_of(p.child(0)));

    // An empty item leaves its list: out of the item it is in, else it becomes a plain line.
    if empty && (is_list || framed) {
        if parent.is_some_and(|p| LISTS.contains(&p)) && outdent(tr) {
            return true;
        }
        let plain = line(style::PARAGRAPH, Fragment::empty(), false, color);
        return put(tr, from, to, vec![with(block, plain, kids)], TEXT);
    }
    // A closed toggle is not split: a plain line goes under it, or over it from its start.
    if (toggle && !open || kind == style::CALLOUT) && at_end {
        return put(tr, to, to, vec![blank()], TEXT);
    }
    if toggle && !open && !kids.is_empty() && at == 0 {
        return put(tr, from, from, vec![blank()], TEXT);
    }
    // An empty last line steps out of the toggle, callout or quote it is in.
    if kind == style::PARAGRAPH
        && empty
        && matches!(parent, Some(style::TOGGLE | style::CALLOUT | style::QUOTE))
        && caret.is_last_in_parent()
        && outdent(tr)
    {
        return true;
    }

    // The new half's kind, and whether it is the half above.
    let (mut made, mut above) = (style::PARAGRAPH, false);
    if is_list || (!is_header && !at_end) {
        if at > 0 || kind == style::CHECKBOX {
            made = kind;
        }
        above = at == 0;
    }
    if is_header {
        above = at == 0;
    }
    if open {
        (made, above) = (style::PARAGRAPH, false);
    }
    // A block with children under it keeps them, its end of the line and the caret.
    if !toggle && !kids.is_empty() {
        above = true;
    }
    if framed && !at_end {
        made = kind;
    }
    let done = ticked(body);
    let (head, tail) = (body.content().cut(0, at), body.content().cut(at, size));
    if above {
        let over = fresh(line(made, head, done, None));
        let caret = over.node_size() + TEXT;
        let rest = with(block, line(kind, tail, done, color), kids);
        return put(tr, from, to, vec![over, rest], caret);
    }
    let under = fresh(line(made, tail, done, None));
    let head = line(kind, head, done, color);
    if open {
        let caret = 1 + head.node_size() + TEXT;
        let mut inside = vec![under];
        inside.extend(kids);
        return put(tr, from, to, vec![with(block, head, inside)], caret);
    }
    let head = with(block, head, kids);
    let caret = head.node_size() + TEXT;
    put(tr, from, to, vec![head, under], caret)
}

/// A line that is only `---` or `***` becomes a divider with a new line under it.
fn divide(tr: &mut Transaction) -> bool {
    let Some(caret) = Caret::of(tr) else {
        return false;
    };
    let text = caret.body().text_content();
    if caret.style() == style::CODE || !DIVIDERS.contains(&text.trim()) {
        return false;
    }
    let look = if text.trim() == "***" { "dots" } else { "line" };
    let body = insert::node_of(&insert::divider(look)).child(0).clone();
    let divider = with(caret.block(), body, Vec::new());
    let mut nodes = vec![divider, blank()];
    let at = nodes[0].node_size() + TEXT;
    // What was under the line stays, below.
    nodes.extend(children(caret.block()));
    put(tr, caret.start(), caret.end(), nodes, at)
}

/// Into the block above, as its last child.
fn indent(tr: &mut Transaction) -> bool {
    let Some(caret) = Caret::of(tr) else {
        return false;
    };
    let above = caret.at.doc().resolve(caret.start()).ok().and_then(|p| p.node_before());
    // Tab never leaves the page, even where it has nothing to do.
    let Some(above) = above.filter(|n| n.ty().name() == "block" && n.child(0).is_textblock()) else {
        return true;
    };
    let mut kids = children(&above);
    kids.push(caret.block().clone());
    let from = caret.start() - above.node_size();
    let at = above.node_size() - 1 + TEXT + caret.offset;
    let nodes = vec![with(&above, above.child(0).clone(), kids)];
    put(tr, from, caret.end(), nodes, at)
}

/// Out of the block it is in, to right under it.
fn outdent(tr: &mut Transaction) -> bool {
    let Some(caret) = Caret::of(tr) else {
        return false;
    };
    let Some(parent) = caret.parent() else {
        return true;
    };
    let index = caret.at.index(caret.depth - 1);
    let kids: Vec<Node> = (1..parent.child_count())
        .filter(|i| *i != index)
        .map(|i| parent.child(i).clone())
        .collect();
    let (from, to) = (caret.at.before(caret.depth - 1), caret.at.after(caret.depth - 1));
    let left = with(parent, parent.child(0).clone(), kids);
    let at = left.node_size() + TEXT + caret.offset;
    put(tr, from, to, vec![left, caret.block().clone()], at)
}

/// At a line's start: first back to a plain line, then onto the end of the line above.
fn backspace(tr: &mut Transaction) -> bool {
    let Some(caret) = Caret::of(tr).filter(|c| c.offset == 0) else {
        return false;
    };
    if caret.style() != style::PARAGRAPH {
        let body = caret.body();
        let plain = line(style::PARAGRAPH, body.content().clone(), false, body.attrs().get("color"));
        let block = with(caret.block(), plain, children(caret.block()));
        return put(tr, caret.start(), caret.end(), vec![block], TEXT);
    }
    let doc = caret.at.doc();
    match body_before(doc, caret.start()) {
        Some((node, start)) if node.is_textblock() => {
            let end = start + 1 + node.content().size();
            if column_of(doc, start) == column_of(doc, caret.start()) {
                return join(tr, end, caret.start());
            }
            // Text does not cross into a column or out of one, but an empty line goes.
            if caret.body().content().size() > 0 || caret.block().child_count() > 1 {
                return true;
            }
            let done = tr.delete(caret.start(), caret.end()).is_ok();
            if done && start < caret.start() {
                let at = TextSelection::create(tr.doc(), end, None);
                tr.set_selection(at);
            }
            true
        }
        _ => false,
    }
}

/// At a line's end: the next line comes up onto it.
fn delete(tr: &mut Transaction) -> bool {
    let Some(caret) = Caret::of(tr).filter(|c| c.offset == c.body().content().size()) else {
        return false;
    };
    match body_after(caret.at.doc(), caret.at.after(caret.at.depth)) {
        Some((node, start)) if node.is_textblock() => {
            let doc = caret.at.doc();
            column_of(doc, start) != column_of(doc, caret.start()) || join(tr, caret.at.pos, start - 1)
        }
        _ => false,
    }
}

/// The start of the column `pos` is in, if it is in one.
fn column_of(doc: &Node, pos: usize) -> Option<usize> {
    let at = doc.resolve(pos).ok()?;
    (1..=at.depth).rev().find(|d| at.node(*d).ty().name() == "column").map(|d| at.before(d))
}

/// Whether `node` is what a block is: its line, its code, its table or what is sealed in it.
fn is_body(node: &Node) -> bool {
    matches!(node.ty().name(), "line" | "code" | "sealed" | "table")
}

/// The last body that starts before `pos`, and where.
fn body_before(doc: &Node, pos: usize) -> Option<(Node, usize)> {
    let mut found = None;
    doc.nodes_between(0, pos, &mut |node, at, _, _| {
        if at < pos && is_body(node) {
            found = Some((node.clone(), at));
        }
        !is_body(node)
    });
    found
}

fn body_after(doc: &Node, pos: usize) -> Option<(Node, usize)> {
    let mut found = None;
    doc.nodes_between(pos, doc.content().size(), &mut |node, at, _, _| {
        if found.is_none() && at >= pos && is_body(node) {
            found = Some((node.clone(), at));
        }
        found.is_none() && !is_body(node)
    });
    found
}

/// Moves the text of the block at `from` to `end`, an earlier line's end. The blocks under it
/// take its place.
fn join(tr: &mut Transaction, end: usize, from: usize) -> bool {
    let Some(block) = tr.doc().node_at(from) else {
        return false;
    };
    let text = block.child(0).content().clone();
    let kids = Slice::new(Fragment::from(children(&block)), 0, 0);
    if tr.replace(from, from + block.node_size(), kids).is_err()
        || tr.replace(end, end, Slice::new(text, 0, 0)).is_err()
    {
        return false;
    }
    let selection = TextSelection::create(tr.doc(), end, None);
    tr.set_selection(selection);
    true
}
