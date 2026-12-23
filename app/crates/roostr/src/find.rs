//! Finding text in the page shown (Command-F): its name, its body, its table and its
//! properties. Each part of the page says what it shows ([`source`]) and draws its own marks
//! ([`wash`]); the bar counts the matches and goes from one to the next.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use futures::StreamExt as _;
use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::{Decoration, DecorationSet, EditorState, Plugin, PluginSpec, TextSelection};
use nsh_base::rich_editor::view::{EditorSession, SessionEventKind};
use nsh_base::{input, theme};
use nsh_core::prelude::*;
use roostr_core::PaneTab;
use roostr_core::page_find::{self, Hit, PageFind, matches};
use roostr_core::types::Block;
use roostr_page::insert;
use serde_json::json;

use crate::blocks::Toggles;
use crate::live::{act, peek, read};
use crate::shell::{is_phone, tool};

/// Where a match is, and its text: one entry a place, in the order it is read.
type Texts = Vec<(String, String)>;

/// A part of a page, while it shows.
#[derive(Clone)]
struct Source {
    uid: u64,
    object: Rc<str>,
    /// Its place in the page: the name, the body, the properties.
    rank: u8,
    texts: Rc<dyn Fn() -> Texts>,
    /// Brings a match into view.
    show: Rc<dyn Fn(&Hit)>,
}

#[derive(Clone, Default)]
struct Sources(Vec<Source>);

/// The bar: closed while its search names no object.
#[derive(Clone, Default)]
struct Bar {
    find: PageFind,
    /// Counts the times it was asked for: each takes the caret and picks what is typed.
    asked: u32,
    /// The page's body, when the caret was in it: it gets it back.
    back: Option<EditorSession>,
}

/// The body of the page shown.
#[derive(Default)]
struct Shown(Option<EditorSession>);

/// Makes a part of `object`'s page findable for as long as the caller shows.
pub(crate) fn source(object: &str, rank: u8, texts: impl Fn() -> Texts + 'static, show: impl Fn(&Hit) + 'static) {
    thread_local!(static NEXT: Cell<u64> = const { Cell::new(0) });
    let uid = NEXT.replace(NEXT.get() + 1);
    let made = Source { uid, object: object.into(), rank, texts: Rc::new(texts), show: Rc::new(show) };
    let sources = global::<Sources>();
    spawn(async move { sources.update(|s| s.0.push(made)) });
    cleanup(move || sources.update(|s| s.0.retain(|s| s.uid != uid)));
}

/// What `object`'s page shows, in the order it is read.
fn texts(object: &str) -> Texts {
    let mut parts = global::<Sources>().with(|s| s.0.iter().filter(|s| *s.object == *object).cloned().collect::<Vec<_>>());
    parts.sort_by_key(|s| s.rank);
    parts.iter().flat_map(|s| (s.texts)()).collect()
}

/// Command-F: the bar over the page shown, or its field again.
pub(crate) fn open() {
    let shown = peek(|s| s.nav.route().object_id().map(str::to_owned));
    let Some(id) = shown.filter(|_| !untracked(is_phone)) else { return };
    let writing = global::<Shown>().with_untracked(|s| s.0.clone().filter(EditorSession::is_focused));
    global::<Bar>().update(|b| {
        b.asked += 1;
        b.back = writing.or(b.back.take());
        if !b.find.is_open_on(&id) {
            b.find = PageFind { object: id, needle: std::mem::take(&mut b.find.needle), ..PageFind::default() };
        }
    });
}

fn close() {
    global::<Bar>().update(|b| {
        b.find = PageFind { needle: std::mem::take(&mut b.find.needle), ..PageFind::default() };
        if let Some(body) = b.back.take() {
            body.focus();
        }
    });
}

/// Brings the current match into view, folded columns and toggles opened on the way.
fn show() {
    let found = global::<Bar>().with_untracked(|b| Some((b.find.object.clone(), b.find.current_hit()?.clone())));
    let Some((object, hit)) = found else { return };
    if page_find::in_properties(&hit.spot) {
        act(|s| s.pane.set_open(PaneTab::Properties, true, &mut s.ui));
    }
    let parts = global::<Sources>().with_untracked(|s| s.0.iter().filter(|s| *s.object == *object).cloned().collect::<Vec<_>>());
    for part in parts {
        (part.show)(&hit);
    }
}

fn step(forward: bool) {
    global::<Bar>().update(|b| b.find.step(forward));
    show();
}

fn yellow() -> AdaptiveColor {
    AdaptiveColor::from(rgb(0xffd60a)).opacity(0.35)
}

fn orange() -> AdaptiveColor {
    AdaptiveColor::from(rgb(0xff9f0a)).opacity(0.55)
}

/// What is behind the text at `spot`: a mark where it has a match, stronger for the one gone to.
pub(crate) fn wash(spot: String) -> impl Fn() -> AdaptiveColor + Copy + 'static {
    let bar = global::<Bar>();
    let found = computed(move || {
        bar.with(|b| {
            let current = b.find.current_hit().is_some_and(|h| h.spot == spot);
            (current || b.find.hits.iter().any(|h| h.spot == spot)).then_some(current)
        })
    });
    move || match found.get() {
        Some(true) => orange(),
        Some(false) => yellow(),
        None => AdaptiveColor::from(transparent_black()),
    }
}

/// The bar over `object`'s page, while it is asked for there.
pub(crate) fn bar(object: String) -> impl IntoElement {
    let of = object.clone();
    let here = computed(move || global::<Bar>().with(|b| b.find.is_open_on(&of)));
    // Another page starts without it.
    let of = object.clone();
    cleanup(move || {
        if global::<Bar>().with_untracked(|b| b.find.is_open_on(&of)) {
            close();
        }
    });
    when(move || here.get(), move || shown(object.clone()))
}

fn shown(object: String) -> impl IntoElement {
    let bar = global::<Bar>();
    let needle = computed(move || bar.with(|b| b.find.needle.clone()));
    let all = {
        let object = object.clone();
        computed(move || if needle.with(String::is_empty) { Vec::new() } else { texts(&object) })
    };
    // The matches follow the page as it is edited, and what is typed here.
    let typed = Rc::new(Cell::new(true));
    let fresh = typed.clone();
    effect(move || {
        let all = all.get();
        needle.with(|_| ());
        let fresh = fresh.clone();
        spawn(async move {
            bar.update(|b| {
                b.find.index(all);
            });
            // Only what was typed moves the page: an edit leaves it where it is.
            if fresh.replace(false) {
                show();
            }
        });
    });
    let count = computed(move || bar.with(|b| b.find.count_text()));
    let none = computed(move || bar.with(|b| b.find.hits.is_empty() && !b.find.needle.is_empty()));
    let field = element_ref();
    let asked = computed(move || bar.with(|b| b.asked));
    effect(move || {
        asked.get();
        spawn(async move {
            // Once the field is there.
            let _ = next_frame().await;
            field.focus();
            field.set_selection(0, needle.with_untracked(|n| n.encode_utf16().count()) as u32);
        });
    });
    let keys = KeyOptions { when: nsh_core::keymap::When::Always, repeat: true, ..Default::default() };
    on_key_with("escape", keys, |_| close());
    on_key_with("shift+enter", keys, |_| step(false));
    view()
        .test_id("find")
        .absolute()
        .top(px(10.0))
        .right(px(16.0))
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .h(px(38.0))
        .pl(px(12.0))
        .pr(px(5.0))
        .rounded(px(9.0))
        .bg(|| theme().popover)
        .border_1()
        .border_color(|| theme().border)
        .shadow_md()
        .child(
            input()
                .element_ref(&field)
                .auto_focus(true)
                .value(move || needle.get())
                .on_change(move |t: &str| {
                    typed.set(true);
                    bar.update(|b| {
                        b.find.needle = t.to_owned();
                        b.find.hits.clear();
                        b.find.current = 0;
                    });
                })
                .on_submit(|_: &str| step(true))
                .submit_behavior(SubmitBehavior::Submit)
                .auto_correct(false)
                .auto_capitalize(AutoCapitalize::None)
                .placeholder("Find in page")
                .label("Find in page")
                .w(px(180.0))
                .text_size(px(13.0))
                .text_color(|| theme().foreground),
        )
        .child(
            text(move || SharedString::from(count.get()))
                .min_w(px(66.0))
                .text_size(px(12.0))
                .text_color(move || if none.get() { theme().destructive } else { theme().muted_foreground })
                .accessibility_live_region(|| nsh_core::LiveRegion::Polite),
        )
        .child(tool("↑", "Previous match", || step(false)))
        .child(tool("↓", "Next match", || step(true)))
        .child(tool("×", "Close", close))
}

/// The matches a page's body marks: what is looked for, and the one gone to.
#[derive(Clone, Default)]
pub(crate) struct Marks(Arc<Mutex<(String, Option<Hit>)>>);

impl Marks {
    /// Draws them in the body.
    pub(crate) fn plugin(&self) -> Plugin {
        Arc::new(self.clone())
    }
}

impl PluginSpec for Marks {
    fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
        let (needle, current) = &*self.0.lock().expect("no panic holds this");
        if needle.is_empty() {
            return None;
        }
        let mut out = Vec::new();
        for line in lines(state.doc()) {
            for range in matches(&line.text, needle) {
                let here = current.as_ref().is_some_and(|h| h.spot == line.spot && h.range == range);
                let class = if here { "bg-[#ff9f0a99]" } else { "bg-[#ffd60a59]" };
                let (from, to) = (line.at(range.start), line.at(range.end));
                out.push(Decoration::inline(from, to, BTreeMap::from([("class".to_owned(), json!(class))])));
            }
        }
        (!out.is_empty()).then(|| DecorationSet::create(state.doc(), out))
    }
}

/// A line of a page's body.
struct Line {
    spot: String,
    text: String,
    /// Where its text starts in the document.
    start: usize,
}

impl Line {
    /// The document's place of the text's `byte`: it counts as UTF-16 does.
    fn at(&self, byte: usize) -> usize {
        self.start + self.text[..byte].encode_utf16().count()
    }
}

fn id_of(block: &Node) -> &str {
    block.attrs().get("id").and_then(|v| v.as_str()).unwrap_or_default()
}

/// The body's lines of text, those in closed toggles too.
fn lines(doc: &Node) -> Vec<Line> {
    let mut out = Vec::new();
    doc.descendants(&mut |node, pos, _, _| {
        if node.ty().name() != "block" {
            return false;
        }
        let body = node.child(0);
        let text = body.text_content();
        if !text.is_empty() {
            out.push(Line { spot: page_find::block(id_of(node)), text, start: pos + 2 });
        }
        true
    });
    out
}

/// Every text of the body in the order it is read: its lines, and its tables' cells by row.
fn body_texts(doc: &Node) -> Texts {
    let mut out = Vec::new();
    doc.descendants(&mut |node, _, _, _| {
        if node.ty().name() != "block" {
            return false;
        }
        let body = node.child(0);
        if insert::is_table(body) {
            let held: Vec<Block> = body.attrs().get("blocks").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let columns = insert::columns(&held);
            for row in insert::rows(&held) {
                for column in &columns {
                    let text = insert::cell_text(&held, &row, column);
                    if !text.is_empty() {
                        out.push((page_find::block(&format!("{row}-{column}")), text.to_owned()));
                    }
                }
            }
        } else {
            let text = body.text_content();
            if !text.is_empty() {
                out.push((page_find::block(id_of(node)), text));
            }
        }
        true
    });
    out
}

/// Makes a page's body findable, its matches drawn by `marks`.
pub(crate) fn body(object: &str, session: &EditorSession, toggles: &Toggles, marks: Marks) {
    // Follows what is typed in it.
    let turn = signal(0u64);
    let (tell, mut heard) = futures::channel::mpsc::unbounded::<()>();
    let listener = session.on(SessionEventKind::Update, Arc::new(move |_| {
        let _ = tell.unbounded_send(());
    }));
    let shown = global::<Shown>();
    let of = session.clone();
    cleanup(move || {
        of.off(listener);
        if shown.with_untracked(|s| s.0.as_ref() == Some(&of)) {
            shown.set(Shown(None));
        }
    });
    let of = session.clone();
    spawn(async move {
        shown.set(Shown(Some(of)));
        while heard.next().await.is_some() {
            turn.set(turn.get_untracked() + 1);
        }
    });
    let bar = global::<Bar>();
    let (of, looked) = (object.to_owned(), session.clone());
    let wanted = computed(move || {
        bar.with(|b| if b.find.is_open_on(&of) { (b.find.needle.clone(), b.find.current_hit().cloned()) } else { Default::default() })
    });
    effect(move || {
        let wanted = wanted.get();
        let (marks, session) = (marks.clone(), looked.clone());
        spawn(async move {
            let was = std::mem::replace(&mut *marks.0.lock().expect("no panic holds this"), wanted.clone());
            if was != wanted {
                // The page is drawn again with the marks.
                let _ = session.dispatch(session.state().tr());
            }
        });
    });
    let (read_from, to, toggles) = (session.clone(), session.clone(), toggles.clone());
    let texts = move || {
        turn.get();
        body_texts(read_from.state().doc())
    };
    source(object, 1, texts, move |hit| {
        let Some(block) = page_find::block_of(&hit.spot) else { return };
        for shut in shut_around(to.state().doc(), block, &toggles) {
            toggles.flip(&shut);
        }
        let state = to.state();
        let Some(at) = place(state.doc(), hit, block) else { return };
        let mut tr = state.tr();
        // The caret, not the words picked: those would ask how to write them.
        tr.set_selection(TextSelection::create(tr.doc(), at, None));
        tr.scroll_into_view();
        let _ = to.dispatch(tr);
    });
}

/// The closed toggles `block` is in.
fn shut_around(doc: &Node, block: &str, toggles: &Toggles) -> Vec<String> {
    let mut path: Vec<(usize, String)> = Vec::new();
    let mut found = Vec::new();
    doc.descendants(&mut |node, pos, _, _| {
        if node.ty().name() != "block" || !found.is_empty() {
            return false;
        }
        path.retain(|(end, _)| *end > pos);
        if id_of(node) == block || holds_cell(node, block) {
            found = path.iter().map(|p| p.1.clone()).collect();
            return false;
        }
        path.push((pos + node.node_size(), id_of(node).to_owned()));
        true
    });
    // Only a toggle hides what is in it.
    found.retain(|id| is_toggle(doc, id) && !toggles.is_open(id));
    found
}

fn is_toggle(doc: &Node, id: &str) -> bool {
    let mut is = false;
    doc.descendants(&mut |node, _, _, _| {
        if node.ty().name() != "block" {
            return false;
        }
        if id_of(node) == id {
            is = node.child(0).attrs().get("style").and_then(|v| v.as_u64()) == Some(u64::from(roostr_core::types::style::TOGGLE));
        }
        !is
    });
    is
}

/// Whether `block` is a table with the cell `cell`.
fn holds_cell(block: &Node, cell: &str) -> bool {
    let body = block.child(0);
    insert::is_table(body)
        && body.attrs().get("blocks").and_then(|b| b.as_array()).is_some_and(|b| b.iter().any(|b| b["id"] == cell))
}

/// Where a match starts in the document; for a table's cell, the table's own place.
fn place(doc: &Node, hit: &Hit, block: &str) -> Option<usize> {
    if let Some(line) = lines(doc).into_iter().find(|l| l.spot == hit.spot) {
        return Some(line.at(hit.range.start));
    }
    let mut at = None;
    doc.descendants(&mut |node, pos, _, _| {
        if node.ty().name() != "block" || at.is_some() {
            return false;
        }
        at = holds_cell(node, block).then_some(pos + 1);
        true
    });
    at
}

/// Makes `object`'s properties findable, also while their column is folded.
pub(crate) fn properties(object: &str) {
    let of = object.to_owned();
    source(object, 2, move || read(|s| crate::props::texts(&of, s)), |_| {});
}

#[cfg(test)]
mod tests {
    use roostr_page::to_doc;

    use super::*;

    fn line(id: &str, text: &str, children: &[&str]) -> Block {
        serde_json::from_value(json!({
            "id": id, "childrenIds": children, "content": { "text": { "text": text, "style": 0 } }
        }))
        .unwrap()
    }

    #[test]
    fn a_match_after_wide_letters_is_marked_where_it_is() {
        let doc = to_doc(&[line("a", "🐓 Größe zwei", &[]), line("b", "drei", &[])]);
        let found = lines(&doc);
        assert_eq!(found.iter().map(|l| l.spot.as_str()).collect::<Vec<_>>(), ["block:a", "block:b"]);
        let range = matches(&found[0].text, "zwei").remove(0);
        let (from, to) = (found[0].at(range.start), found[0].at(range.end));
        assert_eq!(doc.text_between(from, to, None, None), "zwei");
        let range = matches(&found[1].text, "ei").remove(0);
        assert_eq!(doc.text_between(found[1].at(range.start), found[1].at(range.end), None, None), "ei");
    }

    #[test]
    fn a_tables_cells_are_read_by_row() {
        let mut held = insert::table(2, 2);
        let (rows, columns) = (insert::rows(&held), insert::columns(&held));
        insert::set_cell(&mut held, &rows[1], &columns[0], "third");
        insert::set_cell(&mut held, &rows[0], &columns[1], "second");
        let doc = to_doc(&held);
        let texts: Vec<String> = body_texts(&doc).into_iter().map(|t| t.1).collect();
        assert_eq!(texts, ["second", "third"]);
        let hit = Hit { spot: page_find::block(&format!("{}-{}", rows[1], columns[0])), range: 0..5 };
        assert!(place(&doc, &hit, page_find::block_of(&hit.spot).unwrap()).is_some());
    }
}
